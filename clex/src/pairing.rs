use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind},
    path::Path,
};

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use shared::{PeerId, PeerMode};

mod discovery;
pub use discovery::Discovery;

mod handshake;
pub use handshake::{PairingRole, generate_code, handshake, valid_hostname};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PeerRecord {
    pub name: String,
    pub mode: PeerMode,
    pub connected: bool,
}

impl PeerRecord {
    pub fn from_legacy(peer: PeerId, mode: PeerMode) -> Self {
        Self {
            name: hex::encode(&peer[..6]),
            mode,
            connected: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredPeer {
    Record(PeerRecord),
    Legacy(PeerMode),
}

pub fn save_peer(directory: &Path, peer: VerifyingKey, record: &PeerRecord) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let _lock = lock_peers(directory)?;
    let id = peer.to_bytes();
    if load_peers(directory)?
        .iter()
        .any(|(other, saved)| *other != id && saved.name == record.name)
    {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "peer name is already in use",
        ));
    }
    write_peer(directory, id, record)
}

pub fn find_peer(peers: &BTreeMap<PeerId, PeerRecord>, name: &str) -> io::Result<PeerId> {
    let mut matching = peers.iter().filter(|(_, peer)| peer.name == name);
    let (&id, _) = matching
        .next()
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("unknown peer {name:?}")))?;
    if matching.next().is_some() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("ambiguous peer name {name:?}"),
        ));
    }
    Ok(id)
}

pub fn set_connected(directory: &Path, name: &str, connected: bool) -> io::Result<()> {
    if !directory.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            format!("unknown peer {name:?}"),
        ));
    }
    let _lock = lock_peers(directory)?;
    let peers = load_peers(directory)?;
    let id = find_peer(&peers, name)?;
    update_connections(directory, peers, &[(id, connected)])
}

pub fn set_connections(directory: &Path, changes: &[(PeerId, bool)]) -> io::Result<()> {
    let _lock = lock_peers(directory)?;
    update_connections(directory, load_peers(directory)?, changes)
}

fn update_connections(
    directory: &Path,
    mut peers: BTreeMap<PeerId, PeerRecord>,
    changes: &[(PeerId, bool)],
) -> io::Result<()> {
    for (id, connected) in changes {
        let record = peers.get_mut(id).ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "saved peer is no longer available")
        })?;
        if record.connected != *connected {
            record.connected = *connected;
            write_peer(directory, *id, record)?;
        }
    }
    Ok(())
}

fn lock_peers(directory: &Path) -> io::Result<File> {
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn write_peer(directory: &Path, id: PeerId, record: &PeerRecord) -> io::Result<()> {
    let path = directory.join(format!("{}.json", hex::encode(id)));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut file, record)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|err| err.error)?;
    Ok(())
}

pub fn load_peers(directory: &Path) -> io::Result<BTreeMap<PeerId, PeerRecord>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => return Err(err),
    };
    let mut peers = BTreeMap::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|value| value.to_str())
            .ok_or_else(|| invalid("invalid peer filename"))?;
        let mut key = [0; 32];
        hex::decode_to_slice(name, &mut key).map_err(|_| invalid("invalid peer ID in config"))?;
        let record = match serde_json::from_reader(File::open(path)?)? {
            StoredPeer::Record(record) => record,
            StoredPeer::Legacy(mode) => PeerRecord::from_legacy(key, mode),
        };
        peers.insert(key, record);
    }
    Ok(peers)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
