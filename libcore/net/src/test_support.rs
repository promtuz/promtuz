//! Loopback connections and in-memory databases for tests here and in core.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use common::proto::Sender;
use common::proto::client_rel::CHandshakePacket;
use common::proto::client_rel::SHandshakePacket;
use common::proto::client_rel::ServerHandshakeResultP;
use common::proto::device::DeviceAuth;
use common::proto::pack::Unpacker;
use common::quic::protorole::ProtoRole;
use ed25519_dalek::SigningKey;
use quinn::Connection;
use quinn::Endpoint;
use rusqlite::Connection as Db;
use rustls::RootCertStore;
use tokio::runtime::Handle;
use tokio_util::task::AbortOnDropHandle;

use crate::Net;
use crate::Transport;
use crate::dialer::ClientConfigs;
use crate::peer_config::build_peer_client_cfg;
use crate::peer_config::build_peer_server_cfg;
use crate::relays::Relay;
use crate::server::Session;

/// Connections of a test's own, leaked to `'static` like the process's.
pub fn leaked() -> &'static Net {
    Box::leak(Box::new(Net::new(Handle::current())))
}

/// A UDP endpoint on 127.0.0.1 serving `role` as "localhost", and the roots that trust it.
pub fn server(role: ProtoRole) -> (Endpoint, RootCertStore) {
    let (tls, roots) = tls_server(role.alpn().as_bytes());
    (Endpoint::server(quic_server(tls), "127.0.0.1:0".parse().unwrap()).unwrap(), roots)
}

/// The production client configuration for `role`, trusting `roots`.
pub fn configs(role: ProtoRole, roots: RootCertStore) -> ClientConfigs {
    ClientConfigs { quic: common::quic::config::build_client_cfg(role, &roots).unwrap(), roots }
}

pub fn client_endpoint() -> Endpoint {
    Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap()
}

/// Both ends of one loopback connection: ours, then the relay's.
pub async fn connection() -> (Connection, Connection) {
    let (server, roots) = server(ProtoRole::Client);
    let dial = client_endpoint()
        .connect_with(
            configs(ProtoRole::Client, roots).quic,
            server.local_addr().unwrap(),
            "localhost",
        )
        .unwrap();
    let (ours, theirs) = tokio::join!(dial, async { server.accept().await.unwrap().await });
    (ours.unwrap(), theirs.unwrap())
}

/// A "localhost" relay served by the returned endpoint, with the row and the transport to reach it.
pub fn relay_host(net: &Net) -> (Endpoint, Relay) {
    let (endpoint, roots) = server(ProtoRole::Client);
    let port = endpoint.local_addr().unwrap().port();
    let dialer = configs(ProtoRole::Client, roots);
    let transport = Transport { endpoint: client_endpoint(), dialer, seeds: vec![] };
    assert!(net.transport.set(transport).is_ok());
    store::stores().network().lock().execute(
        "INSERT INTO relays(id,host,port,protocol_version,window_start,last_seen) VALUES ('localhost','127.0.0.1',?1,?2,0,0)",
        (port, common::PROTOCOL_VERSION),
    ).unwrap();
    let relay = Relay { id: "localhost".into(), host: "127.0.0.1".into(), port, pubkey: None, assist: false };
    (endpoint, relay)
}

/// Authenticates a client the way a relay does; `hello` sees its certificate before the challenge.
pub async fn accept_handshake(conn: &Connection, hello: impl FnOnce(&DeviceAuth)) {
    let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
    let CHandshakePacket::Hello { device, .. } = CHandshakePacket::unpack(&mut rx).await.unwrap()
    else {
        panic!("expected hello")
    };
    hello(&device);
    let nonce = [9; 32];
    SHandshakePacket::Challenge { nonce: nonce.into() }.send(&mut tx).await.unwrap();
    let CHandshakePacket::Proof { sig } = CHandshakePacket::unpack(&mut rx).await.unwrap() else {
        panic!("expected authentication proof")
    };
    let binding = common::quic::client_auth_binding(conn).unwrap();
    let message = common::proto::client_rel::client_auth_message(&nonce, &binding);
    common::crypto::verify_ed25519(&device.device_pk.0, &message, &sig.0).unwrap();
    SHandshakePacket::HandshakeResult(ServerHandshakeResultP::Accept {
        timestamp: common::utils::now_secs(),
        relay_node_id: None,
        assist: false,
        turn_port: None,
    })
    .send(&mut tx)
    .await
    .unwrap();
    tx.finish().unwrap();
}

/// A relay session over `conn`, owned by throwaway connections on the current runtime.
pub fn session(conn: Connection) -> Session {
    let relay = Relay {
        id:     "relay".into(),
        host:   "127.0.0.1".into(),
        port:   conn.remote_address().port(),
        pubkey: None,
        assist: false,
    };
    let ipk = SigningKey::from_bytes(&[0x5e; 32]).verifying_key();
    Session::new(&Net::new(Handle::current()), relay, conn, ipk, None, None)
}

/// Under a paused clock, time otherwise jumps to the next timer whenever every task waits, even on
/// loopback IO still in flight. Stepping it a millisecond at a time keeps timeouts behind the IO.
pub fn step_paused_clock() -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async {
        let mut tick = tokio::time::interval(Duration::from_millis(1));
        loop {
            tick.tick().await;
        }
    }))
}

/// A TLS server config for a fresh "localhost" certificate offering `alpn`, and roots trusting it.
pub fn tls_server(alpn: &[u8]) -> (rustls::ServerConfig, RootCertStore) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    let mut tls = rustls::ServerConfig::builder_with_provider(common::quic::config::crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key.into())
        .unwrap();
    tls.alpn_protocols = vec![alpn.to_vec()];
    (tls, roots)
}

pub fn quic_server(tls: rustls::ServerConfig) -> quinn::ServerConfig {
    quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap(),
    ))
}

/// Every loopback endpoint presents this TLS key, so each test identity binds to it.
pub const TLS_SEED: [u8; 32] = [0xf4; 32];

pub struct Handshake {
    pub accepted:  Result<quinn::Connection, quinn::ConnectionError>,
    pub dialed:    Result<quinn::Connection, quinn::ConnectionError>,
    pub endpoints: [quinn::Endpoint; 2],
}

/// The dialer's small receive windows make a large response wait on its reader.
pub async fn handshake() -> Handshake {
    let _ = common::quic::config::setup_crypto_provider();
    let key = Arc::new(common::quic::config::build_self_signed_ed25519_cert(
        SigningKey::from_bytes(&TLS_SEED),
    ));
    let server = build_peer_server_cfg(key.clone()).unwrap();
    let mut client = build_peer_client_cfg(key).unwrap();
    let mut transport = quinn::TransportConfig::default();
    transport.stream_receive_window((64u32 * 1024).into());
    transport.receive_window((128u32 * 1024).into());
    client.transport_config(Arc::new(transport));
    let server = quinn::Endpoint::server(server, (Ipv4Addr::LOCALHOST, 0).into()).unwrap();
    let mut dialer = quinn::Endpoint::client((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
    dialer.set_default_client_config(client);
    let dial = dialer.connect(server.local_addr().unwrap(), "peer").unwrap();
    let (accepted, dialed) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(async { server.accept().await.unwrap().accept().unwrap().await }, dial)
    })
    .await
    .expect("loopback handshake is bounded");
    Handshake { accepted, dialed, endpoints: [server, dialer] }
}

pub fn open(migrate: fn(&mut Db)) -> Db {
    let mut conn = Db::open_in_memory().unwrap();
    migrate(&mut conn);
    conn
}

/// Runs `f` while every `op` (`INSERT`, `UPDATE` or `DELETE`) on `table` fails, as a full disk
/// would fail it.
pub fn with_failing_trigger<T>(
    conn: &mut Db, table: &str, op: &str, f: impl FnOnce(&mut Db) -> T,
) -> T {
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER injected_failure BEFORE {op} ON {table} \
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;"
    ))
    .unwrap();
    let out = f(conn);
    conn.execute_batch("DROP TRIGGER temp.injected_failure;").unwrap();
    out
}
