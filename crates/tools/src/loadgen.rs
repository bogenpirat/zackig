use crate::login::{Login, login, server_or_local};
use crate::options::{Result, for_each_option};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};
use zackig_audio::now_hns;
use zackig_net::{bind_voice_socket, raise_thread_priority};
use zackig_proto::{Flags, Kind, MAX_DATAGRAM_LEN, VoiceHeader, decode, encode_ping, encode_voice};

/// Samples per packet of a device with the smallest common buffer.
const PACKET_LEN: usize = 128;
const PACKETS_PER_SECOND: f64 = 375.0;

/// Simulates many people talking at once and measures how long packets are under way.
/// All of them run on this computer, so the results share one clock.
pub fn run(args: &[String]) -> Result<()> {
    let mut server = None;
    let mut speakers = 10_u32;
    let mut seconds = 10;
    for_each_option(args, |option, value| {
        match option {
            "--server" => server = Some(value()?),
            "--speakers" => speakers = value()?.parse()?,
            "--seconds" => seconds = value()?.parse()?,
            _ => return Err(format!("unknown option {option}").into()),
        }
        Ok(())
    })?;
    let server = server_or_local(server)?;
    let duration = Duration::from_secs(seconds);

    let logins: Vec<Login> = (0..speakers)
        .map(|n| login(server, &format!("load {n}")))
        .collect::<Result<_>>()?;
    let sockets: Vec<UdpSocket> = logins
        .iter()
        .map(|login| open_socket(server, login.token))
        .collect::<Result<_>>()?;
    let (sent, mut delays_us) = thread::scope(|scope| {
        let receivers: Vec<_> = sockets
            .iter()
            .map(|socket| scope.spawn(move || receive(socket)))
            .collect();
        let senders: Vec<_> = (0..)
            .zip(sockets.iter().zip(&logins))
            .map(|(n, (socket, login))| {
                // Real sound cards are not synchronised, so spread the packets out.
                let offset = f64::from(n) / f64::from(speakers);
                scope.spawn(move || send(socket, login.token, duration, offset))
            })
            .collect();
        let sent: u64 = senders.into_iter().filter_map(|t| t.join().ok()).sum();
        let delays: Vec<u32> = receivers
            .into_iter()
            .filter_map(|t| t.join().ok())
            .flatten()
            .collect();
        (sent, delays)
    });

    delays_us.sort_unstable();
    if delays_us.is_empty() {
        return Err("no packets came back".into());
    }
    let expected = sent * (u64::from(speakers) - 1);
    let percentile = |p: f64| delays_us[((delays_us.len() - 1) as f64 * p) as usize];
    println!(
        "{speakers} speakers, {sent} packets sent, {} of {expected} delivered ({:.4} % lost)",
        delays_us.len(),
        100.0 * (1.0 - delays_us.len() as f64 / expected as f64)
    );
    println!(
        "send to receive, in microseconds: median {}, 99 % {}, 99.9 % {}, max {}",
        percentile(0.5),
        percentile(0.99),
        percentile(0.999),
        percentile(1.0)
    );
    Ok(())
}

fn open_socket(server: SocketAddr, token: u64) -> Result<UdpSocket> {
    let socket = bind_voice_socket((Ipv4Addr::UNSPECIFIED, 0).into())?;
    socket.connect(server)?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    socket.send(&encode_ping(token, 0))?;
    socket.recv(&mut [0; MAX_DATAGRAM_LEN])?;
    Ok(socket)
}

fn send(socket: &UdpSocket, token: u64, duration: Duration, offset: f64) -> u64 {
    raise_thread_priority();
    let start = Instant::now();
    let mut sent = 0;
    while start.elapsed() < duration {
        let due = Duration::from_secs_f64((sent as f64 + offset) / PACKETS_PER_SECOND);
        thread::sleep(due.saturating_sub(start.elapsed()));
        let header = VoiceHeader {
            kind: Kind::Voice,
            flags: Flags::default(),
            sender_delay_us: 0,
            timestamp: sent as u32 * PACKET_LEN as u32,
            address: token,
        };
        // The first four samples carry the time of sending.
        let time = now_hns();
        let samples = (0..PACKET_LEN).map(|n| if n < 4 { (time >> (16 * n)) as i16 } else { 0 });
        let mut datagram = [0; MAX_DATAGRAM_LEN];
        let len = encode_voice(&header, samples, &mut datagram);
        if socket.send(&datagram[..len]).is_ok() {
            sent += 1;
        }
    }
    sent
}

/// Collects delays in microseconds until nothing has arrived for a while.
fn receive(socket: &UdpSocket) -> Vec<u32> {
    raise_thread_priority();
    let mut delays = Vec::new();
    let mut buffer = [0; MAX_DATAGRAM_LEN];
    while let Ok(len) = socket.recv(&mut buffer) {
        let now = now_hns();
        if let Some(packet) = decode(&buffer[..len])
            && packet.header.kind == Kind::Voice
        {
            let time = packet
                .samples()
                .take(4)
                .enumerate()
                .fold(0, |time, (n, part)| {
                    time | u64::from(part as u16) << (16 * n)
                });
            delays.push((now.saturating_sub(time) / 10) as u32);
        }
    }
    delays
}
