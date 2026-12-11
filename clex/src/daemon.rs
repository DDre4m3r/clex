use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, OpenOptions},
    io,
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use crux_core::Core;
use interprocess::local_socket::traits::tokio::Listener as _;
use rand_core::{OsRng, RngCore};
use shared::{
    Application, ClipboardContent, Effect, Event, FileOffer, OfferAction, PeerId, PeerMode,
    ServiceState, ShellOperation, TransferKey, TransferSource,
};
use tokio::{net::TcpListener, sync::mpsc};

use crate::{
    config::{self, Settings},
    crypto::load_or_create_identity,
    net::Control,
    pairing,
    platform::PlatformDriver,
};
use p2p::{Input, P2p};

#[cfg(target_os = "macos")]
mod bundle;
pub mod ipc;
mod p2p;

#[cfg(test)]
mod ipc_tests;

pub async fn start(directory: &Path) -> io::Result<ipc::Reply> {
    match ipc::call(directory, ipc::Command::Status).await {
        Ok(status) => return Ok(status),
        Err(error) if offline(&error) => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(directory)?;
    let log_path = directory.join("daemon.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let executable = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let executable = bundle::prepare(directory, &executable)?;
    let mut command = Command::new(executable);
    command
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match ipc::call(directory, ipc::Command::Status).await {
            Ok(status) => return Ok(status),
            Err(error) if offline(&error) || error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) => return Err(error),
        }
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "Clex daemon exited with {status}. See {}",
                log_path.display()
            )));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Clex daemon is still starting. See {}", log_path.display()),
            ));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

pub fn offline(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

pub async fn run(directory: &Path) -> io::Result<()> {
    let endpoint = ipc::Server::bind(directory)?;
    let identity = load_or_create_identity(&directory.join("identity"))?;
    let platform = platform(directory)?;
    let listener = TcpListener::bind("0.0.0.0:0").await?;
    let (input, mut network) = mpsc::channel(64);
    let p2p = P2p::new(identity, listener.local_addr()?.port(), input)?;

    let core = Core::<Application>::new();
    let (settings, peers) = configure(&core, directory)?;
    p2p.configure(&peers);
    let mut service = Service {
        core,
        platform,
        p2p,
        settings,
        peers,
        offers: BTreeMap::new(),
    };
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            client = endpoint.listener.accept() => {
                match endpoint.read(client?).await {
                    Ok((ipc::Command::Reload, stream)) => {
                        let reply = match configure(&service.core, directory) {
                            Ok((settings, peers)) => {
                                service.p2p.configure(&peers);
                                service.offers.retain(|transfer, _| peers.contains_key(&transfer.peer));
                                service.settings = settings;
                                service.peers = peers;
                                ipc::Reply::Reloaded
                            }
                            Err(error) => ipc::Reply::Error(error.to_string()),
                        };
                        report(ipc::reply(stream, reply).await);
                    }
                    Ok((request, stream)) => {
                        let stop = request == ipc::Command::Stop;
                        let reply = control(&service.core, request, service.p2p.online(), directory, |peer| service.p2p.peer_online(peer))?;
                        report(ipc::reply(stream, reply).await);
                        if stop { break; }
                    }
                    Err(error) => eprintln!("IPC request discarded: {error}"),
                }
            }
            socket = listener.accept() => {
                service.p2p.accept(socket?.0);
            }
            Some(message) = network.recv() => {
                service.network(message);
            }
            _ = tick.tick() => {
                report(service.poll_clipboard());
                match service.platform.poll_offer_action() {
                    Ok(Some((transfer, action))) => service.dispatch(Event::OfferAction { transfer, action }),
                    Ok(None) => {}
                    Err(error) => eprintln!("Notification action unavailable: {error}"),
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform(_directory: &Path) -> io::Result<Box<dyn PlatformDriver>> {
    let main_thread = objc2::MainThreadMarker::new()
        .ok_or_else(|| io::Error::other("Clex AppKit must run on the main thread"))?;
    Ok(Box::new(crate::platform::macos::MacosDriver::new(
        main_thread,
    )?))
}
#[cfg(target_os = "linux")]
fn platform(directory: &Path) -> io::Result<Box<dyn PlatformDriver>> {
    Ok(Box::new(crate::platform::linux::LinuxDriver::new(
        directory,
    )?))
}
#[cfg(target_os = "windows")]
fn platform(_directory: &Path) -> io::Result<Box<dyn PlatformDriver>> {
    Ok(Box::new(crate::platform::windows::WindowsDriver::new()?))
}

type Peers = Arc<BTreeMap<PeerId, PeerMode>>;

fn configure(core: &Core<Application>, directory: &Path) -> io::Result<(Settings, Peers)> {
    let settings = config::load(directory)?;
    let peers: BTreeMap<_, _> = pairing::load_peers(&directory.join("peers"))?
        .into_iter()
        .filter_map(|(id, record)| record.connected.then_some((id, record.mode)))
        .collect();
    core.process_event(Event::Configure {
        peers: peers.clone(),
        blacklist: settings.blacklist.clone(),
        threshold_bytes: settings.threshold_bytes,
    });
    Ok((settings, Arc::new(peers)))
}

fn control(
    core: &Core<Application>,
    command: ipc::Command,
    connected: usize,
    directory: &Path,
    peer_online: impl FnOnce(&PeerId) -> bool,
) -> io::Result<ipc::Reply> {
    use ipc::{Command::*, Reply};
    match command {
        Pause => {
            core.process_event(Event::Pause);
        }
        Resume => {
            core.process_event(Event::Resume);
        }
        Stop => return Ok(Reply::Stopped),
        PeerStatus(peer) => {
            return Ok(Reply::PeerStatus {
                online: peer_online(&peer),
            });
        }
        Reload => {
            configure(core, directory)?;
            return Ok(Reply::Reloaded);
        }
        Status => {}
    }
    let view = core.view();
    Ok(Reply::Status {
        paused: view.state == ServiceState::Paused,
        configured: view.trusted_peer_count,
        connected,
    })
}

struct Service {
    core: Core<Application>,
    platform: Box<dyn PlatformDriver>,
    p2p: P2p,
    settings: Settings,
    peers: Peers,
    offers: BTreeMap<TransferKey, Arc<(FileOffer, TransferSource)>>,
}

impl Service {
    fn poll_clipboard(&mut self) -> io::Result<()> {
        let Some(change) = self.platform.poll_clipboard(&self.settings.blacklist)? else {
            return Ok(());
        };
        if self.core.view().state == ServiceState::Paused || self.peers.is_empty() {
            return Ok(());
        }
        if let Some(content) = self.platform.read_clipboard(&change)? {
            let mut transfer_id = [0; 16];
            OsRng
                .try_fill_bytes(&mut transfer_id)
                .map_err(|error| io::Error::other(error.to_string()))?;
            self.dispatch(Event::LocalClipboard {
                source: change.source,
                content,
                transfer_id,
            });
        }
        Ok(())
    }

    fn network(&mut self, input: Input) {
        match input {
            Input::Event(event) => self.dispatch(event),
            Input::OfferFailed(transfer) => {
                self.offers.remove(&transfer);
            }
            Input::Control {
                peer,
                control,
                channel,
            } if channel.enabled() => match control {
                Control::Inline { content, hash } => self.dispatch(Event::RemoteClipboard {
                    peer,
                    content,
                    hash,
                }),
                Control::FileOffer(offer) => self.dispatch(Event::RemoteOffer { peer, offer }),
                Control::FileAccept(id) => {
                    if let Some(source) = self.offers.remove(&TransferKey { peer, id })
                        && matches!(
                            self.peers.get(&peer),
                            Some(PeerMode::Bidirectional | PeerMode::SendOnly)
                        )
                    {
                        channel.upload(source);
                    }
                }
                Control::FileReject(id) => {
                    self.offers.remove(&TransferKey { peer, id });
                }
                Control::Presence => {}
            },
            Input::Control { .. } => {}
        }
    }

    fn dispatch(&mut self, first: Event) {
        let mut events = VecDeque::from([first]);
        while let Some(event) = events.pop_front() {
            for Effect::Shell(request) in self.core.process_event(event) {
                if let Some(event) = self.effect(request.operation) {
                    events.push_back(event);
                }
            }
        }
    }

    fn effect(&mut self, operation: ShellOperation) -> Option<Event> {
        match operation {
            ShellOperation::SendInline {
                peers,
                content,
                hash,
            } => {
                let message = Arc::new(Control::Inline { content, hash });
                for peer in peers {
                    self.p2p.send(peer, message.clone(), None);
                }
            }
            ShellOperation::WriteClipboard(content) => report(
                self.platform
                    .write_clipboard(&ClipboardContent::Inline(content)),
            ),
            ShellOperation::SendOffer {
                peers,
                offer,
                source,
            } => {
                let message = Arc::new(Control::FileOffer(offer.clone()));
                let id = offer.id;
                let data = Arc::new((offer, source));
                for peer in peers {
                    let transfer = TransferKey { peer, id };
                    self.offers.insert(transfer, data.clone());
                    self.p2p.send(peer, message.clone(), Some(transfer));
                }
            }
            ShellOperation::ShowOfferNotification { transfer, offer } => {
                if let Err(error) = self.platform.show_offer_notification(transfer, &offer) {
                    eprintln!("Cannot show incoming transfer: {error}");
                    return Some(Event::OfferAction {
                        transfer,
                        action: OfferAction::Reject,
                    });
                }
            }
            ShellOperation::PickFolder {
                transfer,
                use_downloads,
            } => {
                let directory = match self.platform.select_download_directory(use_downloads) {
                    Ok(directory) => directory,
                    Err(error) => {
                        eprintln!("Cannot select destination: {error}");
                        None
                    }
                };
                return Some(Event::DestinationSelected {
                    transfer,
                    directory,
                });
            }
            ShellOperation::AcceptOffer {
                transfer,
                directory,
                offer,
            } => {
                report(
                    self.platform
                        .start_download_notification(transfer, &directory),
                );
                self.p2p.download(transfer, directory, offer);
            }
            ShellOperation::RejectOffer(transfer) => {
                self.p2p.send(
                    transfer.peer,
                    Arc::new(Control::FileReject(transfer.id)),
                    None,
                );
            }
            ShellOperation::UpdateProgressNotification { transfer, percent } => {
                report(
                    self.platform
                        .update_progress_notification(transfer, percent),
                );
            }
            ShellOperation::FinishNotification {
                transfer,
                succeeded,
            } => {
                report(self.platform.finish_notification(transfer, succeeded));
            }
        }
        None
    }
}

fn report(result: io::Result<()>) {
    if let Err(error) = result {
        eprintln!("Clex: {error}");
    }
}
