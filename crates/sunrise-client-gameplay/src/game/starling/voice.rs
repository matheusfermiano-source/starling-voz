//! Voice chat in the game (crates/starling-voice): the player's voice goes to the server while they
//! speak, and the voices the server passes on play where their speakers are.
//!
//! The state is the connection's ([`Remote::voice`](super::remote::Remote)): leaving a server cuts
//! every voice and closes the microphone. A server that has no voice chat never answers the hello,
//! and then nothing more is sent to it.
use super::super::ClientGame;
use mod_api::{AudioStreamRef, MicRefusal};
use starling_voice::capture::{Mic, MicState, Want};
use starling_voice::panel::{self, Line};
use starling_voice::playback::Speakers;
use starling_voice::wire::{self, FromServer};
use std::time::{Duration, Instant};
use sunrise_client::actions::Action;
use sunrise_protocol::packets::{configuration::CustomPayload, play::Serverbound as S};

/// The mixer's name for the streams' owner.
const OWNER: &str = "starling-voice";
/// How long a server has to answer before the key says it has no voice chat.
const ANSWER: Duration = Duration::from_secs(3);

/// One connection's voice chat.
#[derive(Default)]
pub struct VoiceChat {
    /// When the hello was sent.
    greeted: Option<Instant>,
    /// How far voices are heard, once the server answered.
    range: Option<f32>,
    speakers: Speakers,
    mic: Option<Mic>,
    /// The next frame's number.
    seq: u16,
    /// The last frame sent was speech.
    speaking: bool,
}

/// What to tell the player of a microphone that did not open.
fn trouble(refusal: MicRefusal) -> &'static str {
    match refusal {
        MicRefusal::OsDenied => "starling.voice.mic.denied",
        MicRefusal::NoDevice => "starling.voice.mic.none",
        _ => "starling.voice.mic.failed",
    }
}

impl ClientGame<'_> {
    /// Whether voice chat works here: the server has it and the player has it on.
    pub(in crate::game) fn voice_offered(&self) -> bool {
        panel::on()
            && self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| r.voice.range.is_some())
    }

    /// A payload on [`starling_voice::CHANNEL`]. One that does not read is ignored.
    pub(in crate::game) fn receive_voice(&mut self, data: &[u8]) {
        match FromServer::parse(data) {
            Some(FromServer::Welcome { range, .. }) => {
                if let Some(remote) = &mut self.client.remote {
                    remote.voice.range = Some(f32::from(range).max(1.0));
                }
            }
            Some(FromServer::Frame {
                entity,
                seq,
                at,
                opus,
            }) => {
                // A player hidden in Social Interactions is not heard either.
                let hidden = self
                    .remote_player_uuid(entity as u32)
                    .is_some_and(|id| self.social_hides(id));
                let Some(remote) = &mut self.client.remote else {
                    return;
                };
                let Some(range) = remote.voice.range.filter(|_| panel::on()) else {
                    return;
                };
                if hidden {
                    remote.voice.speakers.remove(entity);
                    return;
                }
                let audio = &self.client.audio.0;
                remote.voice.speakers.heard(
                    entity,
                    seq,
                    at,
                    opus,
                    range,
                    Instant::now(),
                    |spec, voice| match audio.open_stream(OWNER, spec, None, voice) {
                        Ok(stream) => Some(AudioStreamRef::new(stream)),
                        Err(error) => {
                            log::warn!("voice chat: a voice does not play: {error}");
                            None
                        }
                    },
                );
            }
            None => {}
        }
    }

    /// Once a frame: the hello, the player's own voice and what the HUD shows.
    pub(in crate::game) fn update_voice(&mut self) {
        // One microphone and one pair of ears: the first player's in splitscreen.
        if sunrise_hooks::seat() != 0 {
            return;
        }
        let held = self.client.screen == super::Screen::Playing && self.held_mapping(Action::Voice);
        let now = Instant::now();
        let on = panel::on();
        let playing = self.common.player.is_some();
        let open_microphone = self.client.audio.0.microphone_opener();
        let Some(remote) = self.client.remote.as_mut() else {
            panel::show(Vec::new());
            return;
        };
        let voice = &mut remote.voice;
        let mut sent = Vec::new();
        if on && playing && voice.greeted.is_none() {
            voice.greeted = Some(now);
            sent.push(wire::hello());
        }
        let want = match voice.range {
            Some(_) if on && playing && held => Want::Held,
            Some(_) if on && playing && panel::open_mic() => Want::Open,
            _ => Want::Off,
        };
        if !on {
            voice.speakers.clear();
        }
        if want != Want::Off && voice.mic.is_none() {
            voice.mic = Some(Mic::new(Box::new(open_microphone)));
        }
        let mut state = MicState::Closed;
        if let Some(mic) = &mut voice.mic {
            mic.want(want);
            state = mic.state();
            while let Some(opus) = mic.poll() {
                sent.push(wire::frame(voice.seq, &opus));
                voice.seq = voice.seq.wrapping_add(1);
                voice.speaking = !opus.is_empty();
            }
        }
        voice.speakers.tidy(now);

        let mut lines = Vec::new();
        let unanswered = |at: Instant| now.saturating_duration_since(at) > ANSWER;
        match state {
            MicState::Refused(refusal) if want != Want::Off => {
                lines.push(Line::Trouble(trouble(refusal)));
            }
            _ if held && on && voice.range.is_none() && voice.greeted.is_some_and(unanswered) => {
                lines.push(Line::Trouble("starling.voice.no_server"));
            }
            _ if voice.speaking => lines.push(Line::You),
            _ => {}
        }
        let talking = voice.speakers.talking(now);
        for data in sent {
            self.send(S::CustomPayload(CustomPayload {
                channel: starling_voice::CHANNEL.to_owned(),
                data,
            }));
        }
        lines.extend(
            talking
                .into_iter()
                .filter_map(|id| Some(Line::Speaker(self.remote_player_name(id as u32)?.into()))),
        );
        panel::show(lines);
    }
}
