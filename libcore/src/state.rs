//! The client core: one owner for the databases, the host ports, the relay session and the
//! background tasks.

use std::ops::Deref;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;

use parking_lot::Mutex;
use parking_lot::RwLock;
use tokio::sync::Notify;

use crate::account::identity::CachedIsk;
use store::Stores;
use crate::platform::CoreEvents;
use crate::platform::SecureStore;

pub struct Core {
    pub(crate) private_configuration: Mutex<()>,
    pub(crate) private_lock_epoch: AtomicU64,
    pub(crate) channel_state: Mutex<Option<crate::devices::channel::State>>,
    pub db: &'static Stores,
    /// Set by `init`. Events before it are dropped.
    pub events: OnceLock<Arc<dyn CoreEvents>>,
    pub secure_store: OnceLock<Arc<dyn SecureStore>>,
    pub(crate) net: &'static net::Net,
    pub(crate) task_removed: AtomicBool,
    /// Serializes inbox drains across sessions: the relay tracks one batch.
    pub(crate) inbox_sync: tokio::sync::Mutex<()>,
    /// Starts idle: a headless push wake stays idle until the UI foregrounds it.
    pub(crate) presence_idle: AtomicBool,
    pub(crate) presence_update: tokio::sync::Mutex<()>,
    pub(crate) isk: RwLock<Option<CachedIsk>>,
    pub(crate) dsk: RwLock<Option<CachedIsk>>,
    pub(crate) hidden: RwLock<Option<CachedIsk>>,
    pub(crate) avatar_generation: AtomicU64,
    pub(crate) kp_publish_ready: AtomicBool,
    pub(crate) profile_changed: Notify,
    pub(crate) profile_publish: AtomicBool,
    pub(crate) profile_refresh: Mutex<std::collections::BTreeSet<[u8; 32]>>,
    pub(crate) profile_update: tokio::sync::Mutex<()>,
    #[cfg(test)]
    calls: &'static call::Calls,
    pub(crate) transfers: crate::transfer::Transfers,
    pub(crate) stickers: crate::stickers::Stickers,
    pub(crate) staging: crate::transfer::staging::Staging,
    pub(crate) groups: crate::groups::Groups,
    pub(crate) messaging: crate::messaging::Messaging,
    pub(crate) receipts: crate::chats::receipts::Receipts,
}

impl Deref for Core {
    type Target = net::Net;

    fn deref(&self) -> &net::Net {
        self.net
    }
}

impl Core {
    pub fn new(db: &'static Stores, net: &'static net::Net) -> Self {
        let _ = store::ON_CHANGE.set(|tables| {
            if let Some(events) = core().events.get() {
                events.on_db_changed(tables.to_vec());
            }
        });
        let _ = media::ON_ALERT.set(|alert| {
            if let Some(events) = core().events.get() {
                events.on_media_alert(alert);
            }
        });
        let _ = net::ABOVE.set(net::Above {
            this: crate::devices::this,
            local_ipk: crate::account::identity::Identity::local_ipk,
            own_list: crate::devices::own_list,
            handshake_list: || crate::devices::is_main().then(crate::devices::own_list).flatten(),
            devices_of: |ipk| Box::pin(crate::devices::devices_of(ipk)),
            may_connect: crate::people::consent::may_connect,
            send_signal: |ipk, payload| Box::pin(crate::messaging::send_signal(ipk, payload)),
            seal: |bytes| Ok(secure_store()?.seal(bytes)?),
            unseal: |bytes| Ok(secure_store()?.open(bytes)?),
            serve_link: |link| Box::pin(crate::transfer::serve_link(link)),
            link_ready: crate::transfer::on_link_ready,
            network_changed: || Box::pin(crate::transfer::on_network_changed()),
            send_info: || Box::pin(crate::sync::send_info()),
        });
        let _ = call::ABOVE.set(call::Above {
            event: |event| { core().events.get().inspect(|e| e.on_call(event)); },
            video: |frame, key| { core().events.get().inspect(|e| e.on_call_video(frame, key)); },
            keyframe: || { core().events.get().inspect(|e| e.on_call_video_keyframe()); },
            bitrate: |kbps| { core().events.get().inspect(|e| e.on_call_video_bitrate(kbps)); },
            local_ipk: crate::account::identity::Identity::local_ipk,
            paired: crate::people::contact::Contact::is_paired,
            conversation: crate::chats::conversation::Conversation::for_peer,
            record: |conversation, caller, id, outcome, outgoing| {
                let (kind, ts) = (store::messages::SYSTEM_CALL, common::utils::now_secs());
                crate::chats::message::Message::save_system(conversation, caller, id, kind, outcome, ts, outgoing)?;
                Ok(())
            },
            send: |chat, msg, wake| {
                let payload = common::proto::mls_wire::AppPayload::Call(msg);
                Box::pin(crate::messaging::send_control_class(chat, payload, wake))
            },
            relay_only: crate::people::consent::relay_only,
        });
        Self {
            db,
            events: OnceLock::new(),
            secure_store: OnceLock::new(),
            net,
            task_removed: AtomicBool::new(false),
            inbox_sync: tokio::sync::Mutex::new(()),
            presence_idle: AtomicBool::new(true),
            presence_update: tokio::sync::Mutex::new(()),
            isk: RwLock::new(None),
            dsk: RwLock::new(None),
            hidden: RwLock::new(None),
            avatar_generation: AtomicU64::new(0),
            kp_publish_ready: AtomicBool::new(false),
            profile_changed: Notify::new(),
            profile_publish: AtomicBool::new(true),
            profile_refresh: Mutex::default(),
            profile_update: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            calls: Box::leak(Box::default()),
            transfers: Default::default(),
            stickers: Default::default(),
            staging: Default::default(),
            groups: Default::default(),
            messaging: Default::default(),
            receipts: Default::default(),
            channel_state: Mutex::new(None),
            private_lock_epoch: AtomicU64::new(0),
            private_configuration: Mutex::new(()),
        }
    }
}

static CORE: LazyLock<Core> = LazyLock::new(|| Core::new(store::stores(), net::net()));

fn secure_store() -> anyhow::Result<&'static Arc<dyn SecureStore>> {
    anyhow::Context::context(core().secure_store.get(), "secure store not initialized")
}

#[cfg(test)]
thread_local! {
    /// A test's own core, installed by `test_support::ScopedCore`.
    static SCOPED: std::cell::Cell<Option<&'static Core>> =
        const { std::cell::Cell::new(None) };
}

/// The process's core. The FFI reaches it before `init`, so it is built on first use.
/// Storage-only fixtures are intentionally independent of the process singleton.
pub(crate) fn owns_stores(db: &Stores) -> bool {
    std::ptr::eq(db, store::stores())
}

/// Points this thread's core and databases at `core`, and returns the core it had.
#[cfg(test)]
pub(crate) fn set_scoped(core: Option<&'static Core>) -> Option<&'static Core> {
    store::SCOPED.set(core.map(|c| c.db));
    net::SCOPED.set(core.map(|c| c.net));
    call::SCOPED.set(core.map(|c| c.calls));
    SCOPED.replace(core)
}

/// False only in a test with no `ScopedCore`, where MLS fixtures run without app storage.
pub(crate) fn has_core() -> bool {
    #[cfg(test)] {SCOPED.get().is_some()}
    #[cfg(not(test))] {true}
}

pub fn core() -> &'static Core {
    #[cfg(test)]
    if let Some(core) = SCOPED.get() {
        return core;
    }
    &CORE
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use common::proto::mls_wire::CallMsg;
    use common::utils::now_ms;
    use ed25519_dalek::SigningKey;

    use call::CallPhase;
    use crate::people::contact::Contact;
    use crate::chats::conversation::Conversation;
    use crate::chats::message::Message;
    use crate::net::p2p::diagnostics::Event;
    use crate::test_support::ScopedCore;
    use crate::test_support::data::identity;
    use crate::test_support::transfer::attachment;

    /// Without a relay, the P2P endpoint's loops never end, a download sleeps between retries and
    /// an answered call waits 20 s for media. Cancelling the core stops all of them at once.
    #[tokio::test]
    async fn cancelling_the_core_stops_p2p_loops_a_download_and_a_call() {
        let _ = common::quic::config::setup_crypto_provider();
        let scope = ScopedCore::new();
        let core = scope.core;
        let me = identity(&core.db.identity().lock(), 0x61).verifying_key().to_bytes();
        let peer = SigningKey::from_bytes(&[0x62; 32]).verifying_key().to_bytes();
        {
            let contacts = core.db.contacts().lock();
            Contact::save_pending_tx(&contacts, peer, "peer", 0).unwrap();
            Contact::mark_paired_tx(&contacts, &peer).unwrap();
        }
        let (file, dispatch) = ([0x63; 32], [0x64; 16]);
        let chat = {
            let db = core.db.messages().lock();
            let chat = Conversation::join_group_tx(&db, &peer, &[peer, me]).unwrap();
            Message::save_incoming_tx(&db, chat, peer, &dispatch, "", 0, None).unwrap();
            crate::chats::media::save_tx(&db, &chat, &dispatch, &attachment(file, 4096)).unwrap();
            chat
        };

        assert!(crate::net::p2p::link_to((peer, 1)).await.is_err(), "no relay carries the offer");
        crate::api::media::download_attachment(file.to_vec()).unwrap();
        let call = [0x65; 16];
        let offer = CallMsg::Offer {
            call,
            expires_at_ms: now_ms() + 30_000,
            video: false,
            ufrag: "ufrag".into(),
            pwd: "pwd-of-twenty-four-chars".into(),
            fingerprint: [0; 32],
            ssrc: 1,
            video_ssrc: 0,
            candidates: Vec::new(),
        };
        crate::call::on_signal(peer, chat, offer);
        crate::call::accept(call).unwrap();
        let recorded = |event: fn(&Event) -> bool| {
            crate::net::p2p::diagnostics::snapshot().iter().any(|(_, e)| event(e))
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            while !recorded(|e| matches!(e, Event::TransportRetry)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the download waits to retry");
        assert!(recorded(|e| matches!(e, Event::SignalingFailed)), "the endpoint is up");
        assert!(crate::call::current().is_some_and(|c| c.phase == CallPhase::Connecting));

        core.cancel.cancel();
        core.tasks.close();
        let stopped = tokio::time::timeout(Duration::from_millis(500), core.tasks.wait()).await;
        assert!(stopped.is_ok(), "{} tasks still running", core.tasks.len());
    }
}
