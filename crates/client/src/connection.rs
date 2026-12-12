use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;
use zackig_proto::{
    ChannelInfo, ClientMessage, ControlError, DEFAULT_PORT, PROTOCOL_VERSION, ServerMessage,
    UserId, UserInfo, read_message, write_message,
};

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("please enter the address of the server")]
    NoAddress,
    #[error("\"{0}\" is not a known computer or address")]
    UnknownHost(String),
    #[error("the server does not answer: {0}")]
    Unreachable(io::Error),
    #[error("the server refused the connection: {0}")]
    Rejected(String),
    #[error("unexpected answer, this may not be a Zackig server")]
    NotZackig,
    #[error(transparent)]
    Control(#[from] ControlError),
    #[error("voice connection failed: {0}")]
    Voice(io::Error),
}

/// What the server told us, for the window to show.
#[derive(Debug, Clone)]
pub struct View {
    pub me: UserId,
    pub channels: Vec<ChannelInfo>,
    pub users: Vec<UserInfo>,
    /// Set once the server is gone. This connection is of no more use then.
    pub(crate) disconnected: bool,
}

pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// The control connection. Dropping it logs out.
pub struct Connection {
    stream: TcpStream,
    view: Arc<Mutex<View>>,
}

/// Result of logging in.
pub struct Login {
    pub connection: Connection,
    pub server: SocketAddr,
    pub token: u64,
}

impl Connection {
    /// Connects and logs in, which can take several seconds. `on_change` is called from
    /// another thread whenever [`Self::view`] has news.
    pub fn login(address: &str, name: &str, on_change: OnChange) -> Result<Login, ConnectError> {
        let server = resolve(address)?;
        let mut stream =
            TcpStream::connect_timeout(&server, TIMEOUT).map_err(ConnectError::Unreachable)?;
        stream.set_nodelay(true).map_err(ControlError::Io)?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .map_err(ControlError::Io)?;
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            name: name.to_owned(),
        };
        write_message(&mut stream, &hello)?;
        let (me, token, channels) = match read_message(&mut stream) {
            Ok(ServerMessage::Welcome {
                user,
                token,
                channels,
            }) => (user, token, channels),
            Ok(ServerMessage::Rejected { reason }) => return Err(ConnectError::Rejected(reason)),
            Err(ControlError::Io(error)) => return Err(ConnectError::Unreachable(error)),
            Ok(ServerMessage::Users(_)) | Err(_) => return Err(ConnectError::NotZackig),
        };
        stream.set_read_timeout(None).map_err(ControlError::Io)?;
        let view = Arc::new(Mutex::new(View {
            me,
            channels,
            users: Vec::new(),
            disconnected: false,
        }));
        let reader = stream.try_clone().map_err(ControlError::Io)?;
        thread::Builder::new()
            .name("control-receive".into())
            .spawn({
                let view = Arc::clone(&view);
                move || follow(reader, &view, &on_change)
            })
            .map_err(ControlError::Io)?;
        Ok(Login {
            connection: Self { stream, view },
            server,
            token,
        })
    }

    pub fn view(&self) -> View {
        self.view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn send(&self, message: &ClientMessage) {
        // If this fails, the receiving thread notices as well and reports it.
        let _ = write_message(&mut &self.stream, message);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Ends the receiving thread too.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

fn follow(mut stream: TcpStream, view: &Mutex<View>, on_change: &OnChange) {
    loop {
        let message = read_message(&mut stream);
        let mut view = view.lock().unwrap_or_else(PoisonError::into_inner);
        match message {
            Ok(ServerMessage::Users(users)) => view.users = users,
            Ok(ServerMessage::Welcome { .. } | ServerMessage::Rejected { .. }) => {}
            Err(_) => view.disconnected = true,
        }
        let ended = view.disconnected;
        drop(view);
        on_change();
        if ended {
            return;
        }
    }
}

/// Accepts a host name or IPv4 address, with or without a port.
fn resolve(address: &str) -> Result<SocketAddr, ConnectError> {
    let address = address.trim();
    if address.is_empty() {
        // The system would resolve this to the computer itself.
        return Err(ConnectError::NoAddress);
    }
    let candidates = match address.rsplit_once(':') {
        Some(_) => address.to_socket_addrs(),
        None => (address, DEFAULT_PORT).to_socket_addrs(),
    };
    candidates
        .ok()
        .and_then(|mut found| found.find(SocketAddr::is_ipv4))
        .ok_or_else(|| ConnectError::UnknownHost(address.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_is_optional() {
        let resolved = |text| resolve(text).unwrap().to_string();
        assert_eq!(
            resolved("192.168.1.5"),
            format!("192.168.1.5:{DEFAULT_PORT}")
        );
        assert_eq!(resolved(" 192.168.1.5:1234 "), "192.168.1.5:1234");
        assert!(resolve("").is_err());
    }
}
