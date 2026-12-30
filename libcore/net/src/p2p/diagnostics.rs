//! A process-local bounded event history. Nothing here holds
//! identifiers, addresses, keys or payloads.

use std::collections::VecDeque;

use common::utils::now_ms;
use parking_lot::Mutex;

use crate::net;

const HISTORY_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug)]
pub enum Event {
    NetworkChanged,
    SignalingFailed,
    MissingCandidates,
    RelayOnlyPolicy,
    PunchTimeout,
    DirectReady,
    LinkReady,
    DirectLost,
    RelayLost,
    TcpRelayReady,
    TcpRelayLost,
    TcpRelayUnavailable,
    HandshakeFailed,
    VerificationFailed,
    TransportRetry,
    AuthenticationFailed,
    ValidationFailed,
    StorageFailed,
    Unavailable,
    RetryExhausted,
    TransferComplete,
}

pub(super) type Diagnostics = Mutex<VecDeque<(u64, Event)>>;

pub fn record(event: Event) {
    let at = now_ms();
    let mut events = net().p2p.diagnostics.lock();
    if events.len() == HISTORY_LIMIT {
        events.pop_front();
    }
    events.push_back((at, event));
    log::debug!("transmission: {event:?}");
}

#[cfg(any(test, feature = "test-support"))]
pub fn snapshot() -> Vec<(u64, Event)> {
    net().p2p.diagnostics.lock().iter().copied().collect()
}
