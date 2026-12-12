//! Talks to a real server over the loopback interface.

use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::Duration;
use zackig_proto::{
    ChannelId, ClientMessage, Flags, Kind, MAX_DATAGRAM_LEN, PROTOCOL_VERSION, ServerMessage,
    UserId, UserInfo, VoiceHeader, decode, encode_ping, encode_voice, read_message, write_message,
};
use zackig_server::Config;

const TIMEOUT: Duration = Duration::from_secs(5);
const ECHO: ChannelId = ChannelId(1);

struct Client {
    control: TcpStream,
    voice: UdpSocket,
    id: UserId,
    token: u64,
}

impl Client {
    fn connect(server: SocketAddr, name: &str) -> Self {
        let mut control = TcpStream::connect(server).unwrap();
        control.set_read_timeout(Some(TIMEOUT)).unwrap();
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            name: name.into(),
        };
        write_message(&mut control, &hello).unwrap();
        let ServerMessage::Welcome { user, token, .. } = read_message(&mut control).unwrap() else {
            panic!("not welcomed");
        };
        let voice = UdpSocket::bind("127.0.0.1:0").unwrap();
        voice.connect(server).unwrap();
        voice.set_read_timeout(Some(TIMEOUT)).unwrap();
        let client = Self {
            control,
            voice,
            id: user,
            token,
        };
        client.ping();
        client
    }

    /// Returns once the server knows this client's voice address.
    fn ping(&self) {
        self.voice.send(&encode_ping(self.token, 77)).unwrap();
        let mut buffer = [0; MAX_DATAGRAM_LEN];
        let len = self.voice.recv(&mut buffer).unwrap();
        let pong = decode(&buffer[..len]).unwrap();
        assert_eq!(pong.header.kind, Kind::Pong);
        assert_eq!(pong.ping_time(), Some(77));
    }

    fn speak(&self, sample: i16) {
        let header = VoiceHeader {
            kind: Kind::Voice,
            flags: Flags::default(),
            sender_delay_us: 0,
            timestamp: 0,
            address: self.token,
        };
        let mut buffer = [0; MAX_DATAGRAM_LEN];
        let len = encode_voice(&header, [sample; 4].into_iter(), &mut buffer);
        self.voice.send(&buffer[..len]).unwrap();
    }

    fn hear(&self) -> (UserId, i16) {
        let mut buffer = [0; MAX_DATAGRAM_LEN];
        let len = self.voice.recv(&mut buffer).unwrap();
        let packet = decode(&buffer[..len]).unwrap();
        (packet.header.speaker(), packet.samples().next().unwrap())
    }

    fn send(&mut self, message: &ClientMessage) {
        write_message(&mut self.control, message).unwrap();
    }

    fn wait_for_users(&mut self, condition: impl Fn(&[UserInfo]) -> bool) {
        loop {
            if let ServerMessage::Users(users) = read_message(&mut self.control).unwrap()
                && condition(&users)
            {
                return;
            }
        }
    }
}

fn start_server() -> SocketAddr {
    let port = zackig_server::start(&Config::on_free_port())
        .unwrap()
        .port();
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[test]
fn voice_is_forwarded_with_the_speaker_id_and_not_returned() {
    let server = start_server();
    let alice = Client::connect(server, "Alice");
    let bob = Client::connect(server, "Bob");
    alice.speak(11);
    assert_eq!(bob.hear(), (alice.id, 11));
    // The next thing Alice hears is Bob, so her own voice did not come back.
    bob.speak(22);
    assert_eq!(alice.hear(), (bob.id, 22));
}

#[test]
fn echo_channel_returns_the_voice() {
    let mut alice = Client::connect(start_server(), "Alice");
    alice.send(&ClientMessage::Join(ECHO));
    alice.wait_for_users(|users| users[0].channel == ECHO);
    alice.speak(33);
    assert_eq!(alice.hear(), (alice.id, 33));
}

#[test]
fn a_vanished_listener_does_not_disturb_the_others() {
    let server = start_server();
    let alice = Client::connect(server, "Alice");
    let bob = Client::connect(server, "Bob");
    let carol = Client::connect(server, "Carol");
    drop(bob.voice);
    for n in 0..50 {
        alice.speak(n);
        assert_eq!(carol.hear(), (alice.id, n));
    }
}

#[test]
fn everyone_learns_about_arrivals_and_departures() {
    let server = start_server();
    let mut alice = Client::connect(server, "Alice");
    let bob = Client::connect(server, "  Bob\n ");
    alice.wait_for_users(|users| users.iter().any(|user| user.name == "Bob"));
    drop(bob);
    alice.wait_for_users(|users| users.len() == 1);
}

#[test]
fn outdated_clients_get_an_explanation() {
    let mut control = TcpStream::connect(start_server()).unwrap();
    let hello = ClientMessage::Hello {
        version: 200,
        name: "Old".into(),
    };
    write_message(&mut control, &hello).unwrap();
    let reply: ServerMessage = read_message(&mut control).unwrap();
    assert!(matches!(reply, ServerMessage::Rejected { reason } if reason.contains("update")));
}
