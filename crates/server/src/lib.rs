//! Forwards voice between clients. It never decodes, buffers or mixes audio.

mod config;
mod control;
mod rooms;
mod voice;

pub use config::{Config, ConfigError};

use rooms::Rooms;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use zackig_net::bind_voice_socket;

/// Starts the server in the background and returns the address it listens on.
/// Port 0 picks a free port. The server runs until the process ends.
pub fn start(config: &Config) -> io::Result<SocketAddr> {
    let (listener, socket) = bind(config.port)?;
    let address = listener.local_addr()?;
    let rooms = Arc::new(Mutex::new(Rooms::new(config.channels())));
    voice::spawn(socket, Arc::clone(&rooms))?;
    control::spawn(listener, rooms)?;
    Ok(address)
}

/// Opens the same port for TCP and UDP.
fn bind(port: u16) -> io::Result<(TcpListener, UdpSocket)> {
    const ATTEMPTS: usize = 20;
    if port != 0 {
        return bind_exactly(port);
    }
    // The system only knows how to pick a port that is free for one protocol. Above this
    // range, Windows also reserves whole blocks of ports for virtual machines.
    let random_port = || 20_000 + (getrandom::u32().unwrap_or_default() % 28_000) as u16;
    let mut result = bind_exactly(random_port());
    for _ in 1..ATTEMPTS {
        if result.is_ok() {
            break;
        }
        result = bind_exactly(random_port());
    }
    result
}

fn bind_exactly(port: u16) -> io::Result<(TcpListener, UdpSocket)> {
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
    let socket = bind_voice_socket(listener.local_addr()?)?;
    Ok((listener, socket))
}
