//! Control messages: length-prefixed `postcard` over TCP.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

/// Far above any real message, low enough that a bad peer cannot exhaust memory.
const MAX_MESSAGE_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UserId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChannelId(pub u16);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMessage {
    /// Must be the first message.
    Hello {
        version: u8,
        name: String,
    },
    Join(ChannelId),
    SetStatus {
        muted: bool,
        deafened: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMessage {
    Welcome {
        user: UserId,
        /// Proves on the voice socket which client a datagram comes from.
        token: u64,
        channels: Vec<ChannelInfo>,
    },
    /// The connection is closed after this.
    Rejected { reason: String },
    /// Everyone connected. Sent in full after every change.
    Users(Vec<UserInfo>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub id: ChannelId,
    pub name: String,
    /// Speakers hear themselves here, for testing.
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    pub id: UserId,
    pub name: String,
    pub channel: ChannelId,
    pub muted: bool,
    pub deafened: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("connection failed: {0}")]
    Io(#[from] io::Error),
    #[error("received a message this version does not understand")]
    Malformed(#[from] postcard::Error),
    #[error("received a message of {0} bytes, which is over the limit")]
    TooLong(usize),
}

pub fn write_message<M: Serialize>(
    stream: &mut impl Write,
    message: &M,
) -> Result<(), ControlError> {
    let body = postcard::to_stdvec(message)?;
    if body.len() > MAX_MESSAGE_LEN {
        return Err(ControlError::TooLong(body.len()));
    }
    // One write, so that the length and the body leave in the same TCP segment.
    let mut framed = Vec::with_capacity(4 + body.len());
    framed.extend_from_slice(&(body.len() as u32).to_le_bytes());
    framed.extend_from_slice(&body);
    stream.write_all(&framed)?;
    Ok(())
}

pub fn read_message<M: DeserializeOwned>(stream: &mut impl Read) -> Result<M, ControlError> {
    let mut len = [0; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE_LEN {
        return Err(ControlError::TooLong(len));
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body)?;
    Ok(postcard::from_bytes(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_back_to_back() {
        let messages = [
            ClientMessage::Hello {
                version: 1,
                name: "Jürgen".into(),
            },
            ClientMessage::Join(ChannelId(3)),
        ];
        let mut wire = Vec::new();
        for message in &messages {
            write_message(&mut wire, message).unwrap();
        }
        let mut reader = wire.as_slice();
        for message in &messages {
            assert_eq!(
                &read_message::<ClientMessage>(&mut reader).unwrap(),
                message
            );
        }
    }

    #[test]
    fn hostile_length_is_refused_before_allocating() {
        let wire = u32::MAX.to_le_bytes();
        let result = read_message::<ClientMessage>(&mut wire.as_slice());
        assert!(matches!(result, Err(ControlError::TooLong(_))));
    }
}
