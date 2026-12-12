use crate::rooms::Rooms;
use socket2::{SockRef, TcpKeepalive};
use std::collections::HashMap;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;
use zackig_proto::{
    ClientMessage, ControlError, PROTOCOL_VERSION, ServerMessage, UserId, read_message,
    write_message,
};

const PATIENCE: Duration = Duration::from_secs(5);
const MAX_NAME_LEN: usize = 32;

/// Accepts clients and keeps all of them informed about each other.
struct Lobby {
    rooms: Arc<Mutex<Rooms>>,
    /// Messages waiting to be written, per user.
    outboxes: Mutex<HashMap<UserId, mpsc::Sender<ServerMessage>>>,
}

pub fn spawn(listener: TcpListener, rooms: Arc<Mutex<Rooms>>) -> io::Result<()> {
    let lobby = Arc::new(Lobby {
        rooms,
        outboxes: Mutex::new(HashMap::new()),
    });
    thread::Builder::new()
        .name("accept".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let lobby = Arc::clone(&lobby);
                // If no thread can be started, dropping the stream turns the client away.
                let _ = thread::Builder::new()
                    .name("client".into())
                    .spawn(move || lobby.serve(stream));
            }
        })?;
    Ok(())
}

impl Lobby {
    fn serve(&self, mut stream: TcpStream) {
        let name = match greet(&mut stream) {
            Ok(Ok(name)) => name,
            Ok(Err(reason)) => {
                let _ = write_message(&mut stream, &ServerMessage::Rejected { reason });
                return;
            }
            Err(_) => return,
        };
        let user = match self.enter(&stream, name.clone()) {
            Ok(user) => user,
            Err(error) => {
                eprintln!("{name} could not be added: {error}");
                return;
            }
        };
        println!("{name} connected");
        // Ends when the client disconnects or sends something unreadable.
        while let Ok(message) = read_message(&mut stream) {
            self.handle(user, message);
        }
        self.leave(user);
        let _ = stream.shutdown(Shutdown::Both);
        println!("{name} disconnected");
    }

    /// Registers the user and starts the thread that writes to them.
    fn enter(&self, stream: &TcpStream, name: String) -> Result<UserId, EnterError> {
        let token = getrandom::u64().map_err(EnterError::Random)?;
        let writer = stream.try_clone()?;
        let (outbox, messages) = mpsc::channel();
        thread::Builder::new()
            .name("client-writer".into())
            .spawn(move || write_all(writer, &messages))?;
        let user = {
            let mut rooms = self.rooms();
            let user = rooms.add_user(name, token);
            let _ = outbox.send(ServerMessage::Welcome {
                user,
                token,
                channels: rooms.channels().to_vec(),
            });
            user
        };
        self.outboxes().insert(user, outbox);
        self.announce();
        Ok(user)
    }

    fn handle(&self, user: UserId, message: ClientMessage) {
        match message {
            ClientMessage::Hello { .. } => return,
            ClientMessage::Join(channel) => self.rooms().join(user, channel),
            ClientMessage::SetStatus { muted, deafened } => {
                self.rooms().set_status(user, muted, deafened);
            }
        }
        self.announce();
    }

    fn leave(&self, user: UserId) {
        self.rooms().remove_user(user);
        self.outboxes().remove(&user);
        self.announce();
    }

    fn announce(&self) {
        // Holding the outboxes while reading the users keeps announcements in order.
        let outboxes = self.outboxes();
        let users = self.rooms().users();
        for outbox in outboxes.values() {
            let _ = outbox.send(ServerMessage::Users(users.clone()));
        }
    }

    fn rooms(&self) -> MutexGuard<'_, Rooms> {
        self.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn outboxes(&self) -> MutexGuard<'_, HashMap<UserId, mpsc::Sender<ServerMessage>>> {
        self.outboxes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, thiserror::Error)]
enum EnterError {
    #[error("no random numbers available: {0}")]
    Random(getrandom::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads the first message. Returns the user's name or the reason to refuse them.
fn greet(stream: &mut TcpStream) -> Result<Result<String, String>, ControlError> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    // Notices clients whose computer crashed or lost its connection.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(2));
    SockRef::from(&*stream).set_tcp_keepalive(&keepalive)?;
    let hello = read_message(stream)?;
    stream.set_read_timeout(None)?;
    let ClientMessage::Hello { version, name } = hello else {
        return Ok(Err("expected a greeting first".into()));
    };
    if version != PROTOCOL_VERSION {
        return Ok(Err(format!(
            "server uses protocol {PROTOCOL_VERSION}, client uses {version}; please update"
        )));
    }
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_LEN)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        return Ok(Err("please enter a name".into()));
    }
    Ok(Ok(name.to_owned()))
}

fn write_all(mut stream: TcpStream, messages: &mpsc::Receiver<ServerMessage>) {
    // A client that stops reading must not occupy this thread forever.
    let _ = stream.set_write_timeout(Some(PATIENCE));
    for message in messages {
        if write_message(&mut stream, &message).is_err() {
            // Also wakes the reading thread, which then removes the user.
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }
}
