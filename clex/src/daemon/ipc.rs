use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, ListenerOptions, Name, ToFsName, ToNsName,
    tokio::{Listener, Stream, prelude::*},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use shared::PeerId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const IPC_TIMEOUT: Duration = Duration::from_secs(3);
const FRAME_LIMIT: usize = 4096;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Command {
    Status,
    Pause,
    Resume,
    Stop,
    Reload,
    PeerStatus(PeerId),
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Reply {
    Status {
        paused: bool,
        configured: usize,
        connected: usize,
    },
    Stopped,
    Reloaded,
    PeerStatus {
        online: bool,
    },
    Error(String),
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    address: String,
    secret: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Request {
    command: Command,
    secret: [u8; 32],
}

pub(super) struct Server {
    pub(super) listener: Listener,
    endpoint: Endpoint,
    state_file: PathBuf,
    _temp: tempfile::TempDir,
    _lock: File,
}

impl Server {
    pub(super) fn bind(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("daemon.lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        let temp = tempfile::Builder::new().prefix("cx-").tempdir()?;
        let mut secret = [0; 32];
        OsRng
            .try_fill_bytes(&mut secret)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let address = if cfg!(windows) {
            format!("clex-{}", &blake3::hash(&secret).to_hex()[..32])
        } else {
            temp.path()
                .join("ipc")
                .into_os_string()
                .into_string()
                .map_err(|_| io::Error::other("temporary IPC path is not UTF-8"))?
        };
        let listener = ListenerOptions::new()
            .name(name(&address)?)
            .create_tokio()?;
        let endpoint = Endpoint { address, secret };
        let state_file = directory.join("daemon.json");
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, &endpoint)?;
        file.as_file().sync_all()?;
        file.persist(&state_file).map_err(|error| error.error)?;
        Ok(Self {
            listener,
            endpoint,
            state_file,
            _temp: temp,
            _lock: lock,
        })
    }

    pub(super) async fn read(&self, mut stream: Stream) -> io::Result<(Command, Stream)> {
        let request: Request = read(&mut stream).await?;
        if request.secret != self.endpoint.secret {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "invalid Clex IPC token",
            ));
        }
        Ok((request.command, stream))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.state_file);
    }
}

pub async fn call(directory: &Path, command: Command) -> io::Result<Reply> {
    let endpoint: Endpoint = serde_json::from_reader(File::open(directory.join("daemon.json"))?)?;
    let mut stream =
        tokio::time::timeout(IPC_TIMEOUT, Stream::connect(name(&endpoint.address)?)).await??;
    write(
        &mut stream,
        &Request {
            command,
            secret: endpoint.secret,
        },
    )
    .await?;
    read(&mut stream).await
}

pub(super) async fn reply(mut stream: Stream, response: Reply) -> io::Result<()> {
    write(&mut stream, &response).await?;
    stream.flush().await
}

async fn read<T: DeserializeOwned>(stream: &mut Stream) -> io::Result<T> {
    tokio::time::timeout(IPC_TIMEOUT, async {
        let size = stream.read_u32().await? as usize;
        if size > FRAME_LIMIT {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Clex IPC frame too large",
            ));
        }
        let mut bytes = vec![0; size];
        stream.read_exact(&mut bytes).await?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await?
}

async fn write<T: Serialize>(stream: &mut Stream, body: &T) -> io::Result<()> {
    let data = serde_json::to_vec(body)?;
    if data.len() > FRAME_LIMIT {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Clex IPC frame too large",
        ));
    }
    tokio::time::timeout(IPC_TIMEOUT, async {
        stream.write_u32(data.len() as u32).await?;
        stream.write_all(&data).await?;
        stream.flush().await
    })
    .await?
}

fn name(address: &str) -> io::Result<Name<'_>> {
    if cfg!(windows) {
        address.to_ns_name::<GenericNamespaced>()
    } else {
        address.to_fs_name::<GenericFilePath>()
    }
}
