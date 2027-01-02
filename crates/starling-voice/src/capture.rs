//! The player's own voice: the microphone read, cut into frames and encoded on a thread of its
//! own, so neither opening a device nor encoding holds up a frame of the game.
use crate::{FRAME, MAX_OPUS, RATE};
use mod_api::{MicRefusal, MicSource, MicSpec};
use rusty_opus::{Application, OpusEncoder, SignalType};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Bits a second of a voice.
const BITRATE: i32 = 24_000;
/// The encoder's effort, of 10: what a slow 32-bit phone keeps up with.
const EFFORT: i32 = 5;
/// The frames sent after the key is released, so the last word isn't cut.
const HELD_TAIL: u8 = 3;
/// The frames an open microphone sends after the last loud one: a pause within a sentence.
const OPEN_TAIL: u8 = 10;
/// The quietest level (RMS of 16-bit samples) taken for speech: phones hand it out without any gain,
/// at 100 to 200 where a headset gives thousands.
const SPEECH: f32 = 40.0;
/// Speech is this many times louder than the room.
const OVER_ROOM: f32 = 3.0;
/// The loudest room it allows for, past which a voice could no longer be told from it.
const LOUDEST_ROOM: f32 = 600.0;
/// How loud speech is sent (RMS): a quieter voice is raised to it, a louder one is left alone.
const LEVEL: f32 = 3_000.0;
/// The most a voice is raised: past it the room would be heard more than the voice.
const MOST_GAIN: f32 = 40.0;
/// The loudest sample a raised voice may reach.
const CEILING: f32 = 30_000.0;
/// What is left of the voice's measure after each frame of quieter speech: it halves in 1.4 s.
const FORGET: f32 = 0.98;
/// The samples over which the gain changes, 5 ms: a step would click.
const RAMP: usize = 240;
/// How long the microphone stays open once nothing is wanted: opening one takes a while, and the
/// next word would lose its start.
const KEPT_OPEN: Duration = Duration::from_secs(10);
/// How long the last [`Mic::want`] counts: a game that stopped saying it (put in the background, or
/// stuck) is not listened for.
const FRESH: Duration = Duration::from_secs(1);
/// How long until a microphone that failed is tried again while it is still wanted.
const RETRY: Duration = Duration::from_secs(5);
/// The encoded frames that wait for the game's thread: past them it is stuck, and they are dropped.
const WAITING: usize = 25;

/// Opens a microphone. Called on the capture thread: it may take its time.
pub type OpenMic = Box<dyn Fn(&MicSpec) -> Result<Arc<dyn MicSource>, MicRefusal> + Send>;

/// What the player wants said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Want {
    /// Nothing.
    #[default]
    Off,
    /// Everything: the key or the button is held.
    Held,
    /// Speech, whenever there is some: the microphone stays open.
    Open,
}

/// How the microphone is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MicState {
    #[default]
    Closed,
    /// Open: the system shows it in use.
    Live,
    /// It could not be opened.
    Refused(MicRefusal),
}

/// Brings a quiet microphone's voice up to [`LEVEL`].
struct Level {
    /// How loud the voice has been of late; 0 before any.
    heard: f32,
    gain: f32,
    /// The last sample in and out of the filter that takes a microphone's constant shift away,
    /// which the gain would raise too.
    filter: Option<(f32, f32)>,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            heard: 0.0,
            gain: 1.0,
            filter: None,
        }
    }
}

impl Level {
    /// The frame as it is sent. Only `speech` changes the measure: a pause does not raise the room.
    fn apply(&mut self, pcm: &[i16; FRAME], speech: bool) -> [i16; FRAME] {
        let (mut last, mut out) = self.filter.unwrap_or((f32::from(pcm[0]), 0.0));
        let voice = pcm.map(|s| {
            let s = f32::from(s);
            out = s - last + 0.995 * out;
            last = s;
            out
        });
        self.filter = Some((last, out));
        if speech {
            let power = voice.iter().map(|s| s * s).sum::<f32>() / FRAME as f32;
            self.heard = power.sqrt().max(self.heard * FORGET);
        }
        let peak = voice.iter().fold(1.0_f32, |peak, s| peak.max(s.abs()));
        let limit = (CEILING / peak).max(1.0);
        let wanted = (LEVEL / self.heard.max(1.0)).clamp(1.0, MOST_GAIN);
        let wanted = if self.heard > 0.0 { wanted } else { 1.0 };
        let (from, to) = (self.gain.min(limit), wanted.min(limit));
        self.gain = to;
        std::array::from_fn(|i| {
            let gain = from + (to - from) * (i.min(RAMP) as f32 / RAMP as f32);
            (voice[i] * gain) as i16
        })
    }
}

/// Decides which frames are said, and encodes them.
struct Talker {
    encoder: OpusEncoder,
    level: Level,
    /// Speech started and its end was not sent yet.
    talking: bool,
    /// The quiet frames still to send.
    tail: u8,
    /// The last frame an open microphone did not send: a word starts before it is loud.
    before: Option<Box<[i16; FRAME]>>,
    /// How loud the room is.
    room: f32,
}

/// How loud a frame is: the RMS of its samples around their mean, which some microphones shift.
fn loudness(pcm: &[i16; FRAME]) -> f32 {
    let mean = pcm.iter().map(|s| f32::from(*s)).sum::<f32>() / FRAME as f32;
    let power = pcm.iter().map(|s| (f32::from(*s) - mean).powi(2));
    (power.sum::<f32>() / FRAME as f32).sqrt()
}

impl Talker {
    fn new() -> Result<Self, rusty_opus::Error> {
        let mut encoder = OpusEncoder::new(RATE as i32, 1, Application::Voip)?;
        encoder.bitrate_bps = BITRATE;
        encoder.complexity = EFFORT;
        encoder.signal_type = Some(SignalType::Voice);
        Ok(Self {
            encoder,
            level: Level::default(),
            talking: false,
            tail: 0,
            before: None,
            room: SPEECH / OVER_ROOM,
        })
    }

    /// Whether a frame is louder than the room, which it takes the measure of.
    fn speech(&mut self, pcm: &[i16; FRAME]) -> bool {
        let level = loudness(pcm);
        // It follows a quieter room at once and a louder one slowly, slower than speech pauses.
        self.room = level.min(self.room * 1.01).clamp(1.0, LOUDEST_ROOM);
        level > (self.room * OVER_ROOM).max(SPEECH)
    }

    /// One frame of the microphone. `send` gets what is said, and no bytes when speech ends.
    fn frame(&mut self, pcm: &[i16; FRAME], want: Want, send: &mut impl FnMut(Vec<u8>)) {
        let loud = self.speech(pcm);
        let pcm = &self.level.apply(pcm, loud);
        let before = self.before.take();
        let said = match want {
            Want::Held => {
                self.tail = HELD_TAIL;
                true
            }
            Want::Open if loud => {
                self.tail = OPEN_TAIL;
                if let Some(before) = before.filter(|_| !self.talking) {
                    self.encode(&before, send);
                }
                true
            }
            _ => {
                if want == Want::Off {
                    self.tail = self.tail.min(HELD_TAIL);
                }
                let left = self.tail > 0;
                self.tail = self.tail.saturating_sub(1);
                left
            }
        };
        if said {
            self.talking = true;
            self.encode(pcm, send);
        } else {
            if std::mem::take(&mut self.talking) {
                send(Vec::new());
            }
            // Only an open microphone looks back: what came before the key was held is private.
            if want == Want::Open {
                self.before = Some(Box::new(*pcm));
            }
        }
    }

    fn encode(&mut self, pcm: &[i16; FRAME], send: &mut impl FnMut(Vec<u8>)) {
        let pcm: Vec<f32> = pcm.iter().map(|s| f32::from(*s) / 32_768.0).collect();
        let mut out = [0; MAX_OPUS];
        match self.encoder.encode(&pcm, FRAME, &mut out) {
            Ok(len) => send(out[..len].to_vec()),
            Err(error) => log::warn!("voice chat: a frame did not encode: {error:?}"),
        }
    }
}

/// What the game's thread and the capture thread tell each other.
#[derive(Default)]
struct Shared {
    told: Mutex<Told>,
    changed: Condvar,
}

#[derive(Default)]
struct Told {
    want: Want,
    /// When the game last said it.
    when: Option<Instant>,
    state: MicState,
    /// The [`Mic`] is gone.
    over: bool,
}

impl Shared {
    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, for no longer than `most`, while `still` holds.
    fn wait(&self, most: Option<Duration>, still: impl Fn(&Told) -> bool) {
        let start = Instant::now();
        let mut told = self.told();
        while !told.over && still(&told) {
            told = match most {
                None => self
                    .changed
                    .wait(told)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(most) => match most.checked_sub(start.elapsed()) {
                    None => return,
                    Some(left) => {
                        self.changed
                            .wait_timeout(told, left)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                },
            };
        }
    }
}

/// The player's microphone. Its thread waits until something is wanted said; dropping it closes
/// the microphone.
pub struct Mic {
    shared: Arc<Shared>,
    frames: Receiver<Vec<u8>>,
}

impl Mic {
    pub fn new(open: OpenMic) -> Self {
        let shared = Arc::new(Shared::default());
        let (tx, frames) = sync_channel(WAITING);
        let theirs = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("voice capture".into())
            .spawn(move || run(&theirs, &open, &tx));
        if let Err(error) = spawned {
            log::warn!("voice chat: no capture thread: {error}");
            shared.told().state = MicState::Refused(MicRefusal::Unavailable);
        }
        Self { shared, frames }
    }

    /// Says what the player wants said. It holds for a second: call it every frame.
    pub fn want(&self, want: Want) {
        let mut told = self.shared.told();
        told.when = Some(Instant::now());
        if told.want != want {
            told.want = want;
            self.shared.changed.notify_all();
        }
    }

    pub fn state(&self) -> MicState {
        self.shared.told().state
    }

    /// The next frame to send; no bytes when speech ends.
    pub fn poll(&mut self) -> Option<Vec<u8>> {
        self.frames.try_recv().ok()
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.shared.told().over = true;
        self.shared.changed.notify_all();
    }
}

/// The capture thread.
fn run(shared: &Shared, open: &OpenMic, frames: &SyncSender<Vec<u8>>) {
    let mut talker = match Talker::new() {
        Ok(talker) => talker,
        Err(error) => {
            log::warn!("voice chat: no encoder: {error:?}");
            shared.told().state = MicState::Refused(MicRefusal::Unavailable);
            return;
        }
    };
    loop {
        shared.wait(None, |t| t.want == Want::Off);
        if shared.told().over {
            return;
        }
        let refusal = match open(&MicSpec::new(1, RATE)) {
            Ok(mic) => {
                shared.told().state = MicState::Live;
                let failed = listen(shared, &*mic, &mut talker, frames);
                mic.close();
                failed.err()
            }
            Err(refusal) => Some(refusal),
        };
        if let Some(refusal) = refusal {
            log::warn!("voice chat: {refusal}");
            shared.told().state = MicState::Refused(refusal);
            shared.wait(Some(RETRY), |t| t.want != Want::Off);
            if shared.told().want != Want::Off {
                continue;
            }
        }
        shared.told().state = MicState::Closed;
    }
}

/// Reads an open microphone until nothing was wanted for a while. An error is a device that
/// went away.
fn listen(
    shared: &Shared,
    mic: &dyn MicSource,
    talker: &mut Talker,
    frames: &SyncSender<Vec<u8>>,
) -> Result<(), MicRefusal> {
    let mut frame = [0; FRAME];
    let mut have = 0;
    let mut wanted = Instant::now();
    loop {
        let want = {
            let mut told = shared.told();
            if told.over {
                return Ok(());
            }
            if told.when.is_none_or(|when| when.elapsed() > FRESH) {
                told.want = Want::Off;
            }
            told.want
        };
        if want != Want::Off {
            wanted = Instant::now();
        } else if wanted.elapsed() > KEPT_OPEN {
            return Ok(());
        }
        let read = mic.read(&mut frame[have..]) as usize;
        if read == 0 {
            if !mic.is_open() {
                return Err(MicRefusal::DeviceFailed);
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        have += read;
        if have == FRAME {
            have = 0;
            // A full queue is a game that is stuck: what is said meanwhile is not heard later.
            talker.frame(&frame, want, &mut |opus| drop(frames.try_send(opus)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const QUIET: [i16; FRAME] = [0; FRAME];

    fn loud() -> [i16; FRAME] {
        std::array::from_fn(|i| ((i as f32 * 0.06).sin() * 9_000.0) as i16)
    }

    /// What `talker` sends for a frame: 'v' a voice frame, '.' the end of speech.
    fn said(talker: &mut Talker, pcm: &[i16; FRAME], want: Want) -> String {
        let mut out = String::new();
        talker.frame(pcm, want, &mut |opus: Vec<u8>| {
            assert!(opus.len() <= MAX_OPUS);
            out.push(if opus.is_empty() { '.' } else { 'v' });
        });
        out
    }

    #[test]
    fn a_held_key_sends_everything_and_a_little_after() {
        let mut t = Talker::new().unwrap();
        assert_eq!(said(&mut t, &loud(), Want::Off), "");
        assert_eq!(said(&mut t, &QUIET, Want::Held), "v", "quiet speech too");
        assert_eq!(said(&mut t, &loud(), Want::Held), "v");
        let after: String = (0..6).map(|_| said(&mut t, &loud(), Want::Off)).collect();
        assert_eq!(
            after, "vvv.",
            "the word's end, then the end of speech, once"
        );
    }

    #[test]
    fn an_open_microphone_sends_speech_only() {
        let mut t = Talker::new().unwrap();
        assert_eq!(said(&mut t, &QUIET, Want::Open), "");
        assert_eq!(
            said(&mut t, &loud(), Want::Open),
            "vv",
            "with the frame before it"
        );
        assert_eq!(said(&mut t, &loud(), Want::Open), "v");
        let after: String = (0..15).map(|_| said(&mut t, &QUIET, Want::Open)).collect();
        assert_eq!(after, "vvvvvvvvvv.", "a pause within a sentence is kept");
        assert_eq!(said(&mut t, &QUIET, Want::Off), "");
    }

    #[test]
    fn an_open_microphone_gets_used_to_a_noisy_room() {
        let noise = std::array::from_fn(|i| if i % 2 == 0 { 400 } else { -400 });
        let mut t = Talker::new().unwrap();
        for _ in 0..300 {
            said(&mut t, &noise, Want::Open);
        }
        assert_eq!(said(&mut t, &noise, Want::Open), "", "a fan is no speech");
        assert_eq!(said(&mut t, &loud(), Want::Open), "vv");
    }

    /// A voice: a tone that comes and goes as syllables do, `peak` at its loudest.
    fn voice(peak: f32, frame: usize) -> [i16; FRAME] {
        std::array::from_fn(|i| {
            let t = (frame * FRAME + i) as f32 / RATE as f32;
            let syllable = (t * 2.5 * std::f32::consts::TAU).sin().max(0.0);
            ((t * 300.0 * std::f32::consts::TAU).sin() * peak * syllable) as i16
        })
    }

    /// What a microphone hears after two seconds of `voice`, levelled.
    fn levelled(level: &mut Level, frames: std::ops::Range<usize>, peak: f32) -> f32 {
        frames
            .map(|n| {
                let pcm = voice(peak, n);
                let speech = loudness(&pcm) > 20.0;
                loudness(&level.apply(&pcm, speech))
            })
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_quiet_microphone_is_heard_as_loud_as_a_good_one() {
        // An Edge 30 Ultra hands out speech no louder than an RMS of 165.
        let quiet = levelled(&mut Level::default(), 0..50, 230.0);
        let good = levelled(&mut Level::default(), 0..50, 8_000.0);
        assert!((2_000.0..6_000.0).contains(&quiet), "{quiet}");
        assert!((3_500.0..6_500.0).contains(&good), "left as it is: {good}");
    }

    #[test]
    fn a_shout_after_a_whisper_is_not_cut_flat() {
        let mut level = Level::default();
        levelled(&mut level, 0..50, 230.0);
        for n in 50..60 {
            let pcm = voice(20_000.0, n);
            let out = level.apply(&pcm, true);
            let flat = out.iter().filter(|s| s.unsigned_abs() >= 32_000).count();
            assert_eq!(flat, 0, "frame {n}");
        }
    }

    #[test]
    fn a_silent_room_stays_quiet() {
        let noise: [i16; FRAME] = std::array::from_fn(|i| if i % 2 == 0 { 8 } else { -8 });
        let mut level = Level::default();
        levelled(&mut level, 0..50, 230.0);
        for _ in 0..50 {
            assert!(loudness(&level.apply(&noise, false)) < 400.0);
        }
    }

    #[test]
    fn a_shifted_microphone_is_not_amplified_into_a_click() {
        let mut level = Level::default();
        for n in 0..50 {
            let pcm = voice(230.0, n).map(|s| s + 1_500);
            let out = level.apply(&pcm, true);
            let mean = out.iter().map(|s| f32::from(*s)).sum::<f32>() / FRAME as f32;
            assert!(n < 5 || mean.abs() < 500.0, "frame {n}: {mean}");
        }
    }

    #[test]
    fn an_open_microphone_hears_a_quiet_phone() {
        let mut t = Talker::new().unwrap();
        for _ in 0..25 {
            said(
                &mut t,
                &std::array::from_fn(|i| if i % 2 == 0 { 7 } else { -7 }),
                Want::Open,
            );
        }
        let sent: String = (0..50)
            .map(|n| said(&mut t, &voice(230.0, n), Want::Open))
            .collect();
        assert!(sent.matches('v').count() > 30, "{sent}");
    }

    struct Tone {
        open: AtomicBool,
    }
    impl MicSource for Tone {
        fn read(&self, pcm: &mut [i16]) -> u32 {
            if !self.is_open() {
                return 0;
            }
            // 10 ms at a time, as a device delivers them.
            std::thread::sleep(Duration::from_millis(10));
            let n = pcm.len().min(480);
            pcm[..n].copy_from_slice(&loud()[..n]);
            n as u32
        }
        fn channels(&self) -> u8 {
            1
        }
        fn rate(&self) -> u32 {
            RATE
        }
        fn dropped_frames(&self) -> u64 {
            0
        }
        fn is_open(&self) -> bool {
            self.open.load(Ordering::Relaxed)
        }
        fn close(&self) {
            self.open.store(false, Ordering::Relaxed);
        }
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_microphone_opens_when_wanted_and_closes_with_the_game() {
        let opened = Arc::new(AtomicUsize::new(0));
        let mic = Arc::new(Tone { open: true.into() });
        let (count, source) = (opened.clone(), mic.clone());
        let mut voice = Mic::new(Box::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(source.clone() as Arc<dyn MicSource>)
        }));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(opened.load(Ordering::Relaxed), 0, "not before it is wanted");
        assert_eq!(voice.state(), MicState::Closed);
        voice.want(Want::Held);
        until("a frame", || voice.poll().is_some_and(|f| !f.is_empty()));
        assert_eq!(voice.state(), MicState::Live);
        voice.want(Want::Off);
        until("the end of speech", || {
            voice.poll().is_some_and(|f| f.is_empty())
        });
        drop(voice);
        until("the microphone closed", || !mic.is_open());
    }

    #[test]
    fn a_game_that_stops_asking_is_not_listened_for() {
        let mut voice = Mic::new(Box::new(|_| {
            Ok(Arc::new(Tone { open: true.into() }) as Arc<dyn MicSource>)
        }));
        voice.want(Want::Held);
        until("a frame", || voice.poll().is_some_and(|f| !f.is_empty()));
        until("the end of speech", || {
            voice.poll().is_some_and(|f| f.is_empty())
        });
    }

    #[test]
    fn a_refused_microphone_says_so_and_the_next_press_tries_again() {
        let tries = Arc::new(AtomicUsize::new(0));
        let count = tries.clone();
        let voice = Mic::new(Box::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Err(MicRefusal::OsDenied)
        }));
        voice.want(Want::Held);
        until("the refusal", || {
            voice.state() == MicState::Refused(MicRefusal::OsDenied)
        });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            tries.load(Ordering::Relaxed),
            1,
            "it is not asked over and over"
        );
        voice.want(Want::Off);
        until("the release", || voice.state() == MicState::Closed);
        voice.want(Want::Held);
        until("the second try", || tries.load(Ordering::Relaxed) == 2);
    }
}
