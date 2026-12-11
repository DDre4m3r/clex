use std::{
    io,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
};

use ashpd::desktop::{ResponseError, file_chooser::SelectedFiles};
use futures_util::StreamExt;
use zbus::{Connection, Proxy, zvariant::Value};

use super::{media, other};

pub(super) const ACTIONS: [(&str, &str, shared::OfferAction); 3] = [
    ("reject", "Отменить", shared::OfferAction::Reject),
    (
        "choose-folder",
        "Загрузить в...",
        shared::OfferAction::ChooseFolder,
    ),
    ("downloads", "Загрузить", shared::OfferAction::UseDownloads),
];

pub(super) enum Signal {
    Action(u32, String),
    Closed(u32, u32),
}

pub(super) struct Notification {
    pub replaces: u32,
    pub title: String,
    pub body: String,
    pub offer: bool,
    pub progress: Option<u8>,
}

type Reply<T> = Sender<io::Result<T>>;

enum Command {
    Notify(Notification, Reply<u32>),
    Folder(Reply<Option<PathBuf>>),
}

pub(super) struct Desktop {
    commands: tokio::sync::mpsc::Sender<Command>,
    pub signals: Receiver<Signal>,
}

impl Desktop {
    pub(super) fn new() -> io::Result<Self> {
        let (commands, requests) = tokio::sync::mpsc::channel(16);
        let (events, signals) = mpsc::channel();
        let (started, ready) = mpsc::channel();
        std::thread::Builder::new()
            .name("clex-linux-desktop".into())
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
                runtime.block_on(run(requests, events, started));
            })?;
        ready.recv().map_err(other)??;
        Ok(Self { commands, signals })
    }

    pub(super) fn notify(&self, message: Notification) -> io::Result<u32> {
        self.request(|reply| Command::Notify(message, reply))
    }

    pub(super) fn folder(&self) -> io::Result<Option<PathBuf>> {
        self.request(Command::Folder)
    }

    fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> io::Result<T> {
        let (reply, result) = mpsc::channel();
        self.commands.try_send(command(reply)).map_err(other)?;
        result.recv().map_err(other)?
    }
}

async fn run(
    mut requests: tokio::sync::mpsc::Receiver<Command>,
    signals: Sender<Signal>,
    ready: Sender<io::Result<()>>,
) {
    let run = async {
        let conn = Connection::session().await.map_err(other)?;
        let proxy = Proxy::new(
            &conn, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications",
        ).await.map_err(other)?;
        let mut actions = proxy.receive_signal("ActionInvoked").await.map_err(other)?;
        let mut closed = proxy.receive_signal("NotificationClosed").await.map_err(other)?;
        ready.send(Ok(())).map_err(other)?;
        loop {
            tokio::select! {
                message = actions.next() => {
                    let Some(message) = message else { break };
                    let (id, action): (u32, String) = message.body().deserialize().map_err(other)?;
                    let _ = signals.send(Signal::Action(id, action));
                }
                message = closed.next() => {
                    let Some(message) = message else { break };
                    let (id, reason): (u32, u32) = message.body().deserialize().map_err(other)?;
                    let _ = signals.send(Signal::Closed(id, reason));
                }
                command = requests.recv() => match command {
                    Some(Command::Notify(message, reply)) => { let _ = reply.send(notify(&proxy, message).await); }
                    Some(Command::Folder(reply)) => {
                        let connection = conn.clone();
                        tokio::spawn(async move { let _ = reply.send(folder(connection).await); });
                    }
                    None => break,
                }
            }
        }
        Ok(())
    }.await;
    if let Err(error) = run {
        let _ = ready.send(Err(error));
    }
}

async fn notify(proxy: &Proxy<'_>, message: Notification) -> io::Result<u32> {
    let actions: Vec<_> = if message.offer {
        ACTIONS
            .iter()
            .flat_map(|(id, label, _)| [*id, *label])
            .collect()
    } else {
        Vec::new()
    };
    let mut hints = std::collections::HashMap::<&str, Value<'_>>::new();
    if let Some(percent) = message.progress {
        hints.insert("value", Value::from(i32::from(percent)));
    }
    let expires: i32 = if message.offer || message.progress.is_some() {
        0
    } else {
        -1
    };
    proxy
        .call(
            "Notify",
            &(
                "Clex",
                message.replaces,
                "",
                message.title,
                message.body,
                actions,
                hints,
                expires,
            ),
        )
        .await
        .map_err(other)
}

async fn folder(connection: Connection) -> io::Result<Option<PathBuf>> {
    let request = SelectedFiles::open_file()
        .title("Папка загрузки Clex")
        .directory(true)
        .connection(Some(connection))
        .send()
        .await
        .map_err(other)?;
    match request.response() {
        Ok(files) => files
            .uris()
            .first()
            .map(|uri| media::file_path(uri.as_str()))
            .transpose(),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(other(error)),
    }
}
