use common::utils::now_secs;

use super::CHUNK_DEADLINE;
use super::CONTROL_TIMEOUT;
use super::Failure;
use super::FailureKind;
use super::TransferSend;
use super::auth;
use super::bounded;
use super::expect_fin;
use super::ranges;
use super::report_failure;
use super::sharing;
use super::store;
use super::v2;
use super::wire;
use crate::p2p::diagnostics;
use crate::state::Core;

/// Retention is keyed by content hash alone, so the outgoing message row scopes a pull to whom
/// the file was sent: in a group, every active member of that conversation.
pub(super) fn offered_to(c: &Core, file_id: &[u8; 32], peer: &[u8; 32], me: &[u8; 32]) -> bool {
    let paired = crate::data::contact::Contact::is_paired_tx(&c.db.contacts().lock(), peer);
    let db = c.db.messages().lock();
    let ordinary = db.query_row(
        "SELECT 1 FROM messages m
           JOIN conversations c ON c.id = m.conversation_id
           JOIN conversation_members cm ON cm.conversation_id = m.conversation_id
           LEFT JOIN conversation_members mine
             ON mine.conversation_id = m.conversation_id AND mine.member_ipk = ?3
          WHERE (EXISTS(SELECT 1 FROM message_media mm WHERE mm.conversation_id = m.conversation_id
                         AND mm.dispatch_id = m.dispatch_id AND mm.file_id = ?1)
              OR EXISTS(SELECT 1 FROM message_media_renditions hd WHERE hd.conversation_id = m.conversation_id
                         AND hd.dispatch_id = m.dispatch_id AND hd.file_id = ?1))
            AND cm.member_ipk = ?2 AND cm.active = 1 AND m.outgoing = 1
            AND m.deleted = 0
            AND ((c.kind = ?4 AND mine.active = 1) OR (c.kind = ?5 AND ?6))
          LIMIT 1",
        rusqlite::params![
            file_id.as_slice(),
            peer.as_slice(),
            me.as_slice(),
            crate::data::conversation::KIND_GROUP,
            crate::data::conversation::KIND_DIRECT,
            paired,
        ],
        |_| Ok(()),
    )
    .is_ok();
    if ordinary {return true}
    if !crate::state::owns_stores(&c.db) {return false}
    let Ok(rows)=crate::data::media::private_file_rows_tx(&db,file_id) else{return false};
    rows.into_iter().any(|(conv,did,_)| db.query_row("SELECT EXISTS(SELECT 1 FROM messages m JOIN conversations c ON c.id=m.conversation_id JOIN conversation_members cm ON cm.conversation_id=c.id LEFT JOIN conversation_members mine ON mine.conversation_id=c.id AND mine.member_ipk=?4 WHERE m.conversation_id=?1 AND m.dispatch_id=?2 AND m.outgoing=1 AND m.deleted=0 AND cm.member_ipk=?3 AND cm.active=1 AND ((c.kind=?5 AND mine.active=1) OR (c.kind=?6 AND ?7)))",
        rusqlite::params![conv,did,peer,me,crate::data::conversation::KIND_GROUP,crate::data::conversation::KIND_DIRECT,paired],|r|r.get::<_,bool>(0)).unwrap_or(false))
}

pub(super) async fn serve_streams(c: &'static Core, link: crate::p2p::PeerLink, local: wire::Auth) {
    let mut streams = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = streams.join_next(), if !streams.is_empty() => {},
            accepted = link.accept_stream(), if streams.len() < crate::p2p::protocol::STREAMS_PER_LINK => {
                let Ok((mut s, mut r)) = accepted else { break };
                // Never queue work: a busy stream resets, and its caller retries within its budget.
                let Ok(slot) = c.transfers.serving.try_acquire() else {
                    let _ = s.reset(0u32.into());
                    let _ = r.stop(0u32.into());
                    continue;
                };
                let link = link.clone();
                let local = local.clone();
                streams.spawn(c.tasks.track_future(async move {
                    let _slot = slot;
                    if let Err(e) = serve_stream(c, &link, &local, s, r).await {
                        if e.kind == FailureKind::Authentication {
                            link.conn.close(0u32.into(), b"transfer authentication failed");
                        }
                        report_failure(e.kind);
                        log::debug!("transfer: serve ended: {e}");
                    }
                }));
            },
        }
    }
}

async fn serve_stream(
    c: &Core, link: &crate::p2p::PeerLink, local: &wire::Auth, s: quinn::SendStream,
    mut r: quinn::RecvStream,
) -> Result<(), Failure> {
    let mut s = TransferSend::new(s);
    let peer =
        bounded(CONTROL_TIMEOUT, auth::exchange_on(link, &mut s, &mut r, local)).await?;
    // Content is hash-checked, so only the serving side refuses a removed device.
    if crate::data::device::listed_tx(&c.db.identity().lock(), &peer) == Some(false) {
        return Err(Failure::storage(auth::AuthenticationFailed("the device was removed".into())));
    }
    serve_v2(c, link, local, &mut s, &mut r).await
}

pub(super) async fn v2_error(s: &mut TransferSend, code: v2::ErrorCode) -> Result<(), Failure> {
    bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Error(code))).await?;
    s.finish().map_err(|e| Failure::wire(e.into()))?;
    Ok(())
}

/// Each stream carries one Describe or Pull, with its own cancellation scope.
async fn serve_v2(
    c: &Core, link: &crate::p2p::PeerLink, local: &wire::Auth, s: &mut TransferSend,
    r: &mut quinn::RecvStream,
) -> Result<(), Failure> {
    let limits = bounded(CONTROL_TIMEOUT, v2::exchange_hello(s, r)).await?;
    let request = bounded(CONTROL_TIMEOUT, v2::read_frame_for(r, v2::ReadPhase::Request)).await?;
    expect_fin(r).await?;
    let (file_id, requested, grant) = match request {
        v2::Frame::Describe { file_id } => (file_id, None, None),
        v2::Frame::Pull { file_id, ranges } => (file_id, Some(ranges), None),
        v2::Frame::DescribeShared { file_id, grant } if limits.sharing => (file_id, None, Some(grant)),
        v2::Frame::PullShared { file_id, grant, ranges } if limits.sharing => (file_id, Some(ranges), Some(grant)),
        v2::Frame::DescribeShared { .. } | v2::Frame::PullShared { .. } => return v2_error(s, v2::ErrorCode::Unsupported).await,
        _ => return v2_error(s, v2::ErrorCode::InvalidRequest).await,
    };
    if grant.is_some() {
        let Some(scope) = sharing::serving_scope(c) else { return v2_error(s, v2::ErrorCode::Unavailable).await };
        let Ok(_slot) = c.transfers.helping.try_acquire() else { return v2_error(s, v2::ErrorCode::Busy).await };
        tokio::select! {
            biased;
            _ = scope.cancelled() => Err(Failure::new(FailureKind::Unavailable, anyhow::anyhow!("recipient uploads suspended"))),
            result = serve_v2_file(c, link, local, s, limits, file_id, requested, grant, Some(&scope)) => result,
        }
    } else {
        serve_v2_file(c, link, local, s, limits, file_id, requested, None, None).await
    }
}

fn can_serve(
    c: &Core, file_id: &[u8; 32], peer: &[u8; 32], me: &[u8; 32], grant: Option<&[u8; 32]>,
) -> bool {
    match grant {
        Some(id) => sharing::permitted(c, id, file_id, me, peer).is_some(),
        None => {
            if !offered_to(c,file_id,peer,me) { return false; }
            let ordinary = store::retention_get_tx(&c.db.transfers().lock(), file_id);
            ordinary.or_else(||crate::state::owns_stores(&c.db).then(||crate::private_files::available_retention(file_id).ok().flatten()).flatten())
                .is_some_and(|ret| ret.expires_at > now_secs())
        },
    }
}

/// Any complete copy here: ours as sender whatever its expiry, an unlocked private one, or one we pulled.
fn held(c: &Core, file_id: &[u8; 32]) -> Option<store::Retention> {
    // Apart, or the lock is still held for the other two, which take it too.
    let ordinary = store::retention_get_tx(&c.db.transfers().lock(), file_id);
    ordinary
        .or_else(|| crate::state::owns_stores(&c.db).then(|| crate::private_files::available_retention(file_id).ok().flatten()).flatten())
        .or_else(|| sharing::completed_copy(c, file_id))
}

async fn serve_v2_file(
    c: &Core, link: &crate::p2p::PeerLink, local: &wire::Auth, s: &mut TransferSend,
    limits: v2::Limits, file_id: [u8; 32], requested: Option<Vec<ranges::ChunkRange>>, grant: Option<[u8; 32]>,
    helper_cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<(), Failure> {
    if grant.is_none()
        && let Some(served) = super::stream::serve(c, &link.ipk, &local.ipk, s, limits, file_id, requested.clone()).await
    {
        return served;
    }
    // Our own listed devices may pull anything this one holds, received files included (8.4).
    let own = grant.is_none() && link.ipk == local.ipk;
    let allowed = || own || can_serve(c, &file_id, &link.ipk, &local.ipk, grant.as_ref());
    if helper_cancel.is_some_and(|t| t.is_cancelled()) || !allowed() {
        return v2_error(s, v2::ErrorCode::Unavailable).await;
    }
    let retained = if own {
        held(c, &file_id)
    } else if grant.is_some() {
        sharing::completed_copy(c, &file_id)
    } else {
        let ordinary=store::retention_get_tx(&c.db.transfers().lock(), &file_id);
        ordinary.or_else(||crate::state::owns_stores(&c.db).then(||crate::private_files::available_retention(&file_id).ok().flatten()).flatten())
    };
    let Some(retained) = retained else { return v2_error(s, v2::ErrorCode::Unavailable).await };
    let manifest: wire::Manifest = match postcard::from_bytes(&retained.manifest) {
        Ok(manifest) => manifest,
        Err(_) => return v2_error(s, v2::ErrorCode::Storage).await,
    };
    if manifest.file_id() != file_id
        || manifest.chunk_size == 0
        || manifest.chunk_size as usize > wire::CHUNK_SIZE
        || manifest.chunks.len() as u64 != manifest.total_size.div_ceil(manifest.chunk_size as u64)
        || manifest.total_size != retained.size
    {
        return v2_error(s, v2::ErrorCode::Storage).await;
    }
    let Some(requested) = requested else {
        bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Manifest(manifest))).await?;
        bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Complete { chunks_sent: 0 }))
            .await?;
        s.finish().map_err(|e| Failure::wire(e.into()))?;
        return Ok(());
    };
    let count = match v2::validate_ranges(&requested, &manifest, limits) {
        Ok(count) => count,
        Err(_) => return v2_error(s, v2::ErrorCode::InvalidRequest).await,
    };
    let activity = c.transfers.activity.start_serving(&c.db, file_id, link.ipk, &manifest)
        .map_err(Failure::storage)?;
    use std::io::{Read, Seek, SeekFrom};
    let mut file = match crate::private_files::StorageFile::open(&retained.path,false) {
        Ok(file) => file,
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e|e.kind() == std::io::ErrorKind::NotFound) => {
            return v2_error(s, v2::ErrorCode::Unavailable).await;
        },
        Err(_) => return v2_error(s, v2::ErrorCode::Storage).await,
    };
    for range in requested {
        for index in range.start..range.end {
            if helper_cancel.is_some_and(|t| t.is_cancelled()) || !allowed() {
                return v2_error(s, v2::ErrorCode::Unavailable).await;
            }
            let offset = index as u64 * manifest.chunk_size as u64;
            let len = (manifest.total_size - offset).min(manifest.chunk_size as u64) as usize;
            let mut bytes = vec![0; len];
            if file.seek(SeekFrom::Start(offset)).is_err() || file.read_exact(&mut bytes).is_err() {
                return v2_error(s, v2::ErrorCode::Storage).await;
            }
            // Detect an edited/truncated source before advertising bad data.
            if blake3::hash(&bytes).as_bytes() != &manifest.chunks[index as usize] {
                return v2_error(s, v2::ErrorCode::Storage).await;
            }
            bounded(CHUNK_DEADLINE, v2::write_frame(s, &v2::Frame::Chunk { index, bytes })).await?;
            activity.record(index, len).map_err(Failure::storage)?;
            diagnostics::sent_content(len as u64);
        }
    }
    bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Complete { chunks_sent: count }))
        .await?;
    s.finish().map_err(|e| Failure::wire(e.into()))?;
    bounded(CHUNK_DEADLINE, async {
        anyhow::ensure!(s.stopped().await?.is_none(), "recipient stopped the transfer");
        Ok(())
    }).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn asking_for_a_file_that_was_only_received_comes_back() {
        let scope = crate::test_support::ScopedCore::new();
        let core = scope.core;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            crate::state::SCOPED.set(Some(core));
            tx.send(held(core, &[7; 32]).is_none()).ok();
        });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the lookup never came back"));
    }
}
