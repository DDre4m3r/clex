use std::{
    collections::BTreeMap,
    fmt, io,
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use shared::PeerId;

use super::valid_hostname;

const SERVICE: &str = "_clex._tcp.local.";

pub struct Discovery(ServiceDaemon);

pub struct WaitingPeer {
    pub id: PeerId,
    pub hostname: String,
    addresses: Vec<SocketAddr>,
}

impl fmt::Display for WaitingPeer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.hostname, self.addresses[0].ip())
    }
}

impl WaitingPeer {
    pub fn connect(&self) -> io::Result<TcpStream> {
        for address in &self.addresses {
            if let Ok(stream) = TcpStream::connect_timeout(address, Duration::from_secs(2)) {
                return Ok(stream);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "Clex peer is unreachable",
        ))
    }
}

impl Discovery {
    pub fn start() -> io::Result<Self> {
        let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
        let discovery = Self(daemon);
        discovery
            .0
            .disable_interface(IfKind::IPv6)
            .map_err(io::Error::other)?;
        Ok(discovery)
    }

    pub fn announce(&self, id: PeerId, port: u16, hostname: &str) -> io::Result<()> {
        self.announce_service(id, port, "pair", Some(hostname))
    }

    pub(crate) fn announce_transfers(&self, id: PeerId, port: u16) -> io::Result<()> {
        self.announce_service(id, port, "transfer", None)
    }

    pub(crate) fn browse(&self) -> io::Result<mdns_sd::Receiver<ServiceEvent>> {
        self.0.browse(SERVICE).map_err(io::Error::other)
    }

    fn announce_service(
        &self,
        id: PeerId,
        port: u16,
        purpose: &str,
        hostname: Option<&str>,
    ) -> io::Result<()> {
        let encoded = hex::encode(id);
        let label = format!("clex-{purpose}-{}", &encoded[..24]);
        let mut properties = vec![("id", encoded.as_str()), ("purpose", purpose)];
        if let Some(hostname) = hostname {
            properties.push(("host", hostname));
        }
        let info = ServiceInfo::new(
            SERVICE,
            &label,
            &format!("{label}.local."),
            (),
            port,
            properties.as_slice(),
        )
        .map_err(io::Error::other)?;
        self.0
            .register(info.enable_addr_auto())
            .map_err(io::Error::other)
    }

    pub fn waiting_peers(&self, own_id: PeerId, timeout: Duration) -> io::Result<Vec<WaitingPeer>> {
        let events = self.browse()?;
        let deadline = Instant::now() + timeout;
        let mut found = BTreeMap::new();
        while let Ok(event) = events.recv_deadline(deadline) {
            match event {
                ServiceEvent::ServiceResolved(peer)
                    if peer.get_property_val_str("purpose") == Some("pair") =>
                {
                    let (Some(encoded), Some(hostname)) = (
                        peer.get_property_val_str("id"),
                        peer.get_property_val_str("host"),
                    ) else {
                        continue;
                    };
                    let mut id = [0; 32];
                    if hex::decode_to_slice(encoded, &mut id).is_err()
                        || id == own_id
                        || !valid_hostname(hostname)
                    {
                        continue;
                    }
                    let mut addresses: Vec<_> = peer
                        .get_addresses_v4()
                        .into_iter()
                        .map(|address| SocketAddr::new(address.into(), peer.get_port()))
                        .collect();
                    if !addresses.is_empty() {
                        addresses.sort();
                        found.insert(
                            peer.get_fullname().to_owned(),
                            WaitingPeer {
                                id,
                                hostname: hostname.to_owned(),
                                addresses,
                            },
                        );
                    }
                }
                ServiceEvent::ServiceRemoved(_, name) => {
                    found.remove(&name);
                }
                _ => {}
            }
        }
        let mut peers: Vec<_> = found.into_values().collect();
        peers.sort_by(|first, second| first.hostname.cmp(&second.hostname));
        Ok(peers)
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}
