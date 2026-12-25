//! Proximity voice chat carried by the game's own connection, as a custom payload of the play
//! state on [`CHANNEL`]: no port, no second connection.
//!
//! - [`wire`]: the bytes both sides exchange.
//! - [`relay`]: the server's side. It passes each frame to the players near the one who speaks, on
//!   the network thread that read it.
//! - `capture` and `playback` (`client`): the player's microphone and the voices around them.
//! - `panel` (`client`): the settings and what the HUD shows.
//!
//! A server without voice discards the channel, and a client that never says hello is never sent
//! a voice packet, so either side works with one that has no voice.
#![forbid(unsafe_code)]

#[cfg(feature = "client")]
pub mod capture;
#[cfg(feature = "client")]
pub mod panel;
#[cfg(feature = "client")]
pub mod playback;
pub mod relay;
pub mod wire;

/// The payload channel, both ways.
pub const CHANNEL: &str = "starling:voice";
/// The version of the bytes in [`wire`].
pub const VERSION: u8 = 1;
/// How far a voice is heard, in blocks.
pub const RANGE: u8 = 48;
/// Samples a second, mono.
pub const RATE: u32 = 48_000;
/// Samples in a frame: 40 ms.
pub const FRAME: usize = 1_920;
/// The longest encoded frame, in bytes.
pub const MAX_OPUS: usize = 400;
