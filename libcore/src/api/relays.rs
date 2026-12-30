//! Relay diagnostics: the stored relay set with health and latency, plus dev actions.

use std::collections::HashMap;

use rusqlite::params;

use store::network::CircuitState;
pub use crate::net::p2p::consent::relay_only;
pub use crate::net::p2p::consent::set_relay_only;
use crate::platform::CoreError;
use crate::state::core;

#[derive(uniffi::Enum)]
pub enum RelayCircuit {
    Closed,
    Open,
    HalfOpen,
}

impl From<CircuitState> for RelayCircuit {
    fn from(s: CircuitState) -> Self {
        match s {
            CircuitState::Closed => RelayCircuit::Closed,
            CircuitState::Open => RelayCircuit::Open,
            CircuitState::HalfOpen => RelayCircuit::HalfOpen,
        }
    }
}

#[derive(uniffi::Record)]
pub struct RelayStat {
    pub id:                   String,
    pub host:                 String,
    pub port:                 u16,
    pub circuit_state:        RelayCircuit,
    pub consecutive_failures: u32,
    pub window_attempts:      u32,
    pub window_successes:     u32,
    /// Latest measured RTT in ms, `None` if never connected.
    pub last_latency:         Option<u64>,
    /// Last successful connect (ms epoch), `None` if never connected.
    pub last_connect:         Option<u64>,
    /// When the open circuit next admits a probe (ms epoch), if backing off.
    pub backoff_until:        Option<u64>,
    pub is_connected:         bool,
    /// RTT history in ms, oldest first.
    pub latency_samples:      Vec<u64>,
}

/// A snapshot; there is no relay event stream, so the client polls.
#[uniffi::export]
pub fn get_relays() -> Result<Vec<RelayStat>, CoreError> {
    let conn = core().db.network().lock();
    let connected_id = core().session().map(|s| s.relay.id.to_string());

    let mut samples: HashMap<String, Vec<u64>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT relay_id, latency FROM relay_latency_samples ORDER BY measured_at ASC")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })
            .map_err(db_err)?;
        for row in rows {
            let (id, latency) = row.map_err(db_err)?;
            samples.entry(id).or_default().push(latency);
        }
    }

    let mut stmt = conn
        .prepare(
            "SELECT id, host, port, circuit_state, consecutive_failures,
                    window_attempts, window_successes, last_latency,
                    last_connect, backoff_until
             FROM relays
             ORDER BY last_connect DESC",
        )
        .map_err(db_err)?;

    let relays = stmt
        .query_map([], |row| {
            let id: String = row.get("id")?;
            let circuit: String = row.get("circuit_state")?;
            let circuit = CircuitState::try_from(circuit)
                .map_err(|e| rusqlite::Error::InvalidParameterName(e.to_string()))?;
            Ok(RelayStat {
                latency_samples:      samples.remove(&id).unwrap_or_default(),
                is_connected:         connected_id.as_deref() == Some(id.as_str()),
                circuit_state:        circuit.into(),
                host:                 row.get("host")?,
                port:                 row.get::<_, i64>("port")? as u16,
                consecutive_failures: row.get::<_, i64>("consecutive_failures")? as u32,
                window_attempts:      row.get::<_, i64>("window_attempts")? as u32,
                window_successes:     row.get::<_, i64>("window_successes")? as u32,
                last_latency:         row.get::<_, Option<i64>>("last_latency")?.map(|v| v as u64),
                last_connect:         row.get::<_, Option<i64>>("last_connect")?.map(|v| v as u64),
                backoff_until:        row.get::<_, Option<i64>>("backoff_until")?.map(|v| v as u64),
                id,
            })
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_err)?;

    Ok(relays)
}

#[uniffi::export]
pub fn reset_relay_circuit(id: String) -> Result<(), CoreError> {
    let conn = core().db.network().lock();
    conn.execute(
        "UPDATE relays SET circuit_state = 'closed', backoff_until = NULL, consecutive_failures = 0
         WHERE id = ?1",
        params![id],
    )
    .map_err(db_err)?;
    Ok(())
}

/// A local reset, not a block: the resolver re-adds the relay on the next fetch.
#[uniffi::export]
pub fn forget_relay(id: String) -> Result<(), CoreError> {
    {
        let conn = core().db.network().lock();
        // relay_latency_samples cascade via the FK (foreign_keys = ON).
        conn.execute("DELETE FROM relays WHERE id = ?1", params![id]).map_err(db_err)?;
    }
    core().clear_preferred_relay(&id);
    core().relay_retry_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(session) = core().session().filter(|session| session.relay.id.as_ref() == id.as_str()) {
        session.conn.close(quinn::VarInt::from_u32(0), b"forgotten relay");
    }
    core().relay_retry.notify_waiters();
    core().foreground.notify_one();
    if crate::sync::app_prefs::get("preferred_relay").as_deref() == Some(id.as_str()) {
        crate::sync::app_prefs::remove("preferred_relay")?;
    }
    Ok(())
}

fn switch_relay(id: String) -> Result<(), CoreError> {
    // One that is backing off would be passed over.
    reset_relay_circuit(id.clone())?;
    core().set_preferred_relay(id);
    core().relay_retry_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    core().relay_retry.notify_waiters();
    if let Some(session) = core().session() {
        session.conn.close(quinn::VarInt::from_u32(0), b"user switch relay");
    }
    Ok(())
}

/// Closes the current connection so the relay loop switches to `id` on its next pick.
#[uniffi::export]
pub fn connect_relay(id: String) -> Result<(), CoreError> {
    switch_relay(id)
}

/// The relay tried first on every connect. `None` lets the scores decide.
#[uniffi::export]
pub fn preferred_relay() -> Option<String> {
    crate::sync::app_prefs::get("preferred_relay")
}

#[uniffi::export]
pub fn prefer_relay(id: Option<String>) -> Result<(), CoreError> {
    let Some(id) = id else { return Ok(crate::sync::app_prefs::remove("preferred_relay")?) };
    crate::sync::app_prefs::set("preferred_relay", &id)?;
    if core().session().is_none_or(|session| session.relay.id.as_ref() != id.as_str()) {
        switch_relay(id)?;
    }
    Ok(())
}

/// Clears a relay's failure state and tries it once without changing the saved choice.
#[uniffi::export]
pub fn retry_relay(id: String) -> Result<(), CoreError> {
    switch_relay(id)?;
    core().foreground.notify_one();
    Ok(())
}

fn db_err(e: rusqlite::Error) -> CoreError {
    CoreError::Internal { msg: e.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::app_prefs;
    use crate::test_support::ScopedCore;

    #[tokio::test]
    async fn choosing_a_relay_persists_while_retrying_and_forgetting_clear_it() {
        let _scope = ScopedCore::new();
        connect_relay("relay-b".into()).unwrap();
        assert!(preferred_relay().is_none(), "connecting once is no lasting choice");
        prefer_relay(Some("relay-a".into())).unwrap();
        assert_eq!(preferred_relay().as_deref(), Some("relay-a"));
        assert_eq!(core().take_preferred_relay().as_deref(), Some("relay-a"));
        prefer_relay(None).unwrap();
        assert!(preferred_relay().is_none());

        app_prefs::set("preferred_relay", "relay-saved").unwrap();
        retry_relay("relay-b".into()).unwrap();
        assert_eq!(app_prefs::get("preferred_relay").as_deref(), Some("relay-saved"));
        assert_eq!(core().take_preferred_relay().as_deref(), Some("relay-b"));

        core().set_preferred_relay("relay-b".into());
        forget_relay("relay-b".into()).unwrap();
        assert_eq!(app_prefs::get("preferred_relay").as_deref(), Some("relay-saved"));
        assert!(core().take_preferred_relay().is_none());

        core().set_preferred_relay("relay-saved".into());
        forget_relay("relay-saved".into()).unwrap();
        assert!(app_prefs::get("preferred_relay").is_none());
        assert!(core().take_preferred_relay().is_none());
    }
}
