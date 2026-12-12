use socket2::Socket;
use std::io;
use std::net::{SocketAddr, UdpSocket};

/// "Expedited forwarding", the usual marking for voice, shifted into the TOS byte.
const VOICE_TOS: u32 = 46 << 2;

pub fn prepare_voice_socket(socket: &Socket) -> io::Result<()> {
    // Refused for IPv6 sockets. Voice works without the marking.
    let _ = socket.set_tos_v4(VOICE_TOS);
    Ok(())
}

/// Does nothing: raising priority needs administrator rights on these systems.
pub fn raise_thread_priority() {}

/// Voice marking is a socket option here, so single destinations need no handling.
pub struct VoicePriority;

impl VoicePriority {
    pub fn new(_socket: &UdpSocket) -> Self {
        Self
    }

    pub fn add_destination(&self, _address: SocketAddr) {}
}
