//! A process-local bounded event history. Nothing here holds
//! identifiers, addresses, keys or payloads.

use std::collections::VecDeque;

use common::utils::now_ms;
use parking_lot::Mutex;

use crate::state::core;

const HISTORY_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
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

#[derive(Default)]
pub(super) struct Diagnostics {
    events: Mutex<VecDeque<(u64, Event)>>,
}

pub(crate) fn record(event: Event) {
    let at = now_ms();
    let mut events = core().p2p.diagnostics.events.lock();
    if events.len() == HISTORY_LIMIT {
        events.pop_front();
    }
    events.push_back((at, event));
    log::debug!("transmission: {event:?}");
}

#[cfg(test)]
pub(crate) struct Snapshot {
    pub events: Vec<(u64, Event)>,
}

#[cfg(test)]
pub(crate) fn snapshot() -> Snapshot {
    Snapshot { events: core().p2p.diagnostics.events.lock().iter().copied().collect() }
}
