//! Starling: voice chat on the server (crates/starling-voice). A player's frames are passed to those
//! near them on the network thread that read them, never waiting for a tick; the hub says where
//! everyone is at each tick's end.
use super::conn::PlayerSender;
use super::hub::Hub;
use super::player_body::GuestRead;
use super::player_progress::PlayerProgress;
use starling_voice::relay::{Outlet, Place, Relay};
use sunrise_protocol::packets::{configuration::CustomPayload, play};

pub(super) type Voices = Relay<PlayerSender>;

/// The server's voice chat. `STARLING_VOICE=0` turns it off: no client is answered.
pub(super) fn voices() -> Voices {
    Relay::new(std::env::var_os("STARLING_VOICE").is_none_or(|v| v != "0"))
}

/// Where a player speaks from and hears: their eyes, above their feet.
const EYES: f64 = 1.62;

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
    /// Tells voice chat where the players are now. Called beside [`Hub::end_tick`], which does not
    /// see the players' bodies.
    pub fn place_voices(&self, players: &impl PlayerProgress) {
        let online = self.guests.iter();
        let placed = online
            .filter(|g| g.participates_online() && g.placed)
            .filter_map(|g| Some((GuestRead::of(g, players)?, g)));
        self.lan.shared.voices.places(placed.map(|(read, g)| {
            let [x, y, z] = read.position();
            Place {
                conn: g.conn,
                entity: g.entity_id,
                level: &g.dimension,
                at: [x, y + EYES, z],
                spectator: read.spectator(),
                alive: !read.body.death.dead,
            }
        }));
    }
}
