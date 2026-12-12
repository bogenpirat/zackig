//! Voice datagrams: a 16-byte header followed by 16-bit mono PCM.
//!
//! ```text
//! 0       version (high 4 bits) and kind (low 4 bits)
//! 1       flags
//! 2..4    delay on the sender's side, in units of 10 us
//! 4..8    timestamp: index of the first sample, counting at 48 kHz
//! 8..16   client to server: session token; server to client: speaker id
//! ```
//!
//! There is no sequence number because the timestamps already reveal lost, repeated and
//! reordered packets.

use crate::{PROTOCOL_VERSION, UserId};

pub const HEADER_LEN: usize = 16;
/// 10 ms, the longest buffer audio devices commonly use. Fits one Ethernet frame.
pub const MAX_SAMPLES: usize = 480;
pub const MAX_DATAGRAM_LEN: usize = HEADER_LEN + MAX_SAMPLES * 2;
const ADDRESS_RANGE: std::ops::Range<usize> = 8..16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Voice = 0,
    /// Answered by the server. Measures the round trip and registers the sender's address.
    Ping = 1,
    Pong = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    /// First packet after a silence.
    pub start: bool,
    /// Last packet before a silence.
    pub end: bool,
}

impl Flags {
    fn to_bits(self) -> u8 {
        u8::from(self.start) | u8::from(self.end) << 1
    }

    fn from_bits(bits: u8) -> Self {
        Self {
            start: bits & 1 != 0,
            end: bits & 2 != 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceHeader {
    pub kind: Kind,
    pub flags: Flags,
    /// Age of the first sample when it reached the network, for the latency display.
    pub sender_delay_us: u32,
    pub timestamp: u32,
    /// Session token or speaker id, depending on the direction.
    pub address: u64,
}

impl VoiceHeader {
    pub fn speaker(&self) -> UserId {
        UserId(self.address as u32)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VoicePacket<'a> {
    pub header: VoiceHeader,
    payload: &'a [u8],
}

impl<'a> VoicePacket<'a> {
    pub fn sample_count(&self) -> usize {
        self.payload.len() / 2
    }

    pub fn samples(&self) -> impl Iterator<Item = i16> + 'a {
        let (pairs, _) = self.payload.as_chunks::<2>();
        pairs.iter().map(|&pair| i16::from_le_bytes(pair))
    }

    /// Content of a ping or pong.
    pub fn ping_time(&self) -> Option<u64> {
        Some(u64::from_le_bytes(self.payload.try_into().ok()?))
    }
}

/// Writes a voice datagram into `out` and returns its length.
///
/// # Panics
/// If there are more than [`MAX_SAMPLES`] samples.
pub fn encode_voice(
    header: &VoiceHeader,
    samples: impl ExactSizeIterator<Item = i16>,
    out: &mut [u8; MAX_DATAGRAM_LEN],
) -> usize {
    let len = HEADER_LEN + samples.len() * 2;
    assert!(len <= MAX_DATAGRAM_LEN, "voice packet too long");
    encode_header(header, out);
    let (pairs, _) = out[HEADER_LEN..len].as_chunks_mut::<2>();
    for (pair, sample) in pairs.iter_mut().zip(samples) {
        *pair = sample.to_le_bytes();
    }
    len
}

pub fn encode_ping(token: u64, time: u64) -> [u8; HEADER_LEN + 8] {
    let header = VoiceHeader {
        kind: Kind::Ping,
        flags: Flags::default(),
        sender_delay_us: 0,
        timestamp: 0,
        address: token,
    };
    let mut out = [0; HEADER_LEN + 8];
    encode_header(&header, &mut out);
    out[HEADER_LEN..].copy_from_slice(&time.to_le_bytes());
    out
}

fn encode_header(header: &VoiceHeader, out: &mut [u8]) {
    let delay = u16::try_from(header.sender_delay_us / 10).unwrap_or(u16::MAX);
    out[0] = PROTOCOL_VERSION << 4 | header.kind as u8;
    out[1] = header.flags.to_bits();
    out[2..4].copy_from_slice(&delay.to_le_bytes());
    out[4..8].copy_from_slice(&header.timestamp.to_le_bytes());
    out[ADDRESS_RANGE].copy_from_slice(&header.address.to_le_bytes());
}

/// Parses a datagram. Returns `None` for anything that is not a valid packet.
pub fn decode(datagram: &[u8]) -> Option<VoicePacket<'_>> {
    let (header, payload) = datagram.split_first_chunk::<HEADER_LEN>()?;
    if header[0] >> 4 != PROTOCOL_VERSION {
        return None;
    }
    let kind = match header[0] & 0x0F {
        0 if payload.len().is_multiple_of(2) && payload.len() <= MAX_SAMPLES * 2 => Kind::Voice,
        1 if payload.len() == 8 => Kind::Ping,
        2 if payload.len() == 8 => Kind::Pong,
        _ => return None,
    };
    let [_, flags, d0, d1, t0, t1, t2, t3, address @ ..] = *header;
    Some(VoicePacket {
        header: VoiceHeader {
            kind,
            flags: Flags::from_bits(flags),
            sender_delay_us: u32::from(u16::from_le_bytes([d0, d1])) * 10,
            timestamp: u32::from_le_bytes([t0, t1, t2, t3]),
            address: u64::from_le_bytes(address),
        },
        payload,
    })
}

/// Turns a datagram received from a client into the one to send on, in place.
/// This also keeps the sender's secret session token from reaching other clients.
///
/// # Panics
/// If `datagram` is shorter than a header; only call this after [`decode`] succeeded.
pub fn readdress(datagram: &mut [u8], kind: Kind, speaker: UserId) {
    datagram[0] = PROTOCOL_VERSION << 4 | kind as u8;
    datagram[ADDRESS_RANGE].copy_from_slice(&u64::from(speaker.0).to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: VoiceHeader = VoiceHeader {
        kind: Kind::Voice,
        flags: Flags {
            start: true,
            end: false,
        },
        sender_delay_us: 3_210,
        timestamp: 0xDEAD_BEEF,
        address: 0x0123_4567_89AB_CDEF,
    };

    #[test]
    fn voice_round_trip() {
        let samples: Vec<i16> = (0..MAX_SAMPLES as i16).map(|s| s * 60 - 14_000).collect();
        let mut datagram = [0; MAX_DATAGRAM_LEN];
        let len = encode_voice(&HEADER, samples.iter().copied(), &mut datagram);
        let packet = decode(&datagram[..len]).unwrap();
        assert_eq!(packet.header, HEADER);
        assert_eq!(packet.samples().collect::<Vec<_>>(), samples);
    }

    #[test]
    fn forwarding_replaces_the_token_and_nothing_else() {
        let mut datagram = [0; MAX_DATAGRAM_LEN];
        let len = encode_voice(&HEADER, [1, 2, 3].into_iter(), &mut datagram);
        readdress(&mut datagram[..len], Kind::Voice, UserId(7));
        let packet = decode(&datagram[..len]).unwrap();
        let expected = VoiceHeader {
            address: 7,
            ..HEADER
        };
        assert_eq!(packet.header, expected);
        assert_eq!(packet.samples().collect::<Vec<_>>(), [1, 2, 3]);
    }

    #[test]
    fn ping_round_trip() {
        let mut datagram = encode_ping(99, 123_456_789);
        assert_eq!(decode(&datagram).unwrap().header.kind, Kind::Ping);
        readdress(&mut datagram, Kind::Pong, UserId(0));
        let pong = decode(&datagram).unwrap();
        assert_eq!(pong.header.kind, Kind::Pong);
        assert_eq!(pong.ping_time(), Some(123_456_789));
    }

    #[test]
    fn malformed_datagrams_are_rejected() {
        let valid = encode_ping(1, 2);
        for len in 0..valid.len() {
            assert!(decode(&valid[..len]).is_none(), "length {len}");
        }
        let mut wrong_version = valid;
        wrong_version[0] = 0xF1;
        assert!(decode(&wrong_version).is_none());
        let mut unknown_kind = valid;
        unknown_kind[0] = PROTOCOL_VERSION << 4 | 9;
        assert!(decode(&unknown_kind).is_none());
        let mut voice = vec![0; MAX_DATAGRAM_LEN + 2];
        voice[0] = PROTOCOL_VERSION << 4;
        assert!(decode(&voice).is_none(), "oversized");
        assert!(decode(&voice[..HEADER_LEN + 3]).is_none(), "half a sample");
    }
}
