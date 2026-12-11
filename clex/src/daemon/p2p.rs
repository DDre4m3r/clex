use std::{
    collections::BTreeMap,
    io,
    net::{Shutdown, SocketAddr, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use ed25519_dalek::{SigningKey, VerifyingKey};
use mdns_sd::ServiceEvent;
use shared::{Event, FileOffer, PeerId, PeerMode, TransferKey, TransferSource};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    task::JoinHandle,
};

use crate::{
    config::MAX_INLINE_BYTES,
    net::{Channel, Control},
    pairing::Discovery,
};

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(8);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const PRESENCE_INTERVAL: Duration = Duration::from_secs(3);
const MAX_CONTROL_BYTES: usize = MAX_INLINE_BYTES + (1 << 20);

pub(super) enum Input {
    Control {
        peer: PeerId,
        control: Control,
        channel: Connected,
    },
    Event(Event),
    OfferFailed(TransferKey),
}

type AddressBook = BTreeMap<PeerId, Vec<SocketAddr>>;
type SharedOffer = Arc<(FileOffer, TransferSource)>;
type ActivePeers = Arc<Mutex<BTreeMap<PeerId, Arc<PeerLinks>>>>;

#[derive(Default)]
struct Sockets {
    all: Vec<Weak<TcpStream>>,
    presence: Weak<TcpStream>,
}

struct PeerLinks(Mutex<Option<Sockets>>);

impl PeerLinks {
    fn new() -> Self {
        Self(Mutex::new(Some(Sockets::default())))
    }

    fn track(&self, socket: &TcpStream) -> io::Result<Arc<TcpStream>> {
        let socket = Arc::new(socket.try_clone()?);
        let mut state = self.0.lock().unwrap();
        let sockets = state.as_mut().ok_or_else(disconnected)?;
        sockets.all.retain(|socket| socket.strong_count() > 0);
        sockets.all.push(Arc::downgrade(&socket));
        Ok(socket)
    }

    fn close(&self) {
        if let Some(sockets) = self.0.lock().unwrap().take() {
            for socket in sockets
                .all
                .into_iter()
                .filter_map(|socket| socket.upgrade())
            {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }

    fn enabled(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    fn online(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|sockets| sockets.presence.strong_count() > 0)
    }
}

pub(super) struct Connected {
    channel: Channel,
    links: Arc<PeerLinks>,
    socket: Arc<TcpStream>,
}

impl Connected {
    pub(super) fn enabled(&self) -> bool {
        self.links.enabled()
    }

    fn mark_present(&self) -> io::Result<()> {
        let mut state = self.links.0.lock().unwrap();
        let sockets = state.as_mut().ok_or_else(disconnected)?;
        if sockets.presence.strong_count() > 0 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "presence session already active",
            ));
        }
        sockets.presence = Arc::downgrade(&self.socket);
        Ok(())
    }

    fn receive_presence(&mut self) -> io::Result<()> {
        if self.channel.receive_control(8)? == Control::Presence {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected presence heartbeat",
            ))
        }
    }

    fn send(&mut self, control: &Control) -> io::Result<()> {
        self.channel.send_control(control)
    }

    pub(super) fn upload(mut self, data: SharedOffer) {
        tokio::task::spawn_blocking(move || {
            let (offer, source) = &*data;
            if let Err(error) = self.channel.send_files(offer, source) {
                eprintln!("Upload failed: {error}");
            }
        });
    }
}

pub(super) struct P2p {
    identity: Arc<SigningKey>,
    _discovery: Discovery,
    watch: JoinHandle<()>,
    addresses: watch::Receiver<AddressBook>,
    active: ActivePeers,
    accepted: Arc<Semaphore>,
    input: mpsc::Sender<Input>,
}

impl P2p {
    pub(super) fn new(
        identity: SigningKey,
        port: u16,
        input: mpsc::Sender<Input>,
    ) -> io::Result<Self> {
        let own = identity.verifying_key().to_bytes();
        let discovery = Discovery::start()?;
        discovery.announce_transfers(own, port)?;
        let events = discovery.browse()?;
        let (new_addresses, addresses) = watch::channel(BTreeMap::new());
        let watch = tokio::spawn(watch_network(own, events, new_addresses));
        Ok(Self {
            _discovery: discovery,
            watch,
            addresses,
            identity: Arc::new(identity),
            active: Arc::default(),
            accepted: Arc::new(Semaphore::new(32)),
            input,
        })
    }

    pub(super) fn configure(&self, trusted: &BTreeMap<PeerId, PeerMode>) {
        let mut active = self.active.lock().unwrap();
        active.retain(|peer, links| {
            if trusted.contains_key(peer) {
                true
            } else {
                links.close();
                false
            }
        });
        let own = self.identity.verifying_key().to_bytes();
        for &peer in trusted.keys() {
            active.entry(peer).or_insert_with(|| {
                let links = Arc::new(PeerLinks::new());
                // Both peers agree which side initiates the single presence session.
                if own < peer {
                    tokio::spawn(maintain_presence(
                        peer,
                        links.clone(),
                        self.identity.clone(),
                        self.addresses.clone(),
                    ));
                }
                links
            });
        }
    }

    pub(super) fn online(&self) -> usize {
        self.active
            .lock()
            .unwrap()
            .values()
            .filter(|links| links.online())
            .count()
    }

    pub(super) fn peer_online(&self, peer: &PeerId) -> bool {
        self.active
            .lock()
            .unwrap()
            .get(peer)
            .is_some_and(|links| links.online())
    }

    pub(super) fn accept(&self, socket: tokio::net::TcpStream) {
        let Ok(permit) = self.accepted.clone().try_acquire_owned() else {
            return;
        };
        let input = self.input.clone();
        let identity = self.identity.clone();
        let active = self.active.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = accept(socket, &identity, &active, &input, permit) {
                eprintln!("Incoming transfer discarded: {error}");
            }
        });
    }

    pub(super) fn send(&self, peer: PeerId, control: Arc<Control>, offer: Option<TransferKey>) {
        self.with_peer(peer, move |result, input| {
            let result = result.and_then(|mut connection| connection.send(&control));
            if let Err(error) = result {
                eprintln!("Outgoing transfer to {} failed: {error}", hex::encode(peer));
                if let Some(offer) = offer {
                    let _ = input.blocking_send(Input::OfferFailed(offer));
                }
            }
        });
    }

    pub(super) fn download(&self, transfer: TransferKey, directory: PathBuf, offer: FileOffer) {
        self.with_peer(transfer.peer, move |result, input| {
            let result = result.and_then(|mut connection| {
                connection.send(&Control::FileAccept(transfer.id))?;
                let mut last_update = Duration::ZERO;
                connection
                    .channel
                    .receive_files(&offer, &directory, |received, elapsed| {
                        if elapsed.saturating_sub(last_update) >= Duration::from_millis(250) {
                            last_update = elapsed;
                            let _ = input.blocking_send(Input::Event(Event::DownloadProgress {
                                transfer,
                                received,
                                elapsed,
                            }));
                        }
                    })
            });
            if let Err(error) = &result {
                eprintln!("Download failed: {error}");
            }
            let _ = input.blocking_send(Input::Event(Event::DownloadFinished {
                transfer,
                succeeded: result.is_ok(),
            }));
        });
    }

    fn with_peer(
        &self,
        peer: PeerId,
        work: impl FnOnce(io::Result<Connected>, mpsc::Sender<Input>) + Send + 'static,
    ) {
        let mut addresses = self.addresses.clone();
        let identity = self.identity.clone();
        let input = self.input.clone();
        let links = self.active.lock().unwrap().get(&peer).cloned();
        tokio::spawn(async move {
            let resolved = match links {
                Some(links) => resolve(&mut addresses, peer)
                    .await
                    .map(|hosts| (hosts, links)),
                None => Err(disconnected()),
            };
            tokio::task::spawn_blocking(move || {
                work(
                    resolved.and_then(|(hosts, links)| connect(hosts, &identity, peer, &links)),
                    input,
                );
            });
        });
    }
}

impl Drop for P2p {
    fn drop(&mut self) {
        self.watch.abort();
        for links in self.active.lock().unwrap().values() {
            links.close();
        }
    }
}

async fn resolve(
    addresses: &mut watch::Receiver<AddressBook>,
    peer: PeerId,
) -> io::Result<Vec<SocketAddr>> {
    tokio::time::timeout(RESOLVE_TIMEOUT, async {
        loop {
            if let Some(found) = addresses.borrow_and_update().get(&peer).cloned() {
                return Ok(found);
            }
            addresses.changed().await.map_err(io::Error::other)?;
        }
    })
    .await?
}

async fn maintain_presence(
    peer: PeerId,
    links: Arc<PeerLinks>,
    identity: Arc<SigningKey>,
    mut addresses: watch::Receiver<AddressBook>,
) {
    while links.enabled() {
        if let Ok(hosts) = resolve(&mut addresses, peer).await
            && links.enabled()
        {
            let identity = identity.clone();
            let links = links.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let mut connection = connect(hosts, &identity, peer, &links)?;
                heartbeat(&mut connection)?;
                connection.mark_present()?;
                while links.enabled() {
                    std::thread::sleep(PRESENCE_INTERVAL);
                    heartbeat(&mut connection)?;
                }
                Ok::<_, io::Error>(())
            })
            .await;
        }
        tokio::time::sleep(PRESENCE_INTERVAL).await;
    }
}

fn heartbeat(connection: &mut Connected) -> io::Result<()> {
    connection.send(&Control::Presence)?;
    connection.receive_presence()
}

fn disconnected() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "Clex peer is disconnected")
}

async fn watch_network(
    own: PeerId,
    events: mdns_sd::Receiver<ServiceEvent>,
    addresses: watch::Sender<AddressBook>,
) {
    let mut names = BTreeMap::new();
    while let Ok(event) = events.recv_async().await {
        match event {
            ServiceEvent::ServiceResolved(peer)
                if peer.get_property_val_str("purpose") == Some("transfer") =>
            {
                let Some(encoded) = peer.get_property_val_str("id") else {
                    continue;
                };
                let mut id = [0; 32];
                if hex::decode_to_slice(encoded, &mut id).is_err() || id == own {
                    continue;
                }
                let hosts = peer
                    .get_addresses_v4()
                    .into_iter()
                    .map(|host| SocketAddr::new(host.into(), peer.get_port()))
                    .collect::<Vec<_>>();
                if hosts.is_empty() {
                    continue;
                }
                names.insert(peer.get_fullname().to_owned(), id);
                addresses.send_modify(|current| {
                    current.insert(id, hosts);
                });
            }
            ServiceEvent::ServiceRemoved(_, name) => {
                if let Some(id) = names.remove(&name) {
                    addresses.send_modify(|current| {
                        current.remove(&id);
                    });
                }
            }
            _ => {}
        }
    }
}

fn accept(
    socket: tokio::net::TcpStream,
    identity: &SigningKey,
    active: &ActivePeers,
    input: &mpsc::Sender<Input>,
    permit: OwnedSemaphorePermit,
) -> io::Result<()> {
    let socket = socket.into_std()?;
    socket.set_nonblocking(false)?;
    let handle = socket.try_clone()?;
    let mut tracked = None;
    let (peer, channel) = Channel::accept(socket, identity, |id| {
        let links = active.lock().unwrap().get(&id).cloned();
        if let Some(links) = links
            && let Ok(socket) = links.track(&handle)
        {
            tracked = Some((links, socket));
        }
        tracked.is_some()
    })?;
    drop(handle);
    let (links, socket) = tracked.ok_or_else(disconnected)?;
    let mut channel = Connected {
        channel,
        links,
        socket,
    };
    let control = channel.channel.receive_control(MAX_CONTROL_BYTES)?;
    drop(permit);
    if control == Control::Presence {
        if peer >= identity.verifying_key().to_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid presence initiator",
            ));
        }
        channel.mark_present()?;
        while channel.send(&Control::Presence).is_ok() && channel.receive_presence().is_ok() {}
        return Ok(());
    }
    input
        .blocking_send(Input::Control {
            peer,
            control,
            channel,
        })
        .map_err(io::Error::other)
}

fn connect(
    addresses: Vec<SocketAddr>,
    identity: &SigningKey,
    peer: PeerId,
    links: &Arc<PeerLinks>,
) -> io::Result<Connected> {
    let verifying_key = VerifyingKey::from_bytes(&peer).map_err(io::Error::other)?;
    let deadline = Instant::now() + RESOLVE_TIMEOUT;
    for address in addresses {
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(CONNECT_TIMEOUT);
        if timeout.is_zero() {
            break;
        }
        if let Ok(socket) = TcpStream::connect_timeout(&address, timeout) {
            let handle = links.track(&socket)?;
            let channel = Channel::connect(socket, identity, verifying_key)?;
            return Ok(Connected {
                channel,
                links: links.clone(),
                socket: handle,
            });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotConnected,
        "Clex peer is unreachable",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::generate_identity;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn enabled_peers_establish_presence_and_disconnect_closes_both_ends() {
        let mut left_id = generate_identity().unwrap();
        let mut right_id = generate_identity().unwrap();
        if left_id.verifying_key().to_bytes() > right_id.verifying_key().to_bytes() {
            std::mem::swap(&mut left_id, &mut right_id);
        }
        let left_peer = left_id.verifying_key().to_bytes();
        let right_peer = right_id.verifying_key().to_bytes();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let return_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (input, _messages) = mpsc::channel(4);
        let right = P2p::new(
            right_id,
            listener.local_addr().unwrap().port(),
            input.clone(),
        )
        .unwrap();
        let mut left =
            P2p::new(left_id, return_listener.local_addr().unwrap().port(), input).unwrap();
        let (_addresses, resolved) = watch::channel(BTreeMap::from([(
            right_peer,
            vec![listener.local_addr().unwrap()],
        )]));
        left.addresses = resolved;
        let left_config = BTreeMap::from([(right_peer, PeerMode::Bidirectional)]);

        left.configure(&left_config);
        let (socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let identity = right.identity.clone();
        let active = right.active.clone();
        let input = right.input.clone();
        let permit = right.accepted.clone().try_acquire_owned().unwrap();
        let error =
            tokio::task::spawn_blocking(move || accept(socket, &identity, &active, &input, permit))
                .await
                .unwrap()
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(right.online(), 0);

        right.configure(&BTreeMap::from([(left_peer, PeerMode::Bidirectional)]));
        let (socket, _) = tokio::time::timeout(Duration::from_secs(8), listener.accept())
            .await
            .unwrap()
            .unwrap();
        right.accept(socket);
        wait_until(|| left.peer_online(&right_peer) && right.peer_online(&left_peer)).await;

        let old_links = left.active.lock().unwrap()[&right_peer].clone();
        left.configure(&BTreeMap::new());
        assert_eq!(left.online(), 0);
        assert!(!old_links.enabled());
        wait_until(|| right.online() == 0).await;

        left.configure(&left_config);
        let (socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        right.accept(socket);
        wait_until(|| left.peer_online(&right_peer) && right.peer_online(&left_peer)).await;
        right.configure(&BTreeMap::new());
        assert_eq!(right.online(), 0);
        wait_until(|| left.online() == 0).await;
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
