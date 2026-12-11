use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use ashpd::desktop::{
    PersistMode,
    clipboard::{Clipboard, SelectionOwnerChanged, SetSelectionOptions},
    remote_desktop::{RemoteDesktop, SelectDevicesOptions},
};
use futures_util::StreamExt;
use shared::ClipboardContent;

use super::{media, other};

type Reply<T> = Sender<io::Result<T>>;
type Selection = Option<(u64, &'static str)>;

enum Command {
    Read(u64, &'static str, Reply<Option<ClipboardContent>>),
    Write(&'static str, Vec<u8>, Reply<()>),
}

pub(super) struct Portal {
    commands: tokio::sync::mpsc::Sender<Command>,
    selections: Receiver<Selection>,
    pending: Selection,
}

impl Portal {
    pub(super) fn new(token_file: PathBuf) -> io::Result<Self> {
        let (commands, requests) = tokio::sync::mpsc::channel(8);
        let (send, selections) = mpsc::channel();
        let (started, ready) = mpsc::sync_channel(0);
        std::thread::Builder::new()
            .name("clex-clipboard-portal".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return;
                    }
                };
                runtime.block_on(run(&token_file, requests, send, started));
            })?;
        ready.recv().map_err(other)??;
        Ok(Self {
            commands,
            selections,
            pending: None,
        })
    }

    pub(super) fn poll(&mut self) -> io::Result<bool> {
        let mut changed = false;
        loop {
            match self.selections.try_recv() {
                Ok(selection) => {
                    self.pending = selection;
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(changed && self.pending.is_some()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::Error::other("clipboard portal disconnected"));
                }
            }
        }
    }

    pub(super) fn read(&mut self) -> io::Result<Option<ClipboardContent>> {
        let Some((revision, mime)) = self.pending.take() else {
            return Ok(None);
        };
        self.request(|reply| Command::Read(revision, mime, reply))
    }

    pub(super) fn write(&self, content: &ClipboardContent) -> io::Result<()> {
        let (mime, bytes) = media::encode(content)?;
        self.request(|reply| Command::Write(mime, bytes, reply))
    }

    fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> io::Result<T> {
        let (reply, result) = mpsc::channel();
        self.commands.try_send(command(reply)).map_err(other)?;
        result.recv().map_err(other)?
    }
}

async fn run(
    token_file: &Path,
    mut requests: tokio::sync::mpsc::Receiver<Command>,
    selections: Sender<Selection>,
    started: mpsc::SyncSender<io::Result<()>>,
) {
    let (clipboard, session) = match session(token_file).await {
        Ok(session) => session,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    let result = async {
        let path = serde_json::to_value(&session).map_err(other)?;
        let path = path.as_str().ok_or_else(|| io::Error::other("invalid portal session path"))?;
        let mut owners = pin!(clipboard.receive_signal("SelectionOwnerChanged").await.map_err(other)?);
        let mut transfers = pin!(clipboard.receive_signal("SelectionTransfer").await.map_err(other)?);
        let mut closed = pin!(session.receive_closed().await.map_err(other)?);
        started.send(Ok(())).map_err(other)?;

        let mut revision = 0;
        let mut selection = None;
        let mut published: Option<(&'static str, Arc<Vec<u8>>)> = None;
        loop {
            tokio::select! {
                biased;
                _ = closed.next() => break,
                owner = owners.next() => {
                    let Some(owner) = owner else { break };
                    let (origin, owner): (zbus::zvariant::OwnedObjectPath, SelectionOwnerChanged) = owner.body().deserialize().map_err(other)?;
                    if origin.as_str() != path { continue; }
                    revision += 1;
                    selection = if owner.session_is_owner() == Some(true) {
                        None
                    } else {
                        published = None;
                        media::selected_format(owner.mime_types()).map(|mime| (revision, mime))
                    };
                    if selections.send(selection).is_err() { break; }
                }
                transfer = transfers.next() => {
                    let Some(transfer) = transfer else { break };
                    let (origin, mime, serial): (zbus::zvariant::OwnedObjectPath, String, u32) = transfer.body().deserialize().map_err(other)?;
                    if origin.as_str() != path { continue; }
                    let data = published.as_ref().filter(|(kind, _)| *kind == mime || *kind == media::TEXT && mime == "text/plain");
                    let success = if let Some((_, data)) = data {
                        if let Ok(fd) = clipboard.selection_write(&session, serial).await {
                            let data = Arc::clone(data);
                            tokio::task::spawn_blocking(move || media::write_pipe(file_from_fd(fd), &data))
                                .await.is_ok_and(|result| result.is_ok())
                        } else { false }
                    } else { false };
                    let _ = clipboard.selection_write_done(&session, serial, success).await;
                }
                command = requests.recv() => match command {
                    Some(Command::Read(revision, mime, reply)) => {
                        let outcome = if selection == Some((revision, mime)) {
                            async {
                                let fd = clipboard.selection_read(&session, mime).await.map_err(other)?;
                                tokio::task::spawn_blocking(move || media::read_pipe(file_from_fd(fd)).and_then(|bytes| media::decode(mime, bytes)))
                                    .await.map_err(other)?.map(Some)
                            }.await
                        } else { Ok(None) };
                        let _ = reply.send(outcome);
                    }
                    Some(Command::Write(mime, data, reply)) => {
                        let formats = [mime, media::LOCAL_WRITE, "text/plain"];
                        let formats = if mime == media::TEXT { &formats[..] } else { &formats[..2] };
                        let result = clipboard.set_selection(&session, SetSelectionOptions::default().set_mime_types(formats)).await.map_err(other);
                        if result.is_ok() {
                            published = Some((mime, Arc::new(data)));
                            selection = None;
                        }
                        let _ = reply.send(result);
                    }
                    None => break,
                }
            }
        }
        Ok(())
    }.await;
    if let Err(error) = result {
        let _ = started.send(Err(error));
    }
    let _ = session.close().await;
}

async fn session(
    token_file: &Path,
) -> io::Result<(Clipboard, ashpd::desktop::Session<RemoteDesktop>)> {
    let restore = match fs::read_to_string(token_file) {
        Ok(token) => Some(token),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let desktop = RemoteDesktop::new().await.map_err(other)?;
    let clipboard = Clipboard::with_connection(desktop.connection().clone())
        .await
        .map_err(other)?;
    let session = desktop
        .create_session(Default::default())
        .await
        .map_err(other)?;
    let opened = async {
        let options = SelectDevicesOptions::default()
            .set_devices(Some(Default::default()))
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(restore.as_deref());
        desktop
            .select_devices(&session, options)
            .await
            .map_err(other)?
            .response()
            .map_err(other)?;
        clipboard
            .request(&session, Default::default())
            .await
            .map_err(other)?;
        let result = desktop
            .start(&session, None, Default::default())
            .await
            .map_err(other)?
            .response()
            .map_err(other)?;
        if !result.is_clipboard_enabled() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "XDG clipboard access was not granted",
            ));
        }
        save_token(token_file, result.restore_token())
    }
    .await;
    if let Err(error) = opened {
        let _ = session.close().await;
        return Err(error);
    }
    Ok((clipboard, session))
}

fn save_token(path: &Path, token: Option<&str>) -> io::Result<()> {
    let Some(token) = token else {
        return match fs::remove_file(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    };
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid portal token path"))?;
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(token.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn file_from_fd(fd: zbus::zvariant::OwnedFd) -> File {
    File::from(std::os::fd::OwnedFd::from(fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_storage_replaces_consumed_tokens_and_removes_expired_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/restore-token");
        save_token(&path, Some("first")).unwrap();
        save_token(&path, Some("replacement")).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        save_token(&path, None).unwrap();
        save_token(&path, None).unwrap();
        assert!(!path.exists());
    }
}
