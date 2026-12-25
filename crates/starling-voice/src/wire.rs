//! The bytes on [`CHANNEL`](crate::CHANNEL): one kind byte, then big-endian fields. Whatever does
//! not read (short, too long, an unknown kind) is `None`, for the reader to ignore.
use crate::MAX_OPUS;

/// What a client sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromClient<'a> {
    /// The client has voice, of this version.
    Hello(u8),
    /// 40 ms of the player's voice; no bytes when they stop speaking.
    Frame { seq: u16, opus: &'a [u8] },
}

/// What a server sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FromServer<'a> {
    /// The server passes voice on, heard within `range` blocks.
    Welcome { version: u8, range: u8 },
    /// 40 ms of the voice of `entity`, who speaks at `at`; no bytes when they stop.
    Frame {
        entity: i32,
        seq: u16,
        at: [f32; 3],
        opus: &'a [u8],
    },
}

/// The client's greeting, sent once it plays.
pub fn hello() -> Vec<u8> {
    vec![0, crate::VERSION]
}

/// A client's frame.
pub fn frame(seq: u16, opus: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + opus.len());
    out.push(1);
    out.extend(seq.to_be_bytes());
    out.extend(opus);
    out
}

/// The server's answer to a greeting.
pub fn welcome(range: u8) -> Vec<u8> {
    vec![0, crate::VERSION, range]
}

/// A frame passed on, with who speaks and where.
pub fn relayed(entity: i32, seq: u16, at: [f32; 3], opus: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(19 + opus.len());
    out.push(1);
    out.extend(entity.to_be_bytes());
    out.extend(seq.to_be_bytes());
    for v in at {
        out.extend(v.to_be_bytes());
    }
    out.extend(opus);
    out
}

impl<'a> FromClient<'a> {
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        match data {
            [0, version, ..] => Some(Self::Hello(*version)),
            [1, a, b, opus @ ..] if opus.len() <= MAX_OPUS => Some(Self::Frame {
                seq: u16::from_be_bytes([*a, *b]),
                opus,
            }),
            _ => None,
        }
    }
}

impl<'a> FromServer<'a> {
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        match data {
            [0, version, range, ..] => Some(Self::Welcome {
                version: *version,
                range: *range,
            }),
            [1, rest @ ..] => {
                let (entity, rest) = rest.split_first_chunk::<4>()?;
                let (seq, rest) = rest.split_first_chunk::<2>()?;
                let (x, rest) = rest.split_first_chunk::<4>()?;
                let (y, rest) = rest.split_first_chunk::<4>()?;
                let (z, opus) = rest.split_first_chunk::<4>()?;
                let at = [x, y, z].map(|v| f32::from_be_bytes(*v));
                (opus.len() <= MAX_OPUS && at.iter().all(|v| v.is_finite())).then_some(
                    Self::Frame {
                        entity: i32::from_be_bytes(*entity),
                        seq: u16::from_be_bytes(*seq),
                        at,
                        opus,
                    },
                )
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clients_bytes_read_back() {
        assert_eq!(hello(), [0, 1]);
        assert_eq!(FromClient::parse(&hello()), Some(FromClient::Hello(1)));
        let sent = frame(0x0102, &[0xAA, 0xBB]);
        assert_eq!(sent, [1, 1, 2, 0xAA, 0xBB]);
        assert_eq!(
            FromClient::parse(&sent),
            Some(FromClient::Frame {
                seq: 0x0102,
                opus: &[0xAA, 0xBB]
            })
        );
    }

    #[test]
    fn a_servers_bytes_read_back() {
        assert_eq!(welcome(48), [0, 1, 48]);
        assert_eq!(
            FromServer::parse(&welcome(48)),
            Some(FromServer::Welcome {
                version: 1,
                range: 48
            })
        );
        let sent = relayed(7, 0x0102, [1.5, 64.0, -2.0], &[0xAA]);
        assert_eq!(
            sent,
            [
                1, 0, 0, 0, 7, 1, 2, 0x3F, 0xC0, 0, 0, 0x42, 0x80, 0, 0, 0xC0, 0, 0, 0, 0xAA
            ]
        );
        assert_eq!(
            FromServer::parse(&sent),
            Some(FromServer::Frame {
                entity: 7,
                seq: 0x0102,
                at: [1.5, 64.0, -2.0],
                opus: &[0xAA]
            })
        );
    }

    #[test]
    fn an_empty_frame_is_the_end_of_speech() {
        assert_eq!(
            FromClient::parse(&frame(9, &[])),
            Some(FromClient::Frame { seq: 9, opus: &[] })
        );
    }

    #[test]
    fn bytes_that_do_not_read_are_nothing() {
        for bad in [&[][..], &[0], &[1], &[1, 0], &[2, 0, 0], &[255]] {
            assert_eq!(FromClient::parse(bad), None, "{bad:?}");
        }
        assert_eq!(FromClient::parse(&frame(0, &[0; MAX_OPUS + 1])), None);
        assert!(FromClient::parse(&frame(0, &[0; MAX_OPUS])).is_some());
        for bad in [&[][..], &[0, 1], &[1, 0, 0, 0, 7, 1, 2, 0], &[9, 9, 9]] {
            assert_eq!(FromServer::parse(bad), None, "{bad:?}");
        }
        assert_eq!(
            FromServer::parse(&relayed(1, 0, [0.0; 3], &[0; MAX_OPUS + 1])),
            None
        );
        assert_eq!(
            FromServer::parse(&relayed(1, 0, [f32::NAN, 0.0, 0.0], &[1])),
            None
        );
    }
}
