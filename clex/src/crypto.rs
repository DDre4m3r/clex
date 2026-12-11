use std::{
    fs::File,
    io::{self, ErrorKind, Read, Write},
    path::Path,
};

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::SimpleHkdf;
use rand_core::{OsRng, RngCore};
use x25519_dalek::{EphemeralSecret, PublicKey};
use zeroize::Zeroizing;

const PROTOCOL: &[u8] = b"clex transfer v1";

pub fn generate_identity() -> io::Result<SigningKey> {
    let mut seed = Zeroizing::new([0; 32]);
    OsRng
        .try_fill_bytes(&mut *seed)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Place the key in the user's private configuration directory.
pub fn load_or_create_identity(path: &Path) -> io::Result<SigningKey> {
    match load_identity(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        result => return result,
    }

    let identity = generate_identity()?;
    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    let seed = Zeroizing::new(identity.to_bytes());
    file.write_all(&*seed)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(identity),
        Err(err) if err.error.kind() == ErrorKind::AlreadyExists => load_identity(path),
        Err(err) => Err(err.error),
    }
}

fn load_identity(path: &Path) -> io::Result<SigningKey> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != 32 {
        return Err(invalid("invalid device identity file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "device identity is accessible to other users",
            ));
        }
    }
    let mut seed = Zeroizing::new([0; 32]);
    file.read_exact(&mut *seed)?;
    Ok(SigningKey::from_bytes(&seed))
}

#[derive(Clone, Copy)]
pub struct HandshakeMessage {
    pub ephemeral: [u8; 32],
    pub signature: [u8; 64],
}

pub struct PendingHandshake {
    ephemeral: EphemeralSecret,
    sender: VerifyingKey,
    receiver: VerifyingKey,
    hello: [u8; 32],
}

pub fn initiate(
    identity: &SigningKey,
    peer: VerifyingKey,
) -> io::Result<(PendingHandshake, HandshakeMessage)> {
    let sender = identity.verifying_key();
    let ephemeral = EphemeralSecret::random_from_rng(OsRng);
    let hello = PublicKey::from(&ephemeral).to_bytes();
    let signature = identity
        .sign(&hello_transcript(sender, peer, hello))
        .to_bytes();
    Ok((
        PendingHandshake {
            ephemeral,
            sender,
            receiver: peer,
            hello,
        },
        HandshakeMessage {
            ephemeral: hello,
            signature,
        },
    ))
}

pub fn respond(
    identity: &SigningKey,
    peer: VerifyingKey,
    message: HandshakeMessage,
) -> io::Result<(Session, HandshakeMessage)> {
    let receiver = identity.verifying_key();
    verify(
        peer,
        &hello_transcript(peer, receiver, message.ephemeral),
        &message,
    )?;
    let ephemeral = EphemeralSecret::random_from_rng(OsRng);
    let public = PublicKey::from(&ephemeral).to_bytes();
    let transcript = reply_transcript(peer, receiver, message.ephemeral, public);
    let session = establish(ephemeral, message.ephemeral, &transcript, false)?;
    let signature = identity.sign(&transcript).to_bytes();
    Ok((
        session,
        HandshakeMessage {
            ephemeral: public,
            signature,
        },
    ))
}

impl PendingHandshake {
    pub fn complete(self, reply: HandshakeMessage) -> io::Result<Session> {
        let transcript = reply_transcript(self.sender, self.receiver, self.hello, reply.ephemeral);
        verify(self.receiver, &transcript, &reply)?;
        establish(self.ephemeral, reply.ephemeral, &transcript, true)
    }
}

fn hello_transcript(sender: VerifyingKey, receiver: VerifyingKey, hello: [u8; 32]) -> Vec<u8> {
    [
        PROTOCOL,
        b"hello",
        sender.as_bytes(),
        receiver.as_bytes(),
        &hello,
    ]
    .concat()
}

fn reply_transcript(
    sender: VerifyingKey,
    receiver: VerifyingKey,
    hello: [u8; 32],
    reply: [u8; 32],
) -> Vec<u8> {
    [
        PROTOCOL,
        b"reply",
        sender.as_bytes(),
        receiver.as_bytes(),
        &hello,
        &reply,
    ]
    .concat()
}

fn verify(peer: VerifyingKey, transcript: &[u8], message: &HandshakeMessage) -> io::Result<()> {
    peer.verify_strict(transcript, &Signature::from_bytes(&message.signature))
        .map_err(|_| invalid("invalid transfer handshake signature"))
}

fn establish(
    local: EphemeralSecret,
    remote: [u8; 32],
    transcript: &[u8],
    initiator: bool,
) -> io::Result<Session> {
    let secret = local.diffie_hellman(&PublicKey::from(remote));
    if !secret.was_contributory() {
        return Err(invalid("invalid X25519 public key"));
    }
    Ok(Session::from_secret(
        secret.as_bytes(),
        transcript,
        initiator,
    ))
}

pub struct Session {
    tx: ChaCha20Poly1305,
    rx: ChaCha20Poly1305,
    sent: u64,
    received: u64,
}

impl Session {
    pub(crate) fn from_secret(secret: &[u8], transcript: &[u8], initiator: bool) -> Self {
        let salt = blake3::hash(transcript);
        let hkdf = SimpleHkdf::<blake3::Hasher>::new(Some(salt.as_bytes()), secret);
        let mut keys = Zeroizing::new([0; 64]);
        hkdf.expand(b"clex transfer v1 directional keys", &mut *keys)
            .expect("64 bytes is within the HKDF output limit");
        let sender = ChaCha20Poly1305::new(keys[..32].into());
        let receiver = ChaCha20Poly1305::new(keys[32..].into());
        let (tx, rx) = if initiator {
            (sender, receiver)
        } else {
            (receiver, sender)
        };
        Self {
            tx,
            rx,
            sent: 0,
            received: 0,
        }
    }

    pub fn seal(&mut self, message: &[u8], aad: &[u8]) -> io::Result<Vec<u8>> {
        let nonce = nonce(self.sent)?;
        let ciphertext = self
            .tx
            .encrypt(&nonce.into(), Payload { msg: message, aad })
            .map_err(|_| invalid("cannot encrypt transfer frame"))?;
        self.sent += 1;
        Ok(ciphertext)
    }

    pub fn open(&mut self, ciphertext: &[u8], aad: &[u8]) -> io::Result<Vec<u8>> {
        let nonce = nonce(self.received)?;
        let message = self
            .rx
            .decrypt(
                &nonce.into(),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| invalid("invalid encrypted transfer frame"))?;
        self.received += 1;
        Ok(message)
    }
}

fn nonce(sequence: u64) -> io::Result<[u8; 12]> {
    if sequence == u64::MAX {
        return Err(invalid("transfer nonce space exhausted"));
    }
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&sequence.to_be_bytes());
    Ok(nonce)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
