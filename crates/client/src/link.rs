use crate::diagnostics::Problems;
use rtrb::Producer;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use zackig_audio::now_hns;
use zackig_net::{VoicePriority, bind_voice_socket, raise_thread_priority};
use zackig_proto::{
    Kind, MAX_DATAGRAM_LEN, MAX_SAMPLES, UserId, VoiceHeader, decode, encode_ping, encode_voice,
};

/// How quickly the receiving thread notices that it should end.
const RECEIVE_TIMEOUT: Duration = Duration::from_millis(200);
/// Pings in a row without an answer after which the server no longer knows us or is gone.
/// Counting them instead of the time keeps a delayed sender of pings from raising an alarm.
const DEAD_AFTER_PINGS: u32 = 20;

/// A voice packet on its way from the network to the playback thread.
pub struct Incoming {
    pub speaker: UserId,
    pub timestamp: u32,
    pub ends: bool,
    pub sender_delay_us: u32,
    pub arrived_hns: u64,
    len: usize,
    samples: [i16; MAX_SAMPLES],
}

impl Incoming {
    pub fn samples(&self) -> &[i16] {
        &self.samples[..self.len]
    }
}

/// The voice connection to the server. Dropping it stops receiving.
pub struct VoiceLink {
    // Refers to the socket in `shared` and therefore has to be dropped before it.
    _priority: VoicePriority,
    shared: Arc<Shared>,
    receiver: Option<JoinHandle<()>>,
}

struct Shared {
    socket: UdpSocket,
    token: u64,
    round_trip_us: AtomicU32,
    unanswered_pings: AtomicU32,
    problems: Problems,
    stop: AtomicBool,
}

impl VoiceLink {
    pub fn open(server: SocketAddr, token: u64, incoming: Producer<Incoming>) -> io::Result<Self> {
        let socket = bind_voice_socket((Ipv4Addr::UNSPECIFIED, 0).into())?;
        socket.connect(server)?;
        socket.set_read_timeout(Some(RECEIVE_TIMEOUT))?;
        let priority = VoicePriority::new(&socket);
        priority.add_destination(server);
        let shared = Arc::new(Shared {
            socket,
            token,
            round_trip_us: AtomicU32::new(0),
            unanswered_pings: AtomicU32::new(0),
            problems: Problems::default(),
            stop: AtomicBool::new(false),
        });
        let receiver = thread::Builder::new().name("voice-receive".into()).spawn({
            let shared = Arc::clone(&shared);
            move || {
                raise_thread_priority();
                shared.receive(incoming);
            }
        })?;
        let link = Self {
            _priority: priority,
            shared,
            receiver: Some(receiver),
        };
        link.ping();
        Ok(link)
    }

    /// Keeps the server informed about our address and measures the round trip.
    pub fn ping(&self) {
        let ping = encode_ping(self.shared.token, now_hns());
        self.shared.unanswered_pings.fetch_add(1, Relaxed);
        let _ = self.shared.socket.send(&ping);
    }

    /// Whether the server used to answer pings but stopped. If it never did, a firewall is
    /// the likely reason, and connecting again would not help.
    pub fn is_dead(&self) -> bool {
        self.round_trip_us() != 0 && self.shared.unanswered_pings.load(Relaxed) >= DEAD_AFTER_PINGS
    }

    /// Kept here because every audio thread has access to the link.
    pub(crate) fn problems(&self) -> &Problems {
        &self.shared.problems
    }

    /// Smoothed time to the server and back, or 0 before the first answer.
    pub fn round_trip_us(&self) -> u32 {
        self.shared.round_trip_us.load(Relaxed)
    }

    /// Sends one packet from the calling thread. `header.address` is filled in here.
    pub fn send(&self, mut header: VoiceHeader, samples: &[f32]) {
        header.address = self.shared.token;
        let mut datagram = [0; MAX_DATAGRAM_LEN];
        let samples = samples.iter().map(|&s| (s * 32_767.0) as i16);
        let len = encode_voice(&header, samples, &mut datagram);
        // Like any lost packet, a failed send is concealed by the listeners.
        let _ = self.shared.socket.send(&datagram[..len]);
    }
}

impl Drop for VoiceLink {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(receiver) = self.receiver.take() {
            let _ = receiver.join();
        }
    }
}

impl Shared {
    fn receive(&self, mut incoming: Producer<Incoming>) {
        let mut buffer = [0; MAX_DATAGRAM_LEN + 1];
        while !self.stop.load(Relaxed) {
            let len = match self.socket.recv(&mut buffer) {
                Ok(len) => len,
                Err(error) => {
                    let is_timeout = matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    );
                    if !is_timeout {
                        // The network may be down; avoid spinning until it returns.
                        thread::sleep(Duration::from_millis(10));
                    }
                    continue;
                }
            };
            let arrived_hns = now_hns();
            let Some(packet) = decode(&buffer[..len]) else {
                continue;
            };
            match packet.header.kind {
                Kind::Voice => {
                    let mut samples = [0; MAX_SAMPLES];
                    for (slot, sample) in samples.iter_mut().zip(packet.samples()) {
                        *slot = sample;
                    }
                    // Only full if playback is stopped, and then the packet is useless.
                    let pushed = incoming.push(Incoming {
                        speaker: packet.header.speaker(),
                        timestamp: packet.header.timestamp,
                        ends: packet.header.flags.end,
                        sender_delay_us: packet.header.sender_delay_us,
                        arrived_hns,
                        len: packet.sample_count(),
                        samples,
                    });
                    if pushed.is_err() {
                        self.problems.refused_packet();
                    }
                }
                Kind::Pong => {
                    if let Some(sent) = packet.ping_time() {
                        self.unanswered_pings.store(0, Relaxed);
                        self.record_round_trip(arrived_hns.saturating_sub(sent));
                    }
                }
                Kind::Ping => {}
            }
        }
    }

    fn record_round_trip(&self, hns: u64) {
        let measured = u32::try_from(hns / 10).unwrap_or(u32::MAX).max(1);
        let smoothed = match self.round_trip_us.load(Relaxed) {
            0 => measured,
            previous => ((u64::from(previous) * 7 + u64::from(measured)) / 8) as u32,
        };
        self.round_trip_us.store(smoothed, Relaxed);
    }
}
