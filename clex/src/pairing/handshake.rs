use std::{
    io::{self, ErrorKind, Read, Write},
    net::TcpStream,
    time::Duration,
};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use pakery_core::crypto::CpaceGroup;
use pakery_crypto::{P256Group, Spake2P256};
use pakery_spake2::{PartyA, PartyB};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha512};
use shared::PeerId;
use zeroize::Zeroizing;

use crate::{crypto::Session, net::Channel};

use super::invalid;

const PROTOCOL: &[u8] = b"clex pairing v2 SPAKE2 P256";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(120);
const SHARE_BYTES: usize = 65;
const MAX_HOSTNAME_BYTES: usize = 253;

#[derive(Clone, Copy)]
pub enum PairingRole {
    Host,
    Joiner { expected: PeerId },
}

pub fn generate_code() -> io::Result<Zeroizing<String>> {
    const CODES: u32 = 1_000_000;
    const LIMIT: u32 = u32::MAX - u32::MAX % CODES;
    loop {
        let mut bytes = [0; 4];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let random = u32::from_be_bytes(bytes);
        if random < LIMIT {
            return Ok(Zeroizing::new(format!("{:06}", random % CODES)));
        }
    }
}

pub fn valid_hostname(hostname: &str) -> bool {
    !hostname.trim().is_empty()
        && hostname.len() <= MAX_HOSTNAME_BYTES
        && !hostname.chars().any(char::is_control)
}

pub fn handshake(
    mut socket: TcpStream,
    identity: &SigningKey,
    hostname: &str,
    code: &str,
    role: PairingRole,
) -> io::Result<(VerifyingKey, String)> {
    if !valid_hostname(hostname) {
        return Err(invalid("invalid local hostname"));
    }
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid("pairing code must contain six digits"));
    }
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    socket.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

    let mut hash = Sha512::new();
    hash.update(PROTOCOL);
    hash.update(code.as_bytes());
    let wide = Zeroizing::new(<[u8; 64]>::from(hash.finalize()));
    let password =
        Zeroizing::new(P256Group::scalar_from_wide_bytes(wide.as_ref()).map_err(io::Error::other)?);
    let mut rng = rand_core_10::UnwrapErr(getrandom::SysRng);
    let (keys, shares) = match role {
        PairingRole::Joiner { .. } => {
            let (share, state) =
                PartyA::<Spake2P256>::start(&password, b"joiner", b"host", PROTOCOL, &mut rng)
                    .map_err(io::Error::other)?;
            let remote = exchange::<SHARE_BYTES>(&mut socket, &share)?;
            (state.finish(&remote), [share.as_slice(), &remote].concat())
        }
        PairingRole::Host => {
            let (share, state) =
                PartyB::<Spake2P256>::start(&password, b"joiner", b"host", PROTOCOL, &mut rng)
                    .map_err(io::Error::other)?;
            let remote = exchange::<SHARE_BYTES>(&mut socket, &share)?;
            (state.finish(&remote), [remote.as_slice(), &share].concat())
        }
    };
    let keys = keys.map_err(io::Error::other)?;
    let confirmation = exchange::<32>(&mut socket, &keys.confirmation_mac)?;
    keys.verify_peer_confirmation(&confirmation)
        .map_err(|_| io::Error::new(ErrorKind::PermissionDenied, "pairing code did not match"))?;

    let initiator = matches!(role, PairingRole::Joiner { .. });
    let transcript = [PROTOCOL, &shares].concat();
    let session = Session::from_secret(keys.session_key.as_bytes(), &transcript, initiator);
    let mut channel = Channel::from_session(socket, session);
    let local = [identity.verifying_key().as_bytes(), hostname.as_bytes()].concat();
    channel.send_frame(&local)?;
    let remote = channel.receive_frame(32 + MAX_HOSTNAME_BYTES)?;
    let (raw_key, raw_hostname) = remote
        .split_first_chunk::<32>()
        .ok_or_else(|| invalid("missing pairing identity"))?;
    let peer =
        VerifyingKey::from_bytes(raw_key).map_err(|_| invalid("invalid pairing identity"))?;
    if peer.is_weak() || peer == identity.verifying_key() {
        return Err(invalid("unusable pairing identity"));
    }
    if let PairingRole::Joiner { expected } = role
        && peer.to_bytes() != expected
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "peer identity differs from advertised ID",
        ));
    }
    let hostname = std::str::from_utf8(raw_hostname)
        .ok()
        .filter(|hostname| valid_hostname(hostname))
        .ok_or_else(|| invalid("invalid peer hostname"))?;

    let (joiner, host) = if initiator {
        (&local, &remote)
    } else {
        (&remote, &local)
    };
    let mut signatures = blake3::Hasher::new();
    signatures.update(&transcript);
    for metadata in [joiner, host] {
        signatures.update(&(metadata.len() as u32).to_be_bytes());
        signatures.update(metadata);
    }
    let signature = |role: bool| {
        let mut message = signatures.clone();
        message.update(&[u8::from(role)]);
        blake3::Hasher::finalize(&message)
    };
    channel.send_frame(&identity.sign(signature(initiator).as_bytes()).to_bytes())?;
    let received = channel.receive_frame(64)?;
    let received = received
        .as_slice()
        .try_into()
        .map_err(|_| invalid("invalid pairing signature length"))?;
    peer.verify_strict(
        signature(!initiator).as_bytes(),
        &Signature::from_bytes(received),
    )
    .map_err(|_| invalid("invalid peer signature"))?;
    Ok((peer, hostname.to_owned()))
}

fn exchange<const N: usize>(socket: &mut TcpStream, outgoing: &[u8]) -> io::Result<[u8; N]> {
    if outgoing.len() != N {
        return Err(invalid("unexpected SPAKE2 message size"));
    }
    socket.write_all(outgoing)?;
    let mut incoming = [0; N];
    socket.read_exact(&mut incoming)?;
    Ok(incoming)
}
