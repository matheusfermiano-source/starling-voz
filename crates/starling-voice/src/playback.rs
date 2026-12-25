//! The voices around the player: one mixer stream for each player who speaks, at the place the
//! server says they speak from.
//!
//! The game's thread hands the frames over ([`Speakers::heard`]); the mixer's worker decodes them
//! as it plays them ([`Voice::read`]), so a slow frame of the game doesn't cut a voice.
use crate::{FRAME, RATE};
use mod_api::{
    AudioStream, AudioStreamRef, AudioStreamState, SoundSource, StreamPlacement, StreamSpec,
};
use rusty_opus::OpusDecoder;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

/// The frames that wait before a voice starts. The first plays when the last of them arrives, so
/// a frame may come this many less one times 40 ms late and not break the voice.
const START: usize = 3;
/// The most that wait before a voice that keeps breaking: one more each time it runs dry.
const PATIENT: usize = 6;
/// The phrases said without a break after which one frame less waits.
const CALM: u8 = 8;
/// What the mixer keeps read ahead, in milliseconds: a phone asks for buffers of any size, some
/// right after another.
const AHEAD: u32 = 80;
/// The most that wait: past 400 ms the oldest go, so a voice never lags more and more behind.
const MOST: usize = 10;
/// Lost frames in a row that are made up from the voice before them; a longer gap is just skipped.
const CONCEALED: u16 = 3;
/// How long after their last frame a player still shows as speaking.
const SHOWN: Duration = Duration::from_millis(250);
/// How long a silent player keeps their stream.
const KEPT: Duration = Duration::from_secs(10);

/// A numbered frame on its way to a [`Voice`]; no bytes at the end of speech.
type Numbered = (u16, Vec<u8>);

/// One player's voice, as the mixer reads it.
struct Voice {
    arriving: Receiver<Numbered>,
    waiting: VecDeque<Numbered>,
    decoder: OpusDecoder,
    /// Playing, rather than waiting for `start` frames.
    playing: bool,
    /// The frames that wait before it plays, from [`START`] to [`PATIENT`].
    start: usize,
    /// The phrases since it last ran dry.
    calm: u8,
    /// For the log: the frames played, the times it ran dry, and the frames skipped or made up.
    /// A voice that was heard broken with none of the last two broke after this, in the output.
    tally: [u32; 3],
    /// The number of the frame after the last one played.
    next: u16,
    /// The frame being read, and how much of it was.
    frame: Box<[f32; FRAME]>,
    read: usize,
}

/// A voice, and where its frames go in.
fn voice() -> Result<(Sender<Numbered>, Voice), rusty_opus::Error> {
    let (tx, arriving) = channel();
    let voice = Voice {
        arriving,
        waiting: VecDeque::with_capacity(MOST + 1),
        decoder: OpusDecoder::new(RATE as i32, 1)?,
        playing: false,
        start: START,
        calm: 0,
        tally: [0; 3],
        next: 0,
        frame: Box::new([0.0; FRAME]),
        read: FRAME,
    };
    Ok((tx, voice))
}

impl Voice {
    /// Takes the frames that arrived. False once there will be no more and all were played.
    fn take_arrivals(&mut self) -> bool {
        loop {
            match self.arriving.try_recv() {
                Ok(frame) => {
                    self.waiting.push_back(frame);
                    if self.waiting.len() > MOST {
                        self.waiting.pop_front();
                        // Skipped, not lost: made up, they would take the time this makes up for.
                        self.next = self.waiting[0].0;
                        self.tally[2] += 1;
                    }
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return !self.waiting.is_empty(),
            }
        }
    }

    /// Fills `frame` with the next 40 ms.
    fn play_next(&mut self) {
        if !self.playing {
            let ended = self.waiting.iter().any(|(_, opus)| opus.is_empty());
            if self.waiting.len() < self.start && !ended {
                self.frame.fill(0.0);
                return;
            }
            self.playing = true;
            self.next = self.waiting[0].0;
        }
        match self.waiting.front() {
            // The voice ran dry: it fades out and waits again.
            None => {
                self.playing = false;
                self.start = (self.start + 1).min(PATIENT);
                self.calm = 0;
                self.tally[1] += 1;
                self.decode(&[]);
            }
            Some((_, opus)) if opus.is_empty() => {
                self.waiting.pop_front();
                self.playing = false;
                self.calm += 1;
                if self.calm == CALM {
                    self.calm = 0;
                    self.start = (self.start - 1).max(START);
                }
                self.frame.fill(0.0);
            }
            Some((seq, _)) => {
                let lost = seq.wrapping_sub(self.next);
                if (1..=CONCEALED).contains(&lost) {
                    self.next = self.next.wrapping_add(1);
                    self.tally[2] += 1;
                    self.decode(&[]);
                } else if let Some((seq, opus)) = self.waiting.pop_front() {
                    self.next = seq.wrapping_add(1);
                    self.tally[0] += 1;
                    self.decode(&opus);
                }
            }
        }
    }

    /// Decodes into `frame`: what does not decode is silence, and no bytes are a lost frame.
    fn decode(&mut self, opus: &[u8]) {
        let n = self.decoder.decode(opus, FRAME, &mut self.frame[..]);
        self.frame[n.unwrap_or(0).min(FRAME)..].fill(0.0);
    }
}

impl AudioStream for Voice {
    fn read(&mut self, pcm: &mut [i16]) -> usize {
        for (i, out) in pcm.iter_mut().enumerate() {
            if self.read == FRAME {
                if !self.take_arrivals() {
                    return i;
                }
                self.play_next();
                self.read = 0;
            }
            *out = (self.frame[self.read].clamp(-1.0, 1.0) * 32_767.0) as i16;
            self.read += 1;
        }
        pcm.len()
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        let [played, dry, lost] = self.tally;
        log::info!("voice chat: a voice of {played} frames ran dry {dry} times, {lost} lost");
    }
}

/// One player who speaks, or did a moment ago.
struct Speaker {
    stream: AudioStreamRef,
    frames: Sender<Numbered>,
    last: Instant,
    talking: bool,
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stream.stop();
    }
}

/// The players heard, by entity id.
#[derive(Default)]
pub struct Speakers {
    speakers: HashMap<i32, Speaker>,
}

impl Speakers {
    /// 40 ms of the voice of `entity`, who speaks at `at` and is heard within `range` blocks.
    /// `open` gives a stream to the mixer; None is a game without sound.
    pub fn heard(
        &mut self,
        entity: i32,
        seq: u16,
        at: [f32; 3],
        opus: &[u8],
        range: f32,
        now: Instant,
        open: impl FnOnce(&StreamSpec, Box<dyn AudioStream>) -> Option<AudioStreamRef>,
    ) {
        let at = at.map(f64::from);
        if self
            .speakers
            .get(&entity)
            .is_some_and(|s| s.stream.state() != AudioStreamState::Playing)
        {
            self.speakers.remove(&entity);
        }
        let speaker = match self.speakers.entry(entity) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(_) if opus.is_empty() => return,
            Entry::Vacant(new) => {
                let Ok((frames, voice)) = voice() else {
                    return;
                };
                let spec = StreamSpec::new(SoundSource::Voice, 1, RATE)
                    .with_placement(StreamPlacement::At(at))
                    .with_range(range)
                    .with_ahead(AHEAD);
                let Some(stream) = open(&spec, Box::new(voice)) else {
                    return;
                };
                new.insert(Speaker {
                    stream,
                    frames,
                    last: now,
                    talking: true,
                })
            }
        };
        speaker.stream.set_position(at);
        speaker.last = now;
        speaker.talking = !opus.is_empty();
        // The voice is gone only when the mixer dropped it: the next frame opens another.
        let _ = speaker.frames.send((seq, opus.to_vec()));
    }

    /// The entities speaking now, in order.
    pub fn talking(&self, now: Instant) -> Vec<i32> {
        let mut talking: Vec<i32> = self
            .speakers
            .iter()
            .filter(|(_, s)| s.talking && now.saturating_duration_since(s.last) < SHOWN)
            .map(|(entity, _)| *entity)
            .collect();
        talking.sort_unstable();
        talking
    }

    /// Closes the streams of the players who went quiet a while ago.
    pub fn tidy(&mut self, now: Instant) {
        self.speakers
            .retain(|_, s| now.saturating_duration_since(s.last) < KEPT);
    }

    /// Cuts one player off: muted.
    pub fn remove(&mut self, entity: i32) {
        self.speakers.remove(&entity);
    }

    /// Cuts everyone off: the player left the world.
    pub fn clear(&mut self) {
        self.speakers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_opus::{Application, OpusEncoder};

    /// `n` frames of a 440 Hz tone, encoded.
    fn tone(n: usize) -> Vec<Vec<u8>> {
        let mut encoder = OpusEncoder::new(RATE as i32, 1, Application::Voip).unwrap();
        encoder.bitrate_bps = 24_000;
        (0..n)
            .map(|i| {
                let pcm: Vec<f32> = (0..FRAME)
                    .map(|j| {
                        let t = (i * FRAME + j) as f32 / RATE as f32;
                        (t * 440.0 * std::f32::consts::TAU).sin() * 0.5
                    })
                    .collect();
                let mut out = [0; crate::MAX_OPUS];
                let len = encoder.encode(&pcm, FRAME, &mut out).unwrap();
                out[..len].to_vec()
            })
            .collect()
    }

    fn rms(pcm: &[i16]) -> f32 {
        (pcm.iter().map(|s| f32::from(*s).powi(2)).sum::<f32>() / pcm.len() as f32).sqrt()
    }

    /// Reads one frame's time from the voice.
    fn read(voice: &mut Voice) -> Vec<i16> {
        let mut pcm = vec![0; FRAME];
        assert_eq!(voice.read(&mut pcm), FRAME);
        pcm
    }

    #[test]
    fn a_voice_starts_after_three_frames_and_sounds() {
        let (tx, mut voice) = voice().unwrap();
        let frames = tone(6);
        tx.send((0, frames[0].clone())).unwrap();
        tx.send((1, frames[1].clone())).unwrap();
        assert_eq!(rms(&read(&mut voice)), 0.0, "two frames wait");
        for (i, f) in frames.iter().enumerate().skip(2) {
            tx.send((i as u16, f.clone())).unwrap();
        }
        read(&mut voice);
        read(&mut voice);
        let level = rms(&read(&mut voice));
        assert!((8_000.0..15_000.0).contains(&level), "{level}");
    }

    #[test]
    fn a_short_word_is_heard_though_it_never_fills_the_wait() {
        let (tx, mut voice) = voice().unwrap();
        tx.send((0, tone(1).remove(0))).unwrap();
        tx.send((1, Vec::new())).unwrap();
        assert!(rms(&read(&mut voice)) > 100.0);
    }

    #[test]
    fn a_lost_frame_is_made_up() {
        let (tx, mut voice) = voice().unwrap();
        let frames = tone(6);
        for i in [0, 1, 2, 4, 5] {
            tx.send((i, frames[usize::from(i)].clone())).unwrap();
        }
        for _ in 0..3 {
            read(&mut voice);
        }
        assert!(rms(&read(&mut voice)) > 1_000.0, "the gap sounds");
        assert!(rms(&read(&mut voice)) > 1_000.0, "and the voice goes on");
    }

    #[test]
    fn a_voice_that_piled_up_skips_ahead() {
        let (tx, mut voice) = voice().unwrap();
        for (i, f) in tone(40).into_iter().enumerate() {
            tx.send((i as u16, f)).unwrap();
        }
        let mut sounded = 0;
        for _ in 0..40 {
            if rms(&read(&mut voice)) > 1_000.0 {
                sounded += 1;
            }
        }
        assert!((8..=11).contains(&sounded), "{sounded}");
    }

    /// A minute of speech over a phone's network, played as the mixer reads it: how many times the
    /// voice breaks, and how many milliseconds of it are silent or made up. `jitter` is the usual
    /// delay past the shortest one, and one frame of a hundred comes `spike` later; a TCP
    /// connection keeps the order, so the frames behind a late one come with it. Both phones draw
    /// `fps` frames a second, and send and take the voice once in each. They speak two seconds and
    /// are quiet for one, as in a conversation.
    fn broken(jitter: f32, spike: f32, fps: f32) -> (usize, usize) {
        let mut frames = tone(1_500);
        for (i, frame) in frames.iter_mut().enumerate() {
            if i % 75 >= 50 {
                frame.clear();
            }
        }
        let mut seed = 7_u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let drawn = |ms: f32| (ms * fps / 1_000.0).ceil() * 1_000.0 / fps;
        let mut last = 0.0_f32;
        let arrivals: Vec<f32> = (0..frames.len())
            .map(|i| {
                let late = -random().max(1e-6).ln() * jitter;
                let late = if random() < 0.01 { late + spike } else { late };
                last = last.max(drawn(i as f32 * 40.0) + late);
                drawn(last)
            })
            .collect();
        let (tx, mut voice) = voice().unwrap();
        let (mut sent, mut seq, mut heard, mut breaks) = (0, 0_u16, 0, 0);
        let mut was_quiet = true;
        for step in 0..60_000 / 20 {
            let now = step as f32 * 20.0;
            while sent < frames.len() && arrivals[sent] <= now {
                // One empty frame ends a phrase, and nothing follows it until the next.
                if !frames[sent].is_empty() {
                    tx.send((seq, frames[sent].clone())).unwrap();
                    seq = seq.wrapping_add(1);
                } else if sent % 75 == 50 {
                    tx.send((seq, Vec::new())).unwrap();
                    seq = seq.wrapping_add(1);
                }
                sent += 1;
            }
            let mut pcm = [0; FRAME / 2];
            assert_eq!(voice.read(&mut pcm), pcm.len());
            let silent = rms(&pcm) < 2_000.0;
            heard += usize::from(!silent) * 20;
            breaks += usize::from(silent && !was_quiet);
            was_quiet = silent;
        }
        // Every phrase ends once.
        (
            breaks.saturating_sub(20),
            40_000_usize.saturating_sub(heard),
        )
    }

    #[test]
    fn a_phones_network_does_not_break_a_voice() {
        let (mut worst, mut silent) = (0, 0);
        for (name, jitter, spike, fps) in [
            ("a good network", 3.0, 0.0, 60.0),
            ("Wi-Fi", 8.0, 80.0, 30.0),
            ("mobile data", 15.0, 150.0, 30.0),
            ("a slow phone", 10.0, 100.0, 20.0),
        ] {
            let (breaks, quiet) = broken(jitter, spike, fps);
            println!("{name}: {breaks} breaks, {quiet} ms");
            worst = worst.max(breaks);
            silent = silent.max(quiet);
        }
        assert!(worst <= 6 && silent <= 1_200, "{worst} breaks, {silent} ms");
    }

    #[test]
    fn a_new_sequence_after_a_rejoin_plays() {
        let (tx, mut voice) = voice().unwrap();
        let frames = tone(8);
        for (seq, f) in [900, 901, 902, 0, 1, 2, 3].into_iter().zip(&frames) {
            tx.send((seq, f.clone())).unwrap();
        }
        let sounded = (0..7).filter(|_| rms(&read(&mut voice)) > 1_000.0).count();
        assert!(sounded >= 6, "{sounded}");
    }

    #[test]
    fn bytes_that_are_no_opus_are_silence_and_the_voice_goes_on() {
        let (tx, mut voice) = voice().unwrap();
        for seq in 0..4 {
            tx.send((seq, vec![0xFF; 40])).unwrap();
        }
        for _ in 0..5 {
            read(&mut voice);
        }
        for (i, f) in tone(4).into_iter().enumerate() {
            tx.send((4 + i as u16, f)).unwrap();
        }
        let loudest = (0..4).map(|_| rms(&read(&mut voice))).fold(0.0, f32::max);
        assert!(loudest > 1_000.0, "{loudest}");
    }

    #[test]
    fn a_voice_whose_speaker_is_gone_ends() {
        let (tx, mut voice) = voice().unwrap();
        drop(tx);
        assert_eq!(voice.read(&mut [0; FRAME]), 0);
    }

    /// A mixer that plays nothing: counts the streams it opened.
    #[derive(Default)]
    struct Fake {
        opened: std::cell::Cell<usize>,
    }
    struct Playing(std::sync::atomic::AtomicBool);
    impl mod_api::AudioStreamSource for Playing {
        fn set_placement(&self, _: &StreamPlacement, _: Option<[f64; 3]>) -> bool {
            true
        }
        fn set_volume(&self, _: f32) -> bool {
            true
        }
        fn state(&self) -> AudioStreamState {
            if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                AudioStreamState::Playing
            } else {
                AudioStreamState::Stopped
            }
        }
        fn stop(&self) {
            self.0.store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }
    impl Fake {
        fn open(&self, _: &StreamSpec, _: Box<dyn AudioStream>) -> Option<AudioStreamRef> {
            self.opened.set(self.opened.get() + 1);
            Some(AudioStreamRef::new(std::sync::Arc::new(Playing(
                true.into(),
            ))))
        }
    }

    #[test]
    fn who_speaks_shows_until_they_stop() {
        let (mut speakers, fake, now) = (Speakers::default(), Fake::default(), Instant::now());
        let heard = |s: &mut Speakers, entity, seq, opus: &[u8], at| {
            s.heard(entity, seq, [0.0; 3], opus, 48.0, at, |spec, v| {
                fake.open(spec, v)
            });
        };
        heard(&mut speakers, 7, 0, &[1], now);
        heard(&mut speakers, 9, 0, &[1], now);
        assert_eq!(speakers.talking(now), [7, 9]);
        heard(&mut speakers, 7, 1, &[], now);
        assert_eq!(speakers.talking(now), [9], "7 said they stopped");
        assert!(
            speakers.talking(now + Duration::from_secs(1)).is_empty(),
            "9 went quiet"
        );
        heard(&mut speakers, 9, 2, &[1], now + Duration::from_secs(2));
        assert_eq!(fake.opened.get(), 2, "one stream each");
        speakers.tidy(now + Duration::from_secs(60));
        heard(&mut speakers, 9, 3, &[1], now + Duration::from_secs(60));
        assert_eq!(fake.opened.get(), 3, "a silent player's stream closed");
    }

    #[test]
    fn a_stream_the_mixer_stopped_is_opened_again() {
        let (mut speakers, fake, now) = (Speakers::default(), Fake::default(), Instant::now());
        speakers.heard(7, 0, [0.0; 3], &[1], 48.0, now, |spec, v| {
            fake.open(spec, v)
        });
        speakers.speakers[&7].stream.stop();
        speakers.heard(7, 1, [0.0; 3], &[1], 48.0, now, |spec, v| {
            fake.open(spec, v)
        });
        assert_eq!(fake.opened.get(), 2);
    }
}
