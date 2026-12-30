use std::net::IpAddr;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use common::proto::Sender;
use common::proto::client_rel::CHandshakePacket;
use common::proto::client_rel::CRelayPacket;
use common::proto::client_rel::SHandshakePacket as SHSP;
use common::proto::client_rel::SRelayPacket;
use common::proto::client_rel::ServerHandshakeResultP as SHSRP;
use common::proto::pack::Unpacker;
use ed25519_dalek::Signer as _;
use ed25519_dalek::VerifyingKey;
use log::warn;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::Net;
use crate::above;
use crate::net;
use crate::node_short;
use crate::relays::Relay;
use crate::this_for;
use crate::relay_dht_client::RelayDhtClient;

const RTT_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

/// The same channel-bound authentication is used by messaging and pinned profile reads.
pub async fn authenticate(conn: &quinn::Connection, ipk: VerifyingKey) -> Result<SHSRP> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (mut tx, mut rx) = conn.open_bi().await?;

        let device = this_for(&ipk.to_bytes())?;
        let list = (above().handshake_list)();
        CHandshakePacket::Hello { device: device.auth, list }.send(&mut tx).await?;

        let SHSP::Challenge { nonce } = SHSP::unpack(&mut rx).await? else {
            bail!("Handshake Packet Order Mismatch");
        };

        let binding = common::quic::client_auth_binding(conn)?;
        let msg = common::proto::client_rel::client_auth_message(&nonce, &binding);

        CHandshakePacket::Proof { sig: device.sign(&msg).to_bytes().into() }
            .send(&mut tx)
            .await?;

        let SHSP::HandshakeResult(result) = SHSP::unpack(&mut rx).await? else {
            bail!("Handshake Packet Order Mismatch");
        };

        Ok(result)
    })
    .await?
}

/// An authenticated connection to the home relay and the work that belongs to it. Its token is
/// cancelled once the connection is lost.
pub struct Session {
    pub relay:        Relay,
    pub conn:         quinn::Connection,
    pub dht:          Arc<RelayDhtClient>,
    /// Relay storage identity from the handshake; older relays may omit it without DHT.
    pub home_node_id: Option<[u8; 32]>,
    /// UDP port of the relay's call TURN server.
    pub turn_port:    Option<u16>,
    pub cancel:       CancellationToken,
    pub tasks:        TaskTracker,
    parent:           TaskTracker,
    runtime:          tokio::runtime::Handle,
    /// Held by the outbox pass in progress.
    pub reconciling: Mutex<()>,
    /// The relay drops a client's streams past 16 at once, which reads as silence; dispatches
    /// queue here instead, leaving room for drains and queries.
    pub dispatch_slots: tokio::sync::Semaphore,
    pub redraining: std::sync::atomic::AtomicBool,
    pub connected: std::sync::atomic::AtomicBool,
    services: tokio::sync::OnceCell<common::contracts::Support>,
}

impl Session {
    pub fn new(
        core: &Net, relay: Relay, conn: quinn::Connection, ipk: VerifyingKey,
        home_node_id: Option<[u8; 32]>, turn_port: Option<u16>,
    ) -> Self {
        Self {
            dht: Arc::new(RelayDhtClient::new(conn.clone(), ipk.to_bytes(), home_node_id)),
            relay,
            conn,
            home_node_id,
            turn_port,
            cancel: core.cancel.child_token(),
            tasks: TaskTracker::new(),
            parent: core.tasks.clone(),
            runtime: core.runtime.clone(),
            reconciling: Mutex::new(()),
            dispatch_slots: tokio::sync::Semaphore::new(8),
            redraining: std::sync::atomic::AtomicBool::new(false),
            connected: std::sync::atomic::AtomicBool::new(false),
            services: tokio::sync::OnceCell::new(),
        }
    }

    /// A short connection to the existing profile host. Does not publish a primary session,
    /// drain messages, assert presence, or emit connection-state changes. Caller holds
    /// profile_update until this connection is closed.
    pub async fn connect_profile(relay: Relay, ipk: VerifyingKey) -> Result<Self> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let addr = SocketAddr::new(IpAddr::from_str(&relay.host)?, relay.port);
            let conn = crate::dialer::connect(addr, &relay.id).await?;
            let SHSRP::Accept { relay_node_id, turn_port, .. } = authenticate(&conn, ipk).await? else {
                conn.close(0u32.into(), b"profile-auth-rejected");
                bail!("profile host rejected authentication");
            };
            Ok(Self::new(net(), relay, conn, ipk, relay_node_id.map(|id| id.0), turn_port))
        })
        .await?
    }

    pub async fn services(&self) -> &common::contracts::Support {
        self.services.get_or_init(|| async {
            let result = tokio::time::timeout(Duration::from_secs(5), async {
                let (mut tx, mut rx) = self.conn.open_bi().await?;
                CRelayPacket::ServiceCapabilities.send(&mut tx).await?;
                tx.finish()?;
                let SRelayPacket::ServiceCapabilities { supported } = SRelayPacket::unpack(&mut rx).await? else {
                    bail!("unexpected service capabilities response");
                };
                Ok::<_, anyhow::Error>(common::contracts::Support::decode(&supported.0)?)
            }).await;
            match result {
                Ok(Ok(support)) => support,
                _ => common::contracts::Support::default(),
            }
        }).await
    }

    /// Runs `task` on the runtime, counted by this session and by its core.
    pub fn spawn<F>(&self, task: F) -> JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.parent.spawn_on(self.tasks.track_future(task), &self.runtime)
    }

    /// Feeds the relays page graph and `fetch_best`'s latency term until the connection closes.
    pub async fn sample_rtt(&self) {
        while self.conn.close_reason().is_none() {
            let rtt_ms = self.conn.rtt().as_millis() as u64;
            if let Err(e) = self.relay.record_rtt(rtt_ms) {
                warn!("relay {} rtt sample failed: {e}", node_short(&self.relay.id));
            }
            tokio::select! {
                _ = tokio::time::sleep(RTT_SAMPLE_INTERVAL) => {},
                _ = self.cancel.cancelled() => return,
            }
        }
    }
}
