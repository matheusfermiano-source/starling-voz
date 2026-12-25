# Voice chat

Proximity voice chat (`crates/starling-voice`) over the game's own connection: Opus frames in custom payloads of the
play state, on the channel `starling:voice`, both ways. There is no port and no second connection. A client says hello
when it starts playing; a server that has voice chat welcomes it, and only then does the client send its voice. A
server without it discards the greeting, and a client that never greeted is sent nothing, so either side works with
one that has no voice chat.

## Bytes

A kind byte, then big-endian fields. What does not read is ignored.

| From | Kind | Fields |
|---|---|---|
| client | 0, hello | `u8` version (1) |
| client | 1, frame | `u16` sequence, Opus bytes |
| server | 0, welcome | `u8` version (1), `u8` range in blocks |
| server | 1, frame | `i32` entity id of the speaker, `u16` sequence, `f32` x, y, z of the speaker's eyes, Opus bytes |

A frame is 40 ms of mono sound at 48 kHz. Its Opus bytes are limited by `MAX_OPUS`; a frame with none ends an
utterance. The constants are in `crates/starling-voice/src/lib.rs`.

## The server

`relay.rs` passes a frame to every greeted player in the speaker's level within the range, on the network thread that
read it, without waiting for a tick. The hub gives it the players' places at each tick's end
(`crates/sunrise-sim/src/lan/voice.rs`). The dead do not speak, and spectators are heard by spectators only. A client
that sends more frames than speech has is held back, and one whose connection is behind misses frames instead of
hearing them late. `STARLING_VOICE=0` in the server's environment turns voice chat off. Nothing is stored.

## The client

`capture.rs` reads the microphone, `playback.rs` plays each speaker from their place, `panel.rs` holds the settings,
the texts and the HUD, and `crates/sunrise-client-gameplay/src/game/starling/voice.rs` joins them to the game. The
microphone opens the first time the player talks and closes shortly after they stop. On Android the game asks for the
microphone's permission at that moment.
