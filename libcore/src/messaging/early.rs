//! Messages for a group this device hasn't joined yet. Relays keep no order between dispatches, so a
//! message can land before the Welcome that creates its group. A group no chat points at is not
//! dead, only not here yet: its messages wait here and replay once the Welcome is in.

use anyhow::Result;
use common::proto::device::DeviceAuth;
use common::utils::now_ms;
use rusqlite::params;

use super::session::MlsContext;
use crate::mls::MlsGroupHandle;
use crate::quic::dht_client::DhtClient;

/// Longer than any reconnect or redelivery of a Retained Welcome.
const KEEP_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_ROW_BYTES: usize = common::proto::mls_wire::MAX_FRAMED_MLS_BYTES;
const MAX_PER_GROUP: u32 = 256;
const MAX_PER_SENDER: (u32, u64) = (64, 4 * 1024 * 1024);
// Strangers get their own budget, so they can't crowd out a contact's early messages.
const MAX_STRANGERS: (u32, u64) = (256, 4 * 1024 * 1024);
const MAX_ALL: (u32, u64) = (4096, 32 * 1024 * 1024);

fn sweep(conn: &rusqlite::Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM mls_early_inbox WHERE held_at < ?1", [now_ms().saturating_sub(KEEP_MS)])
}

/// False when the message isn't worth holding or a cap is hit; the caller then drops it as before.
pub(crate) fn hold(
    provider: &crate::mls::PromtuzMlsProvider, gid: &[u8; 32], device: &DeviceAuth, payload: &[u8],
    accepted_at_ms: u64, dispatch: &[u8; 16], stranger: bool,
) -> Result<bool> {
    let sender = device.ipk.0;
    // A hidden peer's key must not sit in plaintext while their chat is locked.
    if payload.len() > MAX_ROW_BYTES
        || crate::hidden::concealed_sender(&sender).is_some()
        || crate::groups::member_requests::left(gid)
    {
        return Ok(false);
    }
    let held = provider.storage().with_tx(|conn| -> Result<bool> {
        sweep(conn)?;
        let usage = |filter: &str, p: &dyn rusqlite::ToSql| -> rusqlite::Result<(u32, u64)> {
            conn.query_row(
                &format!("SELECT count(*), coalesce(sum(length(envelope)), 0) FROM mls_early_inbox WHERE {filter}"),
                [p],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        };
        let over = |(rows, bytes): (u32, u64), (max_rows, max_bytes): (u32, u64)| {
            rows >= max_rows || bytes.saturating_add(payload.len() as u64) > max_bytes
        };
        let full = over(usage("?1 = 1", &1)?, MAX_ALL)
            || usage("group_id = ?1", &gid.as_slice())?.0 >= MAX_PER_GROUP
            || over(usage("sender = ?1", &sender.as_slice())?, MAX_PER_SENDER)
            || (stranger && over(usage("stranger = ?1", &1)?, MAX_STRANGERS));
        if full {
            return Ok(false);
        }
        conn.execute(
            "INSERT OR IGNORE INTO mls_early_inbox(group_id, sender, dispatch_id, accepted_at_ms, envelope, held_at, stranger) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![gid, sender, dispatch, accepted_at_ms, [&device.to_bytes()[..], payload].concat(), now_ms(), stranger],
        )?;
        Ok(true)
    })?;
    if held {
        log::info!("MESSAGE: holding a message for group {} until its Welcome arrives", hex::encode(&gid[..4]));
    }
    Ok(held)
}

/// Runs each held message for `gid` through receive, oldest first, once the group exists.
pub(crate) async fn replay<C: DhtClient>(ctx: &MlsContext<'_, C>, gid: &[u8; 32]) {
    // Without the group each message would be held again and then deleted below.
    if MlsGroupHandle::load(ctx.provider, gid).ok().flatten().is_none() {
        return;
    }
    type Row = (i64, [u8; 16], u64, Vec<u8>);
    let rows: Vec<Row> = ctx
        .provider
        .storage()
        .with_conn(|conn| -> Result<Vec<Row>> {
            Ok(crate::db::all(
                conn,
                "SELECT rowid, dispatch_id, accepted_at_ms, envelope FROM mls_early_inbox WHERE group_id = ?1 ORDER BY rowid",
                [gid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?)
        })
        .unwrap_or_default();
    for (row, dispatch, accepted, envelope) in rows {
        let device = DeviceAuth::from_bytes(envelope.get(..DeviceAuth::LEN).unwrap_or_default());
        // A device removed while its message waited doesn't get it applied.
        // A second replay racing this one, or another home's copy, may have applied it already.
        if let Some(device) = device.filter(|d| {
            crate::data::device::listed(d) != Some(false) && !crate::data::seen::Seen::contains(&d.ipk.0, &dispatch)
        }) {
            let payload = &envelope[DeviceAuth::LEN..];
            let processed =
                Box::pin(super::receive::process_inbound_envelope(ctx, &device, payload, accepted, dispatch)).await;
            match processed {
                // This row is the only copy left, so a storage failure keeps it for the next replay.
                Err(e) if crate::utils::is_storage_error(&e) => {
                    log::warn!("MESSAGE: kept a held message for group {}: {e:#}", hex::encode(&gid[..4]));
                    return;
                },
                Err(e) => log::warn!("MESSAGE: a held message for group {} failed: {e:#}", hex::encode(&gid[..4])),
                Ok(_) => {},
            }
        }
        let _ = ctx.provider.storage().with_conn(|conn| conn.execute("DELETE FROM mls_early_inbox WHERE rowid = ?1", [row]));
    }
}

/// On connect: finishes a replay a restart cut short. Groups still missing keep waiting.
pub(crate) async fn recover<C: DhtClient>(ctx: &MlsContext<'_, C>) {
    let _ = ctx.provider.storage().with_conn(sweep);
    let groups: Vec<[u8; 32]> = ctx
        .provider
        .storage()
        .with_conn(|conn| -> Result<Vec<[u8; 32]>> {
            Ok(crate::db::all(conn, "SELECT DISTINCT group_id FROM mls_early_inbox", [], |r| r.get(0))?)
        })
        .unwrap_or_default();
    for gid in groups {
        replay(ctx, &gid).await;
    }
}
