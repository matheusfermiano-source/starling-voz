//! The server's side: who speaks, who hears them.
use crate::RANGE;
use crate::wire::{self, FromClient};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// The frames a second a client may send on average: speech is 25.
const FRAMES_A_SECOND: f32 = 30.0;
/// The frames it may send at once: what a network that stalled hands over together.
const BURST: f32 = 10.0;

/// A client's connection, as the relay writes to it.
pub trait Outlet {
    /// Queues a payload body. False when the client is behind: the voice is dropped, never the
    /// connection.
    fn voice(&self, body: &[u8]) -> bool;
}

/// Where a player is this tick.
#[derive(Clone, Copy, Debug)]
pub struct Place<'a> {
    pub conn: u32,
    pub entity: i32,
    pub level: &'a str,
    pub at: [f64; 3],
    pub spectator: bool,
    pub alive: bool,
}

/// One connection.
struct Member<O> {
    outlet: O,
    /// It said hello: it is sent voices, and its own is passed on.
    voice: bool,
    /// None before the player is in a world.
    place: Option<Spot>,
    /// The frames it may send now, and when that was counted.
    allowance: f32,
    counted: Option<Instant>,
}

/// A [`Place`], kept between ticks.
struct Spot {
    entity: i32,
    level: String,
    at: [f64; 3],
    spectator: bool,
    alive: bool,
}

impl<O> Member<O> {
    /// Whether one more frame is within the allowance.
    fn may_send(&mut self, now: Instant) -> bool {
        if let Some(counted) = self.counted {
            let passed = now.saturating_duration_since(counted).as_secs_f32();
            self.allowance = (self.allowance + passed * FRAMES_A_SECOND).min(BURST);
        }
        self.counted = Some(now);
        let may = self.allowance >= 1.0;
        if may {
            self.allowance -= 1.0;
        }
        may
    }
}

impl Spot {
    /// Whether a player here hears one who speaks at `from`.
    fn hears(&self, from: &Spot) -> bool {
        let range = f64::from(RANGE);
        let far: f64 = self
            .at
            .iter()
            .zip(from.at)
            .map(|(a, b)| (a - b).powi(2))
            .sum();
        self.level == from.level && far <= range * range && (!from.spectator || self.spectator)
    }
}

/// The players' voices. Network threads bring the frames ([`received`](Self::received)); the game
/// says once a tick where everyone is ([`places`](Self::places)).
pub struct Relay<O> {
    on: bool,
    members: Mutex<HashMap<u32, Member<O>>>,
}

impl<O: Outlet> Relay<O> {
    /// A relay that answers no hello when not `on`, so no client shows its voice chat.
    pub fn new(on: bool) -> Self {
        Self {
            on,
            members: Mutex::default(),
        }
    }

    fn members(&self) -> MutexGuard<'_, HashMap<u32, Member<O>>> {
        self.members.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A connection entered the play state.
    pub fn joined(&self, conn: u32, outlet: O) {
        if self.on {
            self.members().insert(
                conn,
                Member {
                    outlet,
                    voice: false,
                    place: None,
                    allowance: BURST,
                    counted: None,
                },
            );
        }
    }

    pub fn left(&self, conn: u32) {
        self.members().remove(&conn);
    }

    /// Where every player in a world is. One left out neither speaks nor hears.
    pub fn places<'a>(&self, places: impl Iterator<Item = Place<'a>>) {
        if !self.on {
            return;
        }
        let mut members = self.members();
        let mut old: HashMap<u32, Spot> = members
            .iter_mut()
            .filter_map(|(conn, m)| Some((*conn, m.place.take()?)))
            .collect();
        for p in places {
            let Some(member) = members.get_mut(&p.conn) else {
                continue;
            };
            // The level's name is kept while it is the same: this runs every tick.
            let level = match old.remove(&p.conn) {
                Some(spot) if spot.level == p.level => spot.level,
                _ => p.level.to_owned(),
            };
            member.place = Some(Spot {
                entity: p.entity,
                level,
                at: p.at,
                spectator: p.spectator,
                alive: p.alive,
            });
        }
    }

    /// A payload of `conn` on [`CHANNEL`](crate::CHANNEL). What does not read is ignored.
    pub fn received(&self, conn: u32, data: &[u8], now: Instant) {
        let mut members = self.members();
        let Some(member) = members.get_mut(&conn) else {
            return;
        };
        match FromClient::parse(data) {
            Some(FromClient::Hello(_)) => {
                member.voice = true;
                member.outlet.voice(&wire::welcome(RANGE));
            }
            Some(FromClient::Frame { seq, opus }) if member.voice && member.may_send(now) => {
                let Some(from) = members[&conn].place.as_ref().filter(|p| p.alive) else {
                    return;
                };
                let body = wire::relayed(from.entity, seq, from.at.map(|v| v as f32), opus);
                for (other, listener) in members.iter() {
                    if *other != conn
                        && listener.voice
                        && listener.place.as_ref().is_some_and(|p| p.hears(from))
                    {
                        listener.outlet.voice(&body);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{self, FromServer};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Clone, Default)]
    struct Client {
        got: Arc<Mutex<Vec<Vec<u8>>>>,
        behind: Arc<std::sync::atomic::AtomicBool>,
    }
    impl Outlet for Client {
        fn voice(&self, body: &[u8]) -> bool {
            if self.behind.load(std::sync::atomic::Ordering::Relaxed) {
                return false;
            }
            self.got.lock().unwrap().push(body.to_vec());
            true
        }
    }
    impl Client {
        /// The entities it heard, in order, since the last call.
        fn heard(&self) -> Vec<i32> {
            self.got
                .lock()
                .unwrap()
                .drain(..)
                .filter_map(|b| match FromServer::parse(&b) {
                    Some(FromServer::Frame { entity, .. }) => Some(entity),
                    _ => None,
                })
                .collect()
        }
    }

    const NOW: fn() -> Instant = Instant::now;

    fn place(conn: u32, x: f64) -> Place<'static> {
        Place {
            conn,
            entity: conn as i32 * 10,
            level: "minecraft:overworld",
            at: [x, 64.0, 0.0],
            spectator: false,
            alive: true,
        }
    }

    /// Players 1.. at `places`, each with voice.
    fn server(places: &[Place<'_>]) -> (Relay<Client>, Vec<Client>) {
        let relay = Relay::new(true);
        let clients: Vec<Client> = places
            .iter()
            .map(|p| {
                let client = Client::default();
                relay.joined(p.conn, client.clone());
                relay.received(p.conn, &wire::hello(), NOW());
                client.got.lock().unwrap().clear();
                client
            })
            .collect();
        relay.places(places.iter().copied());
        (relay, clients)
    }

    fn speak(relay: &Relay<Client>, conn: u32) {
        relay.received(conn, &wire::frame(1, &[1, 2, 3]), NOW());
    }

    #[test]
    fn a_hello_is_answered() {
        let relay = Relay::new(true);
        let client = Client::default();
        relay.joined(1, client.clone());
        relay.received(1, &wire::hello(), NOW());
        assert_eq!(*client.got.lock().unwrap(), [wire::welcome(48)]);
    }

    #[test]
    fn a_voice_reaches_the_players_in_range_only() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 47.0), place(3, 49.0)]);
        speak(&relay, 1);
        assert_eq!(c[0].heard(), Vec::<i32>::new(), "their own voice");
        assert_eq!(c[1].heard(), [10]);
        assert_eq!(c[2].heard(), Vec::<i32>::new());
    }

    #[test]
    fn a_voice_stays_in_its_dimension() {
        let nether = Place {
            level: "minecraft:the_nether",
            ..place(2, 0.0)
        };
        let (relay, c) = server(&[place(1, 0.0), nether]);
        speak(&relay, 1);
        assert_eq!(c[1].heard(), Vec::<i32>::new());
        relay.places([place(1, 0.0), place(2, 0.0)].into_iter());
        speak(&relay, 1);
        assert_eq!(c[1].heard(), [10]);
    }

    #[test]
    fn a_client_without_voice_is_sent_nothing_and_passes_nothing_on() {
        let (relay, c) = server(&[place(1, 0.0)]);
        let old = Client::default();
        relay.joined(2, old.clone());
        relay.places([place(1, 0.0), place(2, 1.0)].into_iter());
        speak(&relay, 1);
        speak(&relay, 2);
        assert!(old.got.lock().unwrap().is_empty());
        assert_eq!(c[0].heard(), Vec::<i32>::new());
    }

    #[test]
    fn a_spectator_is_heard_by_spectators_only() {
        let ghost = |conn| Place {
            spectator: true,
            ..place(conn, 0.0)
        };
        let (relay, c) = server(&[ghost(1), place(2, 0.0), ghost(3)]);
        speak(&relay, 1);
        assert_eq!(c[1].heard(), Vec::<i32>::new());
        assert_eq!(c[2].heard(), [10]);
        speak(&relay, 2);
        assert_eq!(c[0].heard(), [20]);
    }

    #[test]
    fn the_dead_do_not_speak_but_hear() {
        let dead = Place {
            alive: false,
            ..place(1, 0.0)
        };
        let (relay, c) = server(&[dead, place(2, 0.0)]);
        speak(&relay, 1);
        assert_eq!(c[1].heard(), Vec::<i32>::new());
        speak(&relay, 2);
        assert_eq!(c[0].heard(), [20]);
    }

    #[test]
    fn a_flood_is_dropped_past_the_allowance() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 0.0)]);
        let start = NOW() + Duration::from_secs(5);
        for _ in 0..200 {
            relay.received(1, &wire::frame(0, &[1]), start);
        }
        assert_eq!(c[1].heard().len(), 10, "the burst allowance");
        relay.received(1, &wire::frame(0, &[1]), start + Duration::from_secs(1));
        assert_eq!(c[1].heard().len(), 1, "speech goes on afterwards");
    }

    #[test]
    fn steady_speech_is_never_dropped() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 0.0)]);
        let start = NOW() + Duration::from_secs(5);
        for i in 0..250 {
            relay.received(
                1,
                &wire::frame(i, &[1]),
                start + Duration::from_millis(40) * u32::from(i),
            );
        }
        assert_eq!(c[1].heard().len(), 250);
    }

    #[test]
    fn a_client_that_is_behind_misses_the_voice_only() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 0.0), place(3, 0.0)]);
        c[1].behind
            .store(true, std::sync::atomic::Ordering::Relaxed);
        speak(&relay, 1);
        assert_eq!(c[2].heard(), [10]);
        c[1].behind
            .store(false, std::sync::atomic::Ordering::Relaxed);
        speak(&relay, 1);
        assert_eq!(c[1].heard(), [10]);
    }

    #[test]
    fn a_player_who_left_neither_speaks_nor_hears() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 0.0)]);
        relay.left(2);
        speak(&relay, 1);
        speak(&relay, 2);
        assert_eq!(c[0].heard(), Vec::<i32>::new());
        assert_eq!(c[1].heard(), Vec::<i32>::new());
    }

    #[test]
    fn a_player_not_in_a_world_yet_is_not_heard() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 0.0)]);
        relay.places([place(1, 0.0)].into_iter());
        speak(&relay, 2);
        speak(&relay, 1);
        assert_eq!(c[0].heard(), Vec::<i32>::new());
        assert_eq!(c[1].heard(), Vec::<i32>::new());
    }

    #[test]
    fn bytes_that_do_not_read_do_nothing() {
        let (relay, c) = server(&[place(1, 0.0), place(2, 0.0)]);
        for bad in [&[][..], &[1], &[7, 7, 7], &[1; 5_000]] {
            relay.received(1, bad, NOW());
        }
        relay.received(99, &wire::frame(1, &[1]), NOW());
        assert_eq!(c[1].heard(), Vec::<i32>::new());
    }

    #[test]
    fn a_relay_turned_off_answers_nobody() {
        let relay = Relay::new(false);
        let client = Client::default();
        relay.joined(1, client.clone());
        relay.received(1, &wire::hello(), NOW());
        assert!(client.got.lock().unwrap().is_empty());
    }
}
