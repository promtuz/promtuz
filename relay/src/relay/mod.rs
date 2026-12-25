use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;

use common::graceful;
use common::proto::device::DeviceId;
use common::info;
use common::quic::config::build_client_cfg;
use common::quic::config::build_server_cfg_with_alpn_split;
use common::quic::config::load_root_ca;
use common::quic::id::NodeId;
use common::quic::protorole::ProtoRole;
use ed25519_dalek::SigningKey;
use parking_lot::Mutex;
use parking_lot::RwLock;
use quinn::Connection;
use quinn::Endpoint;
use quinn::EndpointConfig;
use quinn::TokioRuntime;

use crate::dht::Dht;
use crate::storage::db::Store;
use crate::util::config::AppConfig;

pub type RelayRef = Arc<Relay>;

/// Connected devices by identity. One connection per device; the last one wins.
#[derive(Debug, Default)]
pub struct Sessions(HashMap<[u8; 32], Vec<(DeviceId, Connection)>>);

impl Sessions {
    pub fn get(&self, ipk: &[u8; 32], device: DeviceId) -> Option<&Connection> {
        self.0.get(ipk)?.iter().find(|(d, _)| *d == device).map(|(_, c)| c)
    }

    /// Every connected device of `ipk`.
    pub fn of(&self, ipk: &[u8; 32]) -> Vec<(DeviceId, Connection)> {
        self.0.get(ipk).cloned().unwrap_or_default()
    }

    pub fn contains(&self, ipk: &[u8; 32]) -> bool {
        self.0.contains_key(ipk)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The connection it replaced.
    pub fn insert(&mut self, ipk: [u8; 32], device: DeviceId, conn: Connection) -> Option<Connection> {
        let devices = self.0.entry(ipk).or_default();
        let old = devices.iter().position(|(d, _)| *d == device).map(|i| devices.swap_remove(i).1);
        devices.push((device, conn));
        old
    }

    /// Only if `(ipk, device)` still maps to `owned`, so a stale cleanup spares a newer session.
    pub fn remove_if_same(&mut self, ipk: &[u8; 32], device: DeviceId, owned: &Connection) -> bool {
        let Some(devices) = self.0.get_mut(ipk) else { return false };
        let Some(i) = devices.iter().position(|(d, c)| *d == device && c.stable_id() == owned.stable_id())
        else {
            return false;
        };
        devices.swap_remove(i);
        if devices.is_empty() {
            self.0.remove(ipk);
        }
        true
    }

    /// Sessions of `ipk` whose device `keep` refuses.
    pub fn drop_unlisted(&mut self, ipk: &[u8; 32], keep: impl Fn(DeviceId) -> bool) -> Vec<Connection> {
        let Some(devices) = self.0.get_mut(ipk) else { return vec![] };
        let (kept, gone): (Vec<_>, Vec<_>) = devices.drain(..).partition(|(d, _)| keep(*d));
        *devices = kept;
        if devices.is_empty() {
            self.0.remove(ipk);
        }
        gone.into_iter().map(|(_, c)| c).collect()
    }
}

#[derive(Debug)]
pub struct Relay {
    pub endpoint: Endpoint,

    /// Peeled STUN/TURN datagrams, taken once by `main` for `stunturn::serve`.
    pub assist: Mutex<Option<crate::stunturn::AssistInbox>>,
    pub assist_enabled: bool,

    pub turn: Option<Arc<crate::turn::Turn>>,

    pub cfg: AppConfig,

    pub store: Arc<Store>,

    pub dht: Option<Arc<Dht>>,
    /// MLS custody is always available. With DHT disabled this context has no peers or dialer;
    /// with DHT enabled it is shared with the mesh, including its storage and rate limiters.
    pub(crate) mls: Arc<Dht>,
    /// Storage identity exists even when distributed routing is disabled.
    pub node_id: NodeId,

    /// Authenticated devices, shared with `Dht` for home-side delivery.
    pub clients: Arc<RwLock<Sessions>>,

    /// Subscriber IPK to its interest set, removed on disconnect. Consent is stored separately.
    pub presence_subs: RwLock<HashMap<[u8; 32], HashSet<[u8; 32]>>>,
    pub presence_leases: Arc<RwLock<HashMap<[u8; 32], common::proto::dht_p2p::PresenceLease>>>,
    pub presence_versions: RwLock<HashMap<[u8; 32], u64>>,

    /// Foreground-active devices and when they asserted it; connection alone is not presence.
    pub active_clients: RwLock<HashMap<[u8; 32], HashMap<DeviceId, u64>>>,
    // ponytail: stripes bound lock memory; split by owner if collisions limit throughput.
    presence_updates: [tokio::sync::Mutex<()>; 64],
    /// Devices waiting to be linked, by rendezvous id.
    pub(crate) links: crate::quic::handler::client::link::Links,
}

impl Relay {
    pub async fn presence_update(&self, owner: &[u8; 32]) -> tokio::sync::MutexGuard<'_, ()> {
        self.presence_updates[usize::from(owner[0]) % self.presence_updates.len()].lock().await
    }

    /// Whether someone uses the app on any device.
    pub fn is_active(&self, who: &[u8; 32], now: u64) -> bool {
        let fresh = |at: &u64| now.saturating_sub(*at) < common::proto::dht_p2p::PRESENCE_LEASE_MAX_MS;
        self.active_clients.read().get(who).is_some_and(|devices| devices.values().any(fresh))
    }

    /// Whether this device was active.
    pub fn end_active(&self, who: &[u8; 32], device: DeviceId) -> bool {
        let mut active = self.active_clients.write();
        let Some(devices) = active.get_mut(who) else { return false };
        let was = devices.remove(&device).is_some();
        if devices.is_empty() {
            active.remove(who);
        }
        was
    }

    /// The peer ALPN serves a self-signed NodeKey cert that libcore pins against
    /// `RelayDescriptor.pubkey`; every other ALPN serves the CA-issued cert.
    pub fn bind(
        cfg: &AppConfig, node_signing: &SigningKey,
    ) -> (Endpoint, Option<crate::stunturn::AssistInbox>) {
        use ProtoRole as PR;

        // Only roles `Handler::handle` serves; rustls rejects any other ALPN.
        let server_cfg = graceful!(
            build_server_cfg_with_alpn_split(
                &cfg.network.cert_path,
                &cfg.network.key_path,
                node_signing.clone(),
                &[PR::Peer, PR::Client],
            ),
            "building the TLS server config"
        );

        let std_sock =
            graceful!(std::net::UdpSocket::bind(cfg.network.bind_addr()), "binding the QUIC socket");

        // With assist on, a socket wrapper peels STUN/TURN datagrams off the QUIC port.
        let (endpoint, assist) = if cfg.assist.enabled {
            let (socket, assist) =
                graceful!(crate::stunturn::wrap_socket(std_sock), "wrapping the QUIC socket");
            let endpoint = graceful!(
                Endpoint::new_with_abstract_socket(
                    EndpointConfig::default(),
                    Some(server_cfg),
                    socket,
                    Arc::new(TokioRuntime),
                ),
                "starting the QUIC endpoint"
            );
            (endpoint, Some(assist))
        } else {
            let endpoint = graceful!(
                Endpoint::new(
                    EndpointConfig::default(),
                    Some(server_cfg),
                    std_sock,
                    Arc::new(TokioRuntime),
                ),
                "starting the QUIC endpoint"
            );
            (endpoint, None)
        };

        if let Ok(addr) = endpoint.local_addr() {
            info!("relay listening at QUIC({:?})", addr);
        }
        (endpoint, assist)
    }

    /// `signing` is the node key: both the relay's identity and its TLS key. The endpoint and the
    /// assist inbox come from [`Relay::bind`].
    pub fn new(
        cfg: AppConfig, signing: &SigningKey,
        (mut endpoint, assist): (Endpoint, Option<crate::stunturn::AssistInbox>), store: Arc<Store>,
    ) -> Self {
        let roots = graceful!(load_root_ca(&cfg.network.root_ca_path), "loading the root CA");

        let client_cfg = graceful!(
            build_client_cfg(ProtoRole::Relay, &roots),
            "building the QUIC client config"
        );
        // The peer ALPN trusts self-signed NodeKey certs pinned to the dialed NodeId, not the CA.
        let peer_client_cfg = Arc::new(graceful!(
            crate::dht::peer_dial::build_peer_client_cfg(),
            "building the peer client config"
        ));

        endpoint.set_default_client_config(client_cfg);

        let clients = Arc::new(RwLock::new(Sessions::default()));
        let presence_leases = Arc::new(RwLock::new(HashMap::new()));

        let node_id = NodeId::new(signing.verifying_key());
        let mut d = Dht::new(node_id, signing.clone(), cfg.dht.clone(), store.clone());
        d.attach_push_endpoint(endpoint.clone());
        if cfg.dht.enabled {
            d.attach_dialer(endpoint.clone(), peer_client_cfg.clone());
            d.attach_clients(clients.clone());
            d.attach_presence_leases(presence_leases.clone());
            info!("DHT enabled (node_id = {node_id})");
        }
        let mls = Arc::new(d);
        let dht = cfg.dht.enabled.then(|| mls.clone());

        let assist_enabled = cfg.assist.enabled;
        let turn = cfg.turn.enabled.then(|| {
            Arc::new(graceful!(crate::turn::Turn::bind(&cfg.turn, signing), "starting TURN"))
        });
        Self {
            cfg,
            store,
            dht,
            mls,
            node_id,
            endpoint,
            assist: Mutex::new(assist),
            assist_enabled,
            turn,
            clients,
            presence_subs: RwLock::new(HashMap::new()),
            presence_leases,
            presence_versions: RwLock::new(HashMap::new()),
            active_clients: RwLock::new(HashMap::new()),
            presence_updates: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            links: Default::default(),
        }
    }
}
