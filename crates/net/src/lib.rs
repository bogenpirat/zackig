//! Sockets and threads tuned for voice, on every platform the server supports.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(not(windows))]
mod other;
#[cfg(not(windows))]
use other as platform;

pub use platform::{VoicePriority, raise_thread_priority};

use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{SocketAddr, UdpSocket};

/// Room for about 100 ms of voice from ten speakers. A voice thread that was paused
/// briefly can catch up without losing packets.
const SOCKET_BUFFER: usize = 512 * 1024;

/// A UDP socket that keeps working when single peers disappear.
pub fn bind_voice_socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    socket.set_recv_buffer_size(SOCKET_BUFFER)?;
    socket.set_send_buffer_size(SOCKET_BUFFER)?;
    platform::prepare_voice_socket(&socket)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}
