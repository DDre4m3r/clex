use std::{
    io::{self, ErrorKind, Read, Write},
    net::TcpStream,
    time::Duration,
};

use bincode::Options;
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use shared::{ContentHash, FileOffer, InlineContent, PeerId, TransferId};

use crate::crypto::{self, HandshakeMessage, Session};

mod files;

const TAG_BYTES: usize = 16;
const NETWORK_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    Inline {
        content: InlineContent,
        hash: ContentHash,
    },
    FileOffer(FileOffer),
    FileAccept(TransferId),
    FileReject(TransferId),
    Presence,
}

pub struct Channel {
    socket: TcpStream,
    session: Session,
}

impl Channel {
    pub(crate) fn from_session(socket: TcpStream, session: Session) -> Self {
        Self { socket, session }
    }

    pub fn connect(
        mut socket: TcpStream,
        identity: &SigningKey,
        peer: VerifyingKey,
    ) -> io::Result<Self> {
        configure(&socket)?;
        let (pending, hello) = crypto::initiate(identity, peer)?;
        socket.write_all(identity.verifying_key().as_bytes())?;
        write_handshake(&mut socket, &hello)?;
        let session = pending.complete(read_handshake(&mut socket)?)?;
        Ok(Self { socket, session })
    }

    pub fn accept(
        mut socket: TcpStream,
        identity: &SigningKey,
        trusted: impl FnOnce(PeerId) -> bool,
    ) -> io::Result<(PeerId, Self)> {
        configure(&socket)?;
        let mut id = [0; 32];
        socket.read_exact(&mut id)?;
        if !trusted(id) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "peer is not paired",
            ));
        }
        let peer = VerifyingKey::from_bytes(&id).map_err(|_| invalid("invalid peer key"))?;
        let (session, reply) = crypto::respond(identity, peer, read_handshake(&mut socket)?)?;
        write_handshake(&mut socket, &reply)?;
        Ok((id, Self { socket, session }))
    }

    pub fn send_control(&mut self, message: &Control) -> io::Result<()> {
        let bytes = bincode::DefaultOptions::new()
            .serialize(message)
            .map_err(io::Error::other)?;
        self.send_frame(&bytes)
    }

    pub fn receive_control(&mut self, max_bytes: usize) -> io::Result<Control> {
        let bytes = self.receive_frame(max_bytes)?;
        bincode::DefaultOptions::new()
            .with_limit(bytes.len() as u64)
            .deserialize(&bytes)
            .map_err(io::Error::other)
    }

    pub(crate) fn send_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
        let size = u32::try_from(bytes.len()).map_err(|_| invalid("transfer frame too large"))?;
        let header = size.to_be_bytes();
        let ciphertext = self.session.seal(bytes, &header)?;
        self.socket.write_all(&header)?;
        self.socket.write_all(&ciphertext)?;
        Ok(())
    }

    pub(crate) fn receive_frame(&mut self, maximum: usize) -> io::Result<Vec<u8>> {
        let mut header = [0; 4];
        self.socket.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header) as usize;
        if size > maximum {
            return Err(invalid("transfer frame exceeds receive limit"));
        }
        let size = size
            .checked_add(TAG_BYTES)
            .ok_or_else(|| invalid("invalid transfer frame size"))?;
        let mut ciphertext = vec![0; size];
        self.socket.read_exact(&mut ciphertext)?;
        self.session.open(&ciphertext, &header)
    }
}

fn configure(socket: &TcpStream) -> io::Result<()> {
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(NETWORK_TIMEOUT))?;
    socket.set_write_timeout(Some(NETWORK_TIMEOUT))
}

fn read_handshake(socket: &mut TcpStream) -> io::Result<HandshakeMessage> {
    let mut message = HandshakeMessage {
        ephemeral: [0; 32],
        signature: [0; 64],
    };
    socket.read_exact(&mut message.ephemeral)?;
    socket.read_exact(&mut message.signature)?;
    Ok(message)
}

fn write_handshake(socket: &mut TcpStream, message: &HandshakeMessage) -> io::Result<()> {
    socket.write_all(&message.ephemeral)?;
    socket.write_all(&message.signature)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
