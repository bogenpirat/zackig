use crate::options::Result;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use zackig_proto::{
    ChannelInfo, ClientMessage, PROTOCOL_VERSION, ServerMessage, read_message, write_message,
};
use zackig_server::Config;

/// A minimal control connection. Dropping it logs out.
pub struct Login {
    pub stream: TcpStream,
    pub token: u64,
    pub channels: Vec<ChannelInfo>,
}

pub fn login(server: SocketAddr, name: &str) -> Result<Login> {
    let mut stream = TcpStream::connect(server)?;
    let hello = ClientMessage::Hello {
        version: PROTOCOL_VERSION,
        name: name.into(),
    };
    write_message(&mut stream, &hello)?;
    match read_message(&mut stream)? {
        ServerMessage::Welcome {
            token, channels, ..
        } => Ok(Login {
            stream,
            token,
            channels,
        }),
        ServerMessage::Rejected { reason } => Err(reason.into()),
        ServerMessage::Users(_) => Err("unexpected answer from the server".into()),
    }
}

/// The given server, or a new one inside this process.
pub fn server_or_local(address: Option<&str>) -> Result<SocketAddr> {
    match address {
        Some(address) => Ok(address.parse()?),
        None => {
            let port = zackig_server::start(&Config::on_free_port())?.port();
            Ok((Ipv4Addr::LOCALHOST, port).into())
        }
    }
}
