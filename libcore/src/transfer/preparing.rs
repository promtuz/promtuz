//! Media sent before it is processed. The message is saved at once with a placeholder; the host
//! processes the source in the background and hands back a staged item that replaces it.

use anyhow::{anyhow, bail, Result};
use common::proto::media::{MediaAttempt, MediaPresentation, MediaUpdate, PreparingMedia};
use common::proto::mls_wire::AppPayload;
use rusqlite::OptionalExtension;

use crate::chats::media::MediaRow;
use crate::chats::media::KIND_ATTACHMENT;
use crate::chats::message::Message;
use crate::chats::message::STATUS_PENDING;
use crate::chats::message::STATUS_PREPARING;
use crate::state::Core;
use crate::state::core;

const QUALITY_HD: u8 = 1;
const QUALITY_ORIGINAL: u8 = 2;

pub struct Placeholder {
    pub mime: String,
    pub name: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
    pub thumb: Option<Vec<u8>>,
    /// Where to read it again after a restart; None keeps the job in memory only.
    pub source: Option<String>,
    pub quality: u8,
}

pub struct Job {
    pub conversation: [u8; 16],
    pub dispatch_id: [u8; 16],
    pub source: String,
    pub mime: String,
    pub name: String,
    pub quality: u8,
}

pub fn begin(
    conversation: [u8; 16], caption: &str, reply_to: Option<[u8; 16]>, group_id: Option<[u8; 16]>,
    p: Placeholder,
) -> Result<Message> {
    let row = MediaRow {
        kind: KIND_ATTACHMENT, group_id: group_id.map(|g| g.to_vec()), mime: p.mime.clone(),
        name: p.name.clone(), size: p.size, width: p.width, height: p.height,
        duration_ms: p.duration_ms, blob: None, thumb: p.thumb.clone(), file_id: None, sticker: None, hd: None,
    };
    let mut msg = crate::chats::media::save_outgoing_full(&conversation, caption, reply_to, Some(&row), None)?;
    msg.inner.status = STATUS_PREPARING;
    let did: [u8; 16] = msg.inner.dispatch_id.as_slice().try_into()?;
    let announcement = announcement(did, caption, reply_to, group_id, &p);
    if let Err(error) = save_job(&conversation, &did, &p, announcement.is_some()) {
        Message::hard_delete(&conversation, &did);
        return Err(error);
    }
    if let Some(update) = announcement {
        tell(conversation, AppPayload::Media(MediaUpdate::Preparing(update)));
    }
    Ok(msg)
}

fn save_job(conversation: &[u8; 16], did: &[u8; 16], p: &Placeholder, announced: bool) -> Result<()> {
    let mut db = core().db.messages().lock();
    let db = db.transaction()?;
    db.execute(
        "UPDATE messages SET status = ?1 WHERE conversation_id = ?2 AND dispatch_id = ?3",
        (STATUS_PREPARING, conversation.as_slice(), did.as_slice()),
    )?;
    // A locked chat's source names a private file, so its job can't outlive the process.
    let source = p.source.clone().filter(|_| !crate::locked::is_private_tx(&db, conversation).unwrap_or(true));
    db.execute(
        "INSERT OR REPLACE INTO send_jobs (conversation_id, dispatch_id, source, mime, name, quality, announced)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![conversation.as_slice(), did.as_slice(), source.unwrap_or_default(), p.mime, p.name, p.quality, announced],
    )?;
    Ok(db.commit()?)
}

/// Recipients show a video as preparing until its completion arrives. Only an encode is sure to
/// end as an MP4; an original keeps its own format.
fn announcement(
    target: [u8; 16], caption: &str, reply_to: Option<[u8; 16]>, group_id: Option<[u8; 16]>, p: &Placeholder,
) -> Option<PreparingMedia> {
    let fits = p.width > 0 && p.height > 0 && p.width <= 16_384 && p.height <= 16_384
        && u64::from(p.width) * u64::from(p.height) <= 32_000_000 && p.duration_ms > 0;
    let thumb = p.thumb.clone().unwrap_or_default();
    // The encoded size, which lets recipients estimate how big it will be.
    let (width, height) = if fits { crate::media::video::output_size(p.width, p.height, p.quality == QUALITY_HD) } else { (0, 0) };
    (p.mime.starts_with("video/") && p.quality != QUALITY_ORIGINAL && fits && thumb.len() <= 32 * 1024).then(|| PreparingMedia {
        target,
        attempt: MediaAttempt { generation: 0, id: target },
        reply_to,
        caption: caption.into(),
        group_id,
        mime: "video/mp4".into(),
        // Receivers mark any other video name as sent untouched.
        name: "video.mp4".into(),
        presentation: MediaPresentation { width, height, duration_ms: p.duration_ms },
        thumb,
    })
}

fn tell(conversation: [u8; 16], payload: AppPayload) {
    core().spawn(async move {
        if let Err(e) = crate::messaging::send_control(conversation, payload).await {
            log::debug!("PREPARING: control not sent: {e}");
        }
    });
}

fn announced(conversation: &[u8; 16], dispatch_id: &[u8; 16]) -> bool {
    core().db.messages().lock().query_row(
        "SELECT announced FROM send_jobs WHERE conversation_id = ?1 AND dispatch_id = ?2",
        (conversation.as_slice(), dispatch_id.as_slice()), |r| r.get(0),
    ).unwrap_or(false)
}

/// Swaps the placeholder for the staged item and dispatches. False when the message was cancelled
/// or deleted meanwhile; the staged item is discarded either way.
pub fn finish(conversation: [u8; 16], dispatch_id: [u8; 16], staged_id: u64) -> Result<bool> {
    let mime = crate::transfer::staging::list().into_iter().find(|s| s.id == staged_id).map(|s| s.mime);
    if announced(&conversation, &dispatch_id) && mime.is_some_and(|m| m != "video/mp4") {
        crate::transfer::staging::discard(staged_id);
        fail(conversation, dispatch_id, "This video couldn't be compressed");
        return Ok(false);
    }
    let done = swap(conversation, dispatch_id, staged_id);
    crate::transfer::staging::discard(staged_id);
    let Some(msg) = done? else { return Ok(false) };
    let payload = crate::messaging::body::rebuild_pending_payload(&conversation, &msg)?;
    core().spawn(async move {
        if let Err(e) = crate::messaging::send_prepared(conversation, &msg, payload).await {
            log::debug!("PREPARING: message remains pending: {e}");
        }
    });
    Ok(true)
}

fn swap(conversation: [u8; 16], dispatch_id: [u8; 16], staged_id: u64) -> Result<Option<Message>> {
    let _access = crate::locked::require_access(&conversation)?;
    let staged = crate::transfer::staging::list().into_iter().find(|s| s.id == staged_id)
        .ok_or_else(|| anyhow!("staged item {staged_id} is gone"))?;
    let mut db = core().db.messages().lock();
    let tx = db.transaction()?;
    let group_id: Option<Vec<u8>> = match tx.query_row(
        "SELECT mm.group_id FROM messages m JOIN message_media mm
           ON mm.conversation_id = m.conversation_id AND mm.dispatch_id = m.dispatch_id
         WHERE m.conversation_id = ?1 AND m.dispatch_id = ?2 AND m.status = ?3 AND m.deleted = 0",
        (conversation.as_slice(), dispatch_id.as_slice(), STATUS_PREPARING), |r| r.get(0),
    ).optional()? {
        Some(g) => g,
        None => return Ok(None),
    };
    let row = staged.media_row(group_id.as_deref().and_then(|g| g.try_into().ok()))
        .ok_or_else(|| anyhow!("staged item {staged_id} is not ready"))?;
    let old = crate::chats::media::drop_row_tx(&tx, &conversation, &dispatch_id)?;
    crate::chats::media::save_tx(&tx, &conversation, &dispatch_id, &row)?;
    // Others first see it when it goes out, so ours takes that time too. An announced video
    // already reached them and keeps its time.
    tx.execute(
        "UPDATE messages SET status = ?1,
           timestamp = CASE WHEN COALESCE((SELECT announced FROM send_jobs
                                           WHERE conversation_id = ?2 AND dispatch_id = ?3), 0)
                            THEN timestamp ELSE ?4 END
         WHERE conversation_id = ?2 AND dispatch_id = ?3",
        (STATUS_PENDING, conversation.as_slice(), dispatch_id.as_slice(), common::utils::now_secs()),
    )?;
    tx.execute("DELETE FROM send_jobs WHERE conversation_id = ?1 AND dispatch_id = ?2",
        (conversation.as_slice(), dispatch_id.as_slice()))?;
    let msg = tx.query_row(
        "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
        (conversation.as_slice(), dispatch_id.as_slice()), crate::db::messages::MessageRow::from_row,
    )?;
    tx.commit()?;
    crate::chats::media::unlink_orphaned(core(), &db, old.as_slice());
    if crate::locked::is_private_tx(&db, &conversation)? { crate::locked::files::cleanup_plaintext_tx(&db)?; }
    else { for file in crate::chats::media::row_file_ids(&row) { crate::locked::files::publish_ordinary(&file)?; } }
    Ok(Some(Message { inner: msg }))
}

/// Nothing was dispatched, so cancelling removes the message for good.
pub fn cancel(conversation: [u8; 16], dispatch_id: [u8; 16]) -> Result<()> {
    let _access = crate::locked::require_access(&conversation)?;
    let preparing: bool = core().db.messages().lock().query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND status = ?3)",
        (conversation.as_slice(), dispatch_id.as_slice(), STATUS_PREPARING), |r| r.get(0),
    )?;
    if !preparing { bail!("this message is already on its way") }
    let told = announced(&conversation, &dispatch_id);
    drop_job(core(), &conversation, &dispatch_id);
    Message::hard_delete(&conversation, &dispatch_id);
    if told { tell(conversation, AppPayload::Delete { target: dispatch_id }); }
    Ok(())
}

pub fn fail(conversation: [u8; 16], dispatch_id: [u8; 16], reason: &str) {
    let db = core().db.messages().lock();
    let failed = db.execute(
        "UPDATE messages SET status = ?1 WHERE conversation_id = ?2 AND dispatch_id = ?3 AND status = ?4",
        (crate::chats::message::STATUS_FAILED, conversation.as_slice(), dispatch_id.as_slice(), STATUS_PREPARING),
    ).unwrap_or(0);
    // Only the announcement reached anyone, so its receipts must not mark this delivered.
    if failed > 0 {
        let _ = db.execute(
            "DELETE FROM message_recipients WHERE message_id = (SELECT id FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2)",
            (conversation.as_slice(), dispatch_id.as_slice()),
        );
    }
    drop(db);
    if failed > 0 && announced(&conversation, &dispatch_id) {
        tell(conversation, AppPayload::Delete { target: dispatch_id });
    }
    if failed > 0 {
        log::warn!("PREPARING: {} failed: {reason}", hex::encode(&dispatch_id[..4]));
        use crate::events::Emittable;
        if let Ok(Some(id)) = id_of(&conversation, &dispatch_id) {
            crate::events::messaging::MessageEv::Failed { id, conversation, reason: reason.into() }.emit();
        }
    }
    drop_job(core(), &conversation, &dispatch_id);
}

fn id_of(conversation: &[u8; 16], dispatch_id: &[u8; 16]) -> Result<Option<crate::db::ulid::ULID>> {
    Ok(core().db.messages().lock().query_row(
        "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
        (conversation.as_slice(), dispatch_id.as_slice()), crate::db::messages::MessageRow::from_row,
    ).optional()?.map(|r| r.id))
}

fn drop_job(c: &Core, conversation: &[u8; 16], dispatch_id: &[u8; 16]) {
    let _ = c.db.messages().lock().execute(
        "DELETE FROM send_jobs WHERE conversation_id = ?1 AND dispatch_id = ?2",
        (conversation.as_slice(), dispatch_id.as_slice()),
    );
}

/// Jobs to resume. A preparing message with no source (a locked chat's, or one whose row was lost)
/// can't be finished, so it fails here instead of spinning forever.
pub fn resumable() -> Vec<Job> {
    let rows: Vec<([u8; 16], [u8; 16], Option<Job>)> = {
        let db = core().db.messages().lock();
        let mut stmt = match db.prepare(
            "SELECT m.conversation_id, m.dispatch_id, j.source, j.mime, j.name, j.quality FROM messages m
             LEFT JOIN send_jobs j ON j.conversation_id = m.conversation_id AND j.dispatch_id = m.dispatch_id
             WHERE m.outgoing = 1 AND m.status = ?1 AND m.deleted = 0 ORDER BY m.id ASC",
        ) { Ok(s) => s, Err(_) => return Vec::new() };
        stmt.query_map([STATUS_PREPARING], |r| {
            let conv: Vec<u8> = r.get(0)?;
            let did: Vec<u8> = r.get(1)?;
            let source: Option<String> = r.get(2)?;
            Ok((conv, did, source, r.get(3).unwrap_or_default(), r.get(4).unwrap_or_default(), r.get(5).unwrap_or(0)))
        }).map(|it| it.filter_map(|r| r.ok())
            .filter_map(|(c, d, source, mime, name, quality)| {
                let (conversation, dispatch_id) = (c.try_into().ok()?, d.try_into().ok()?);
                let job = source.filter(|s: &String| !s.is_empty()).map(|source| Job { conversation, dispatch_id, source, mime, name, quality });
                Some((conversation, dispatch_id, job))
            }).collect())
          .unwrap_or_default()
    };
    let mut jobs = Vec::new();
    for (conversation, dispatch_id, job) in rows {
        let Ok(_access) = crate::locked::require_access(&conversation) else { continue };
        match job {
            Some(job) => jobs.push(job),
            None => fail(conversation, dispatch_id, "The app closed before this was ready"),
        }
    }
    jobs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedCore;

    fn placeholder(source: Option<&str>) -> Placeholder {
        Placeholder { mime: "video/mp4".into(), name: "clip.mp4".into(), size: 10, width: 4, height: 3,
            duration_ms: 1000, thumb: None, source: source.map(Into::into), quality: 1 }
    }

    fn status(conv: &[u8; 16], did: &[u8]) -> Option<u8> {
        core().db.messages().lock().query_row("SELECT status FROM messages WHERE conversation_id=?1 AND dispatch_id=?2",
            (conv.as_slice(), did), |r| r.get(0)).optional().unwrap()
    }

    #[tokio::test]
    async fn a_job_survives_restart_finishes_once_and_a_cancel_after_finish_is_refused() {
        let _scope = ScopedCore::new(); let conv = [71; 16];
        core().db.messages().lock().execute("INSERT INTO conversations(id) VALUES(?1)", [conv]).unwrap();
        let msg = begin(conv, "hi", None, None, placeholder(Some("content://x/1"))).unwrap();
        let did: [u8; 16] = msg.inner.dispatch_id.as_slice().try_into().unwrap();
        assert_eq!(status(&conv, &did), Some(STATUS_PREPARING));
        assert!(Message::pending_outgoing().is_empty(), "a preparing message is not retried as pending");

        let jobs = resumable();
        assert_eq!(jobs.len(), 1);
        assert_eq!((jobs[0].source.as_str(), jobs[0].quality), ("content://x/1", 1));

        let image = crate::media::image::PreparedImage { bytes: b"pixels".to_vec(), width: 4, height: 3, animated: false, animation_fallback: false };
        let staged = crate::transfer::staging::stage_prepared_image(image, None).unwrap();
        let rest = swap(conv, did, staged).unwrap();
        assert!(rest.is_some());
        crate::transfer::staging::discard(staged);
        assert_eq!(status(&conv, &did), Some(STATUS_PENDING));
        assert!(resumable().is_empty(), "the job row goes with the swap");
        assert_eq!(crate::chats::media::get(&conv, &did).unwrap().unwrap().kind, crate::chats::media::KIND_IMAGE);
        assert!(cancel(conv, did).is_err(), "a dispatched message can't be cancelled silently");
    }

    #[tokio::test]
    async fn a_cancelled_or_jobless_message_never_finishes() {
        let _scope = ScopedCore::new(); let conv = [72; 16];
        core().db.messages().lock().execute("INSERT INTO conversations(id) VALUES(?1)", [conv]).unwrap();
        let msg = begin(conv, "", None, None, placeholder(Some("content://x/2"))).unwrap();
        let did: [u8; 16] = msg.inner.dispatch_id.as_slice().try_into().unwrap();
        cancel(conv, did).unwrap();
        assert_eq!(status(&conv, &did), None);
        let image = crate::media::image::PreparedImage { bytes: b"p".to_vec(), width: 1, height: 1, animated: false, animation_fallback: false };
        let staged = crate::transfer::staging::stage_prepared_image(image, None).unwrap();
        assert!(!finish(conv, did, staged).unwrap(), "finishing a cancelled message does nothing");
        assert!(crate::transfer::staging::list().is_empty(), "and its staged item is released");

        let msg = begin(conv, "", None, None, placeholder(None)).unwrap();
        let did: [u8; 16] = msg.inner.dispatch_id.as_slice().try_into().unwrap();
        assert!(resumable().is_empty());
        assert_eq!(status(&conv, &did), Some(crate::chats::message::STATUS_FAILED));
    }
}
