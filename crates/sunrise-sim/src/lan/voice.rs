//! Starling: voice chat on the server (crates/starling-voice). A player's frames are passed to those
//! near them on the network thread that read them, never waiting for a tick; the hub says where
//! everyone is at each tick's end.
use super::conn::PlayerSender;
use super::hub::Hub;
use starling_voice::relay::{Outlet, Place, Relay};
use sunrise_protocol::packets::{configuration::CustomPayload, play};

pub(super) type Voices = Relay<PlayerSender>;

/// The server's voice chat. `STARLING_VOICE=0` turns it off: no client is answered.
pub(super) fn voices() -> Voices {
    Relay::new(std::env::var_os("STARLING_VOICE").is_none_or(|v| v != "0"))
}

/// Where a player speaks from and hears: their eyes, above their feet.
const EYES: f64 = 1.62;
const SPECTATOR: i32 = 3;

impl Outlet for PlayerSender {
    fn voice(&self, body: &[u8]) -> bool {
        let packet = play::Clientbound::CustomPayload(CustomPayload {
            channel: starling_voice::CHANNEL.to_owned(),
            data: body.to_vec(),
        });
        self.send_voice(packet.encode())
    }
}

impl Hub {
    /// Tells voice chat where the players are now.
    pub(super) fn place_voices(&self) {
        let players = self.guests.iter();
        let placed = players.filter(|g| g.participates_online() && g.placed);
        self.lan.shared.voices.places(placed.map(|g| Place {
            conn: g.conn,
            entity: g.entity_id,
            level: &g.dimension,
            at: [g.position[0], g.position[1] + EYES, g.position[2]],
            spectator: g.game_mode == SPECTATOR,
            alive: !g.dead,
        }));
    }
}
