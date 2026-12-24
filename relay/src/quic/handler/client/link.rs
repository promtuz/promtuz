//! Rendezvous for linking a device. The new device has no account yet, so it waits here under a
//! random id from its QR; main arrives with the same id and the two streams are joined. Both ends
//! encrypt to each other, so the relay carries ciphertext it cannot read.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use common::proto::Sender as _;
use common::proto::client_rel::SHandshakePacket;
use common::proto::client_rel::ServerHandshakeResultP;
use parking_lot::Mutex;
use quinn::Connection;
use quinn::RecvStream;
use quinn::SendStream;
use tokio::io::AsyncReadExt as _;
use tokio::sync::Semaphore;
use tokio::sync::oneshot;

use crate::relay::RelayRef;

const WAIT: Duration = Duration::from_secs(180);
const JOINED: Duration = Duration::from_secs(300);
/// Waiting and joined links together.
const MAX_LINKS: usize = 1024;
const MAX_PER_IP: usize = 4;
const MAX_BYTES: u64 = 1 << 20;

type Streams = (SendStream, RecvStream, oneshot::Sender<()>);

type Waiter = (tokio::time::Instant, IpAddr, oneshot::Sender<Streams>);

pub(crate) struct Links {
    waiting: Mutex<HashMap<[u8; 32], Waiter>>,
    slots:   Arc<Semaphore>,
}

impl Default for Links {
    fn default() -> Self {
        Self { waiting: Mutex::default(), slots: Arc::new(Semaphore::new(MAX_LINKS)) }
    }
}

impl std::fmt::Debug for Links {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Links({})", self.waiting.lock().len())
    }
}

async fn reject(tx: &mut SendStream, reason: &str) {
    let result = ServerHandshakeResultP::Reject { reason: reason.into() };
    SHandshakePacket::HandshakeResult(result).send(tx).await.ok();
    tx.finish().ok();
    // Dropping the connection right away would discard the reply.
    let _ = tokio::time::timeout(Duration::from_secs(2), tx.stopped()).await;
}

pub(super) async fn serve(
    relay: &RelayRef, conn: &Connection, rendezvous: [u8; 32], join: bool, mut tx: SendStream,
    rx: RecvStream,
) -> Result<()> {
    if join {
        let waiting = relay.links.waiting.lock().remove(&rendezvous);
        let Some((_, _, waiter)) = waiting.filter(|(at, ..)| at.elapsed() < WAIT) else {
            reject(&mut tx, "expired").await;
            bail!("no device waits under that code");
        };
        SHandshakePacket::LinkJoined.send(&mut tx).await?;
        let (done, finished) = oneshot::channel();
        if waiter.send((tx, rx, done)).is_err() {
            bail!("the waiting device left");
        }
        // Holds this connection open until the waiter's side has finished joining the streams.
        let _ = tokio::time::timeout(JOINED, finished).await;
        return Ok(());
    }

    // Held until the link ends, so joined pipes count against the cap too.
    let Ok(_slot) = relay.links.slots.clone().try_acquire_owned() else {
        reject(&mut tx, "busy").await;
        bail!("link table full");
    };
    let ip = conn.remote_address().ip();
    let (offer, joined) = oneshot::channel();
    let admitted = {
        let mut links = relay.links.waiting.lock();
        links.retain(|_, (at, ..)| at.elapsed() < WAIT);
        let from_ip = links.values().filter(|(_, from, _)| *from == ip).count();
        let room = from_ip < MAX_PER_IP && !links.contains_key(&rendezvous);
        if room {
            links.insert(rendezvous, (tokio::time::Instant::now(), ip, offer));
        }
        room
    };
    if !admitted {
        reject(&mut tx, "busy").await;
        bail!("too many links from {ip} or code reused");
    }
    let joiner = tokio::select! {
        joiner = joined => joiner.ok(),
        _ = tokio::time::sleep(WAIT) => None,
        _ = conn.closed() => None,
    };
    let Some((mut main_tx, main_rx, done)) = joiner else {
        relay.links.waiting.lock().remove(&rendezvous);
        bail!("nobody came");
    };
    SHandshakePacket::LinkJoined.send(&mut tx).await?;
    let mut new_rx = rx.take(MAX_BYTES);
    let mut main_rx = main_rx.take(MAX_BYTES);
    // Each side hears at once when the other leaves.
    let pipe = async {
        tokio::join!(
            async {
                tokio::io::copy(&mut new_rx, &mut main_tx).await.ok();
                main_tx.finish().ok();
            },
            async {
                tokio::io::copy(&mut main_rx, &mut tx).await.ok();
                tx.finish().ok();
            },
        )
    };
    let _ = tokio::time::timeout(JOINED, pipe).await;
    main_tx.finish().ok();
    tx.finish().ok();
    let _ = done.send(());
    Ok(())
}
