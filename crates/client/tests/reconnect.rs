//! Takes the server away in different ways. A real one cannot be silenced from outside, so
//! this one only does what the client needs to see.

use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use zackig_audio::{StreamConfig, now_hns};
use zackig_client::{AudioConfig, Controls, Session, SessionOptions};
use zackig_proto::{
    ChannelId, ChannelInfo, ClientMessage, Kind, ServerMessage, UserId, UserInfo, decode,
    read_message, readdress, write_message,
};

const PATIENCE: Duration = Duration::from_secs(15);
const SIDE_ROOM: ChannelId = ChannelId(1);
const BOB: &str = "Bob";

struct FakeServer {
    address: SocketAddr,
    answers_pings: Arc<AtomicBool>,
    refuses: Arc<AtomicBool>,
    /// One entry per login, so that the test decides how long the connection stays open.
    logins: mpsc::Receiver<Login>,
}

struct Login {
    stream: TcpStream,
    bob: UserId,
}

impl FakeServer {
    fn start() -> Self {
        let (listener, voice) = bind();
        let address = listener.local_addr().unwrap();
        let answers_pings = Arc::new(AtomicBool::new(true));
        let refuses = Arc::new(AtomicBool::new(false));
        let (new_login, logins) = mpsc::channel();
        thread::spawn({
            let answers_pings = Arc::clone(&answers_pings);
            move || answer_pings(&voice, &answers_pings)
        });
        thread::spawn({
            let refuses = Arc::clone(&refuses);
            move || {
                for (n, stream) in (1..).zip(listener.incoming().flatten()) {
                    if let Some(login) = welcome(stream, n, refuses.load(Relaxed)) {
                        let _ = new_login.send(login);
                    }
                }
            }
        });
        Self {
            address,
            answers_pings,
            refuses,
            logins,
        }
    }

    fn next_login(&self) -> Login {
        self.logins.recv_timeout(PATIENCE).expect("no login")
    }
}

/// Finds a port that is free for both protocols. Letting the system choose is not enough,
/// because Windows reserves whole blocks of ports for only one of them.
fn bind() -> (TcpListener, UdpSocket) {
    let first = 20_000 + (now_hns() % 28_000) as u16;
    (first..first + 1_000)
        .find_map(|port| {
            let listener = TcpListener::bind(("127.0.0.1", port)).ok()?;
            Some((listener, UdpSocket::bind(("127.0.0.1", port)).ok()?))
        })
        .expect("no free port")
}

fn answer_pings(voice: &UdpSocket, enabled: &AtomicBool) {
    let mut buffer = [0; 2_048];
    loop {
        let Ok((len, from)) = voice.recv_from(&mut buffer) else {
            continue;
        };
        let is_ping = decode(&buffer[..len]).is_some_and(|p| p.header.kind == Kind::Ping);
        if is_ping && enabled.load(Relaxed) {
            readdress(&mut buffer[..len], Kind::Pong, UserId(0));
            let _ = voice.send_to(&buffer[..len], from);
        }
    }
}

/// Everyone, Bob included, has a different id after each login.
fn welcome(mut stream: TcpStream, n: u32, refuses: bool) -> Option<Login> {
    let ClientMessage::Hello { name, .. } = read_message(&mut stream).ok()? else {
        panic!("expected a greeting");
    };
    if refuses {
        let reason = "please update".into();
        write_message(&mut stream, &ServerMessage::Rejected { reason }).ok()?;
        return None;
    }
    let (me, bob) = (UserId(n * 10), UserId(n * 10 + 1));
    let channel = |id, name: &str| ChannelInfo {
        id,
        name: name.into(),
        echo: false,
    };
    let channels = vec![channel(ChannelId(0), "Lobby"), channel(SIDE_ROOM, "Side")];
    let user = |id, name: &str| UserInfo {
        id,
        name: name.into(),
        channel: ChannelId(0),
        muted: false,
        deafened: false,
    };
    let users = vec![user(me, &name), user(bob, BOB)];
    let token = u64::from(n);
    let welcome = ServerMessage::Welcome {
        user: me,
        token,
        channels,
    };
    write_message(&mut stream, &welcome).ok()?;
    write_message(&mut stream, &ServerMessage::Users(users)).ok()?;
    Some(Login { stream, bob })
}

impl Login {
    /// Reads until the client sent this.
    fn expect(&mut self, expected: &ClientMessage) {
        self.stream.set_read_timeout(Some(PATIENCE)).unwrap();
        while read_message::<ClientMessage>(&mut self.stream).expect("message missing") != *expected
        {
        }
    }
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < PATIENCE, "timeout: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_lost_server_is_replaced_and_everything_restored() {
    let server = FakeServer::start();
    // Leaves the devices of the computer that runs the test alone.
    let no_device = StreamConfig {
        device_id: Some("none".into()),
        ..StreamConfig::default()
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let session = Session::connect(SessionOptions {
        address: server.address.to_string(),
        name: "Alice".into(),
        audio: AudioConfig {
            capture: no_device.clone(),
            render: no_device,
        },
        controls: Arc::new(Controls::default()),
        on_change: Arc::new(|| {}),
        log: Arc::new({
            let events = Arc::clone(&events);
            move |event| events.lock().unwrap().push(event.to_owned())
        }),
    })
    .unwrap();
    let logged = |text: &str| events.lock().unwrap().iter().any(|e| e.contains(text));
    let mut first = server.next_login();
    wait_until("ping answered", || session.round_trip_us() != 0);
    wait_until("Bob seen", || {
        session.view().is_some_and(|view| view.users.len() == 2)
    });
    session.join(SIDE_ROOM);
    session.set_muted(true);
    session.set_volume(first.bob, 0.5);
    first.expect(&ClientMessage::Join(SIDE_ROOM));

    // The server forgot us without saying so: the control connection stays open.
    server.answers_pings.store(false, Relaxed);
    let mut second = server.next_login();
    server.answers_pings.store(true, Relaxed);
    assert!(logged("stopped answering"));
    second.expect(&ClientMessage::SetStatus {
        muted: true,
        deafened: false,
    });
    second.expect(&ClientMessage::Join(SIDE_ROOM));
    assert_ne!(second.bob, first.bob);
    wait_until("volume restored", || session.volume(second.bob) == 0.5);

    // The server was restarted.
    wait_until("ping answered again", || session.round_trip_us() != 0);
    drop(second);
    let mut third = server.next_login();
    assert!(logged("closed the connection"));
    third.expect(&ClientMessage::Join(SIDE_ROOM));
    wait_until("connected", || session.view().is_some());
    assert_eq!(session.refusal(), None);

    // The server was replaced by a version that does not understand us.
    server.refuses.store(true, Relaxed);
    drop(third);
    wait_until("refusal", || session.refusal().is_some());
    assert!(session.refusal().unwrap().contains("please update"));
    assert!(session.view().is_none());
}
