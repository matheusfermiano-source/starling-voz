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
        self.lan.shared.voices.places(self.voice_places(players));
    }

    fn voice_places<'a>(
        &'a self,
        players: &'a impl PlayerProgress,
    ) -> impl Iterator<Item = Place<'a>> {
        let online = self.guests.iter();
        let placed = online
            .filter(|g| g.participates_online() && g.placed)
            .filter_map(|g| Some((GuestRead::of(g, players)?, g)));
        placed.map(|(read, g)| {
            let [x, y, z] = read.position();
            Place {
                conn: g.conn,
                entity: g.entity_id,
                level: &g.dimension,
                at: [x, y + EYES, z],
                spectator: read.spectator(),
                alive: !read.body.death.dead,
            }
        })
    }
}

#[cfg(test)]
impl Hub {
    /// [`Hub::place_voices`], with one more listener at `at`.
    fn place_voices_with(&self, players: &impl PlayerProgress, conn: u32, at: [f64; 3]) {
        let listener = Place {
            conn,
            entity: 99,
            level: "minecraft:overworld",
            at,
            spectator: false,
            alive: true,
        };
        let voices = &self.lan.shared.voices;
        voices.places(self.voice_places(players).chain([listener]));
    }
}

#[cfg(test)]
mod tests {
    use super::super::conn::hold_and_budget_tests::pooled_unadopted;
    use super::super::hub::tests::hub_with_sync;
    use crate::lan::Holding;
    use crate::lan::player_body::PlayerBodies;
    use starling_voice::wire;
    use std::time::Instant;
    use sunrise_protocol::connection::Framing;

    /// Bob is where the hub's record of his body says, not where he joined; and what the tick holds
    /// for a listener does not hold a voice.
    #[test]
    fn a_voice_comes_from_where_the_players_body_is() {
        let (hub, _rx, mut slab) = hub_with_sync(crate::lan::data::SyncData::empty());
        let bob = hub.guests.iter().next().unwrap();
        let (key, conn, entity) = (bob.player, bob.conn, bob.entity_id);
        let voices = &hub.lan.shared.voices;
        let (speaker, _) = pooled_unadopted(Framing::Network(None), true);
        let (listener, heard) = pooled_unadopted(Framing::Network(None), true);
        let now = Instant::now();
        voices.joined(conn, speaker);
        voices.joined(99, listener);
        voices.received(conn, &wire::hello(), now);
        voices.received(99, &wire::hello(), now);
        assert_eq!(heard.queued_contents().len(), 1, "the welcome");

        // Before anyone is placed no voice is passed on.
        voices.received(conn, &wire::frame(0, &[7; 20]), now);
        assert_eq!(heard.queued_contents().len(), 1);

        slab.body_parts(key)
            .unwrap()
            .body
            .set_position([10.5, 70.0, -3.5]);
        let hears = |from: &crate::lan::TestSlab, at: [f64; 3], seq: u16| {
            hub.place_voices_with(from, 99, at);
            let _held = Holding::start();
            let before = heard.queued_contents().len();
            voices.received(conn, &wire::frame(seq, &[7; 20]), now);
            heard.queued_contents().split_off(before)
        };
        let near = hears(&slab, [20.0, 70.0, 0.0], 1);
        assert_eq!(near.len(), 1);
        let relayed = wire::relayed(entity, 1, [10.5, 71.62, -3.5], &[7; 20]);
        assert!(near[0].ends_with(&relayed), "{:?}", near[0]);
        assert!(hears(&slab, [200.0, 70.0, 0.0], 2).is_empty(), "too far");
        slab.body_parts(key).unwrap().death.dead = true;
        assert!(hears(&slab, [20.0, 70.0, 0.0], 3).is_empty(), "the dead");
    }
}
