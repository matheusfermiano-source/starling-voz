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
    permission: Permission,
}

/// Whether the system lets the game listen. A computer always does, or refuses when the microphone
/// opens; a phone hands out silence, so it is asked first.
#[derive(Default)]
struct Permission {
    granted: bool,
    /// When the phone was last asked, while the player wants to talk.
    asked: Option<Instant>,
}

impl Permission {
    /// Asked once each time the player starts to want to talk, then looked at every second:
    /// their answer comes whenever they give it.
    fn granted(&mut self, wanted: bool, now: Instant, ask: impl FnOnce(bool) -> bool) -> bool {
        if !wanted {
            self.asked = None;
        } else if !self.granted
            && self
                .asked
                .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        {
            self.granted = ask(self.asked.is_none());
            self.asked = Some(now);
        }
        self.granted
    }
}

#[cfg(target_os = "android")]
fn ask_system(ask: bool) -> bool {
    sunrise_client::android::microphone_allowed(ask)
}
#[cfg(not(target_os = "android"))]
fn ask_system(_ask: bool) -> bool {
    true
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
    #[cfg(target_os = "android")]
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
    pub(in crate::game) fn update_voice(&mut self, lp: &crate::game::ClientTurn) {
        // One microphone and one pair of ears: the first player's in splitscreen.
        if sunrise_hooks::seat() != 0 {
            return;
        }
        #[cfg(target_os = "android")]
        let button = self.client.mobile.controls.voice_held();
        #[cfg(not(target_os = "android"))]
        let button = false;
        let held = button
            || (self.client.screen == super::Screen::Playing && self.held_mapping(Action::Voice));
        let now = Instant::now();
        let on = panel::on();
        let playing = lp.common.pl.player.is_some();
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
        let allowed = voice.permission.granted(want != Want::Off, now, ask_system);
        let denied = want != Want::Off && !allowed;
        let want = if allowed { want } else { Want::Off };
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
            _ if denied => lines.push(Line::Trouble(trouble(MicRefusal::OsDenied))),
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
            self.send(
                lp,
                S::CustomPayload(CustomPayload {
                    channel: starling_voice::CHANNEL.to_owned(),
                    data,
                }),
            );
        }
        lines.extend(
            talking
                .into_iter()
                .filter_map(|id| Some(Line::Speaker(self.remote_player_name(id as u32)?.into()))),
        );
        panel::show(lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_is_asked_once_for_each_wish_to_talk() {
        let (mut permission, start) = (Permission::default(), Instant::now());
        let mut asked = Vec::new();
        let mut at = |millis, wanted, answer| {
            permission.granted(wanted, start + Duration::from_millis(millis), |ask| {
                asked.push((millis, ask));
                answer
            })
        };
        assert!(!at(0, false, true), "nothing is asked before it is wanted");
        assert!(!at(10, true, false));
        assert!(!at(20, true, false));
        assert!(!at(1_500, true, false), "looked at again");
        assert!(!at(1_600, false, false));
        assert!(!at(1_700, true, false), "a new press asks again");
        assert!(at(2_800, true, true));
        assert!(at(9_000, true, false), "once given it stays");
        assert_eq!(
            asked,
            [(10, true), (1_500, false), (1_700, true), (2_800, false)]
        );
    }
}
