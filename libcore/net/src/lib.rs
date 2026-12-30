//! The client's connections: resolvers, relays, gateways and other devices. What they need from
//! the rest of the client is handed in through [`Above`].

#[cfg(any(test, feature = "test-support"))]
use std::cell::Cell;
use std::future::Future;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use anyhow::Result;
use common::node::config::DEFAULT_RELAY_PORT;
use common::proto::device::DeviceId;
use common::proto::device::DeviceList;
use common::proto::mls_wire::AppPayload;
use mls::ThisDevice;
use parking_lot::Mutex;
use parking_lot::RwLock;
use quinn::Endpoint;
use tokio::runtime::Handle;
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub mod dht_client;
pub mod dialer;
pub mod p2p;
pub mod peer_config;
pub mod push;
pub mod relay_dht_client;
pub mod relays;
pub mod seeds;
pub mod server;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

use dialer::ClientConfigs;
use p2p::Decision;
use p2p::PeerLink;
use seeds::ResolverSeed;
use server::Session;

pub type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the connections ask of the rest of the client.
pub struct Above {
    pub this: fn() -> Result<ThisDevice>,
    pub local_ipk: fn() -> Option<[u8; 32]>,
    pub own_list: fn() -> Option<DeviceList>,
    /// The list sent along when authenticating, from the main device only.
    pub handshake_list: fn() -> Option<DeviceList>,
    pub devices_of: fn([u8; 32]) -> Boxed<Vec<DeviceId>>,
    pub may_connect: fn(&[u8; 32]) -> Decision,
    pub send_signal: fn([u8; 32], AppPayload) -> Boxed<Result<()>>,
    pub seal: fn(Vec<u8>) -> Result<Vec<u8>>,
    pub unseal: fn(Vec<u8>) -> Result<Vec<u8>>,
    pub serve_link: fn(PeerLink) -> Boxed<()>,
    pub link_ready: fn([u8; 32]),
    pub network_changed: fn() -> Boxed<()>,
    pub send_info: fn() -> Boxed<()>,
}

pub static ABOVE: OnceLock<Above> = OnceLock::new();

fn above() -> &'static Above {
    ABOVE.get().expect("set by Core::new")
}

pub fn this_for(expected: &[u8; 32]) -> Result<ThisDevice> {
    let device = (above().this)()?;
    anyhow::ensure!(device.ipk() == *expected, "device belongs to another identity");
    Ok(device)
}

/// What `init` builds for reaching relays, resolvers and gateways.
pub struct Transport {
    pub endpoint: Endpoint,
    pub dialer:   ClientConfigs,
    pub seeds:    Vec<ResolverSeed>,
}

pub struct Net {
    /// The runtime every core task runs on.
    pub runtime: Handle,
    pub transport: OnceLock<Transport>,
    /// Counts every task core spawns.
    pub tasks: TaskTracker,
    /// Cancelling it ends the relay session and every task core spawned.
    pub cancel: CancellationToken,
    session: RwLock<Option<Arc<Session>>>,
    /// Relay id the user asked to connect to. The relay loop takes it on its next pick instead of
    /// a weighted-random choice.
    preferred_relay: Mutex<Option<String>>,
    /// Cuts the relay loop's retry sleep short so a reconnect fires at once.
    pub foreground: Notify,
    pub relay_retry: Notify,
    pub relay_retry_gen: AtomicU64,
    pub relay_probe: tokio::sync::Mutex<()>,
    pub network_change_pending: AtomicBool,
    p2p: p2p::P2p,
    push: push::Push,
}

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().unwrap());

static NET: LazyLock<Net> = LazyLock::new(|| Net::new(RUNTIME.handle().clone()));

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// A test's own connections, installed along with its core.
    pub static SCOPED: Cell<Option<&'static Net>> = const { Cell::new(None) };
}

/// The process's connections.
pub fn net() -> &'static Net {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(net) = SCOPED.get() {
        return net;
    }
    &NET
}

impl Net {
    pub fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            transport: OnceLock::new(),
            tasks: TaskTracker::new(),
            cancel: CancellationToken::new(),
            session: RwLock::new(None),
            preferred_relay: Mutex::new(None),
            foreground: Notify::new(),
            relay_retry: Notify::new(),
            relay_retry_gen: AtomicU64::new(0),
            relay_probe: tokio::sync::Mutex::new(()),
            network_change_pending: AtomicBool::new(false),
            p2p: Default::default(),
            push: Default::default(),
        }
    }

    /// Runs `task` on the runtime, counted by `tasks` until it finishes or `cancel` drops it.
    pub fn spawn<F>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn_on(self.cancel.clone().run_until_cancelled_owned(task), &self.runtime)
    }

    pub fn spawn_blocking<F, T>(&self, task: F) -> JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        self.tasks.spawn_blocking_on(task, &self.runtime)
    }

    /// Keeps a long-lived loop running until it returns `Ok` or `cancel` fires. An error or a
    /// panic is logged and the loop starts again after a backoff.
    pub fn supervise<F, Fut>(&self, name: &'static str, run: F)
    where
        F: Fn(CancellationToken) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let cancel = self.cancel.child_token();
        let tasks = self.tasks.clone();
        let runtime = self.runtime.clone();
        self.spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                match tasks.spawn_on(run(cancel.clone()), &runtime).await {
                    Ok(Ok(())) => return,
                    Ok(Err(e)) => log::warn!("{name} failed, restarting: {e:#}"),
                    Err(e) => log::warn!("{name} stopped, restarting: {e}"),
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        });
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        self.session.read().clone()
    }

    pub fn publish(&self, session: Arc<Session>) {
        *self.session.write() = Some(session);
    }

    /// Clears `session` if it is still the published one. A replacement is left alone.
    pub fn retire(&self, session: &Session) -> bool {
        let mut current = self.session.write();
        if current.as_ref().is_some_and(|s| s.conn.stable_id() == session.conn.stable_id()) {
            *current = None;
            true
        } else {
            false
        }
    }

    pub fn set_preferred_relay(&self, id: String) {
        *self.preferred_relay.lock() = Some(id);
    }

    pub fn clear_preferred_relay(&self, id: &str) {
        let mut preferred = self.preferred_relay.lock();
        if preferred.as_deref() == Some(id) {
            *preferred = None;
        }
    }

    pub fn take_preferred_relay(&self) -> Option<String> {
        self.preferred_relay.lock().take()
    }
}

pub fn node_short(id: &str) -> String {
    id.get(..8).unwrap_or(id).to_string()
}

pub fn addr_short(addr: SocketAddr) -> String {
    let ip = match addr.ip() {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    if addr.port() == DEFAULT_RELAY_PORT {
        ip.to_string()
    } else {
        SocketAddr::new(ip, addr.port()).to_string()
    }
}

pub fn addrs_short(list: &[SocketAddr]) -> String {
    list.iter().map(|a| addr_short(*a)).collect::<Vec<_>>().join(", ")
}
