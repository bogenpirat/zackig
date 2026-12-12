use crate::rooms::Rooms;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;
use zackig_net::{VoicePriority, raise_thread_priority};
use zackig_proto::{Kind, MAX_DATAGRAM_LEN, decode, readdress};

pub fn spawn(socket: UdpSocket, rooms: Arc<Mutex<Rooms>>) -> io::Result<()> {
    let priority = VoicePriority::new(&socket);
    let (new_address, new_addresses) = mpsc::channel();
    thread::Builder::new()
        .name("voice-priority".into())
        .spawn(move || {
            for address in new_addresses {
                priority.add_destination(address);
            }
        })?;
    thread::Builder::new().name("voice".into()).spawn(move || {
        raise_thread_priority();
        Forwarder {
            socket,
            rooms,
            new_address,
            listeners: Vec::new(),
        }
        .run();
    })?;
    Ok(())
}

struct Forwarder {
    socket: UdpSocket,
    rooms: Arc<Mutex<Rooms>>,
    new_address: mpsc::Sender<SocketAddr>,
    listeners: Vec<SocketAddr>,
}

impl Forwarder {
    fn run(&mut self) {
        // One byte more than allowed, so that oversized datagrams do not pass as valid.
        let mut buffer = [0; MAX_DATAGRAM_LEN + 1];
        loop {
            match self.socket.recv_from(&mut buffer) {
                Ok((len, from)) => self.handle(&mut buffer[..len], from),
                // Errors here concern a single datagram. The pause only matters if the
                // network is gone entirely, to keep this loop from spinning.
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    fn handle(&mut self, datagram: &mut [u8], from: SocketAddr) {
        let Some(header) = decode(datagram).map(|packet| packet.header) else {
            return;
        };
        let sender = {
            let mut rooms = self.rooms.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(sender) = rooms.identify(header.address, from) else {
                return;
            };
            if header.kind == Kind::Voice {
                rooms.listeners(sender.user, &mut self.listeners);
            }
            sender
        };
        if sender.is_new_address {
            let _ = self.new_address.send(from);
        }
        // A failed send affects one listener and one packet, which their client conceals.
        match header.kind {
            Kind::Voice => {
                readdress(datagram, Kind::Voice, sender.user);
                for listener in &self.listeners {
                    let _ = self.socket.send_to(datagram, listener);
                }
            }
            Kind::Ping => {
                readdress(datagram, Kind::Pong, sender.user);
                let _ = self.socket.send_to(datagram, from);
            }
            Kind::Pong => {}
        }
    }
}
