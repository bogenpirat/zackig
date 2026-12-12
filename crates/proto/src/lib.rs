//! The wire format shared by client and server. No I/O happens here.

mod control;
mod voice;

pub use control::{
    ChannelId, ChannelInfo, ClientMessage, ControlError, ServerMessage, UserId, UserInfo,
    read_message, write_message,
};
pub use voice::{
    Flags, HEADER_LEN, Kind, MAX_DATAGRAM_LEN, MAX_SAMPLES, VoiceHeader, VoicePacket, decode,
    encode_ping, encode_voice, readdress,
};

pub const PROTOCOL_VERSION: u8 = 1;
/// TCP for control messages and UDP for voice both use this port by default.
pub const DEFAULT_PORT: u16 = 47_800;
/// Sample rate of all voice on the wire.
pub const SAMPLE_RATE: u32 = 48_000;
