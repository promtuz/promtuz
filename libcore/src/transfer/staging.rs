//! Composer staging: media prepared off-thread before it becomes a message. The registry lives in
//! memory, so unsent media never reaches `messages`.

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use media::MediaJob;
use media::MediaRequest;
use media::PreparedMedia;
use parking_lot::Mutex;

use crate::api::media::StagedImageRecord;
use crate::api::media::StagedVideoRecord;
use crate::chats::media::KIND_ATTACHMENT;
use crate::chats::media::KIND_IMAGE;
use crate::chats::media::MediaRow;
use crate::state::Core;
use crate::state::core;

pub const PREPARING: u8 = 0;
pub const READY: u8 = 1;
pub const FAILED: u8 = 2;

#[derive(Clone, Debug)]
pub struct Staged {
    pub id:      u64,
    /// `KIND_IMAGE` or `KIND_ATTACHMENT`.
    pub kind:    u8,
    pub state:   u8,
    pub mime:    String,
    pub name:    String,
    pub size:    u64,
    pub width:   u32,
    pub height:  u32,
    pub duration_ms: u32,
    /// AVIF bytes of an image.
    pub blob:    Option<Vec<u8>>,
    pub thumb:   Option<Vec<u8>>,
    pub file_id: Option<[u8; 32]>,
    pub error:   Option<String>,
    /// Bytes read so far while a file is prepared.
    pub progress: u64,
    privacy: Option<([u8;16],u64)>,
}

impl Staged {
    pub(crate) fn media_row(&self, group_id: Option<[u8; 16]>) -> Option<MediaRow> {
        if self.state != READY {
            return None;
        }
        Some(MediaRow {
            kind:     self.kind,
            group_id: group_id.map(|g| g.to_vec()),
            mime:     self.mime.clone(),
            name:     self.name.clone(),
            size:     self.size,
            width:    self.width,
            height:   self.height,
            blob:     self.blob.clone(),
            thumb:    self.thumb.clone(),
            file_id:  self.file_id.map(|f| f.to_vec()),
            duration_ms: self.duration_ms,
            sticker: None,
            hd: None,
        })
    }
}

#[derive(Default)]
pub(crate) struct Staging {
    items:   Mutex<HashMap<u64, Staged>>,
    last_id: AtomicU64,
    /// Files a direct send retained and has not yet named on its message row, once per send.
    sending: Mutex<Vec<[u8; 32]>>,
}

fn ring() {
    if let Some(events) = core().events.get() {
        events.on_db_changed(vec!["staging".to_string()]);
    }
}

pub fn list() -> Vec<Staged> {
    let mut v: Vec<Staged> = core().staging.items.lock().values().cloned().collect();
    v.sort_by_key(|s| s.id);
    v
}

/// A prepare job still running lands through [`finish`], which ignores a discarded id.
pub fn discard(id: u64) {
    let orphans = {
        let mut items = core().staging.items.lock();
        let gone = items.remove(&id);
        orphans_of(&items, gone.into_iter())
    };
    ring();
    release(&orphans);
}

/// Consulted by the message-side unlink: a chip or a send in flight can hold the same file as a
/// deleted message.
pub(crate) fn holds(c: &Core, file_id: &[u8; 32]) -> bool {
    c.staging.sending.lock().contains(file_id)
        || c.staging.items.lock().values().any(|s| s.file_id == Some(*file_id))
}

/// Files `gone` held that no remaining item holds. Retention is one row per content hash, so the
/// same document under two chips is one file.
fn orphans_of(items: &HashMap<u64, Staged>, gone: impl Iterator<Item = Staged>) -> Vec<[u8; 32]> {
    gone.filter_map(|s| s.file_id)
        .filter(|f| !items.values().any(|s| s.file_id == Some(*f)))
        .collect()
}

/// Unlinks what unsent items retained; a just-committed item keeps its file through its new
/// `message_media` row. Takes the messages lock only after the items lock is released.
fn release(fids: &[[u8; 32]]) {
    if !fids.is_empty() {
        crate::chats::media::unlink_orphaned(core(), &core().db.messages().lock(), fids);
    }
}

/// `false` when the item was discarded meanwhile, so the caller can release what it produced.
fn finish(id: u64, f: impl FnOnce(&mut Staged)) -> bool {
    let mut items = core().staging.items.lock();
    let Some(s) = items.get_mut(&id) else { return false };
    f(s);
    drop(items);
    ring();
    true
}

fn insert(s: Staged) -> u64 {
    let id = s.id;
    core().staging.items.lock().insert(id, s);
    ring();
    id
}

fn blank(kind: u8) -> Staged {
    Staged {
        id: core().staging.last_id.fetch_add(1, Ordering::Relaxed) + 1,
        kind,
        state: PREPARING,
        mime: String::new(),
        name: String::new(),
        size: 0,
        width: 0,
        height: 0,
        duration_ms: 0,
        blob: None,
        thumb: None,
        file_id: None,
        error: None,
        progress: 0,
        privacy:None,
    }
}

pub(crate) fn stage_image(job: &mut MediaJob, binding: Option<([u8;16],u64)>) -> Result<StagedImageRecord> {
    if !matches!(job.request(), MediaRequest::ChatImage { .. }) {
        bail!("Only chat images can be staged as message media.");
    }
    let PreparedMedia::Image(image) = job.run()? else {
        unreachable!("chat image request cannot prepare video")
    };
    let hd = matches!(job.request(), MediaRequest::ChatImage { hd_enabled: true }) && !image.animated;
    let (avif, width, height, animated) = (image.bytes.clone(), image.width, image.height, image.animated);
    let id = if hd { stage_hd_image(image, binding)? } else { stage_prepared_image(image, binding)? };
    Ok(StagedImageRecord { id, avif, width, height, animated })
}

pub(crate) fn stage_video(job: &mut MediaJob, binding: Option<([u8;16],u64)>) -> Result<StagedVideoRecord> {
    if !matches!(job.request(), MediaRequest::ChatVideo { .. }) {
        bail!("Only chat videos can be staged as video media.");
    }
    let PreparedMedia::Video(mut video) = job.run()? else {
        unreachable!("chat video request cannot prepare an image")
    };
    let poster = video.poster.bytes.clone();
    let id = stage_prepared_video(&mut video, binding)?;
    Ok(StagedVideoRecord { id, width: video.width, height: video.height, poster })
}

/// A media job has already normalized and validated this fresh AVIF. Staging
/// only takes ownership; it never reinterprets an original container.
pub fn stage_prepared_image(image: media::image::PreparedImage, binding: Option<([u8;16],u64)>) -> Result<u64> {
    let mut staged = blank(KIND_IMAGE);
    staged.mime = "image/avif".into();
    staged.size = image.bytes.len() as u64;
    staged.width = image.width;
    staged.height = image.height;
    staged.blob = Some(image.bytes);
    staged.state = READY;
    insert_bound(staged, binding)
}

/// An HD photo is too big to ride inside the message, so it goes peer to peer with a poster.
pub fn stage_hd_image(image: media::image::PreparedImage, binding: Option<([u8;16],u64)>) -> Result<u64> {
    use media::policy::POSTER;
    let size = image.bytes.len() as u64;
    let (path, manifest) = store::files::stage_reader(&mut std::io::Cursor::new(&image.bytes), size)?;
    let still = media::image::decode_avif_sdr(&image.bytes, POSTER.max_edge * 2)
        .and_then(|frame| media::image::encode_sdr_still(frame, POSTER));
    let mut staged = blank(KIND_ATTACHMENT);
    staged.mime = "image/avif".into(); staged.name = "photo.avif".into(); staged.size = size;
    staged.width = image.width; staged.height = image.height;
    staged.thumb = still.ok().map(|s| s.bytes); staged.file_id = Some(manifest.file_id());
    staged.state = READY;
    retain_staged(staged, path, manifest, binding)
}

/// Consume the anonymous codec output before its file descriptor is released.
pub fn stage_prepared_video(video: &mut media::video::PreparedVideo, binding: Option<([u8;16],u64)>) -> Result<u64> {
    let size = video.size()?;
    let (path, manifest) = store::files::stage_reader(&mut video.reader()?, size)?;
    let mut staged = blank(KIND_ATTACHMENT);
    staged.mime = "video/mp4".into(); staged.name = "video.mp4".into(); staged.size = size;
    staged.width = video.width; staged.height = video.height;
    staged.duration_ms = video.duration_ms;
    staged.thumb = Some(video.poster.bytes.clone()); staged.file_id = Some(manifest.file_id());
    staged.state = READY;
    retain_staged(staged, path, manifest, binding)
}

pub fn stage_raw_attachment(source_path: String, name: String, mime: String) -> Result<u64> {
    stage_attachment_with_thumb(source_path, name, mime, Vec::new(), 0, 0, 0)
}

fn stage_attachment_with_thumb(
    source_path: String, name: String, mime: String, thumb: Vec<u8>, width: u32, height: u32,
    duration_ms: u32,
) -> Result<u64> {
    let size = std::fs::metadata(&source_path)
        .map_err(|e| anyhow!("stat {source_path}: {e}"))?
        .len();

    let mut s = blank(KIND_ATTACHMENT);
    s.mime = mime;
    s.name = name;
    s.size = size;
    s.width = width;
    s.height = height;
    s.duration_ms = duration_ms;
    s.thumb = (!thumb.is_empty()).then_some(thumb);
    let id = insert(s);

    let path = source_path.clone();
    core().spawn_blocking(move || {
        match crate::transfer::prepare_send(&path, crate::chats::retention::secs(), |file_id| hold(id, file_id)) {
            Ok((file_id, _size)) => {
                let landed = finish(id, |s| {
                    s.file_id = Some(file_id);
                    s.state = READY;
                });
                // Discarded while the hash ran: the retention it just wrote is an orphan.
                if !landed {
                    let ghost = Staged { file_id: Some(file_id), ..blank(KIND_ATTACHMENT) };
                    let orphans = orphans_of(&core().staging.items.lock(), std::iter::once(ghost));
                    release(&orphans);
                }
            },
            Err(e) => {
                finish(id, |s| {
                    s.state = FAILED;
                    s.error = Some(e.to_string());
                });
            },
        }
    });
    Ok(id)
}

/// Names the chip's file before it is retained, so an unlink of the same content meanwhile keeps
/// the new copy.
fn hold(id: u64, file_id: [u8; 32]) {
    if let Some(s) = core().staging.items.lock().get_mut(&id) {
        s.file_id = Some(file_id);
    }
}

fn insert_bound(staged: Staged, binding: Option<([u8;16],u64)>) -> Result<u64> {
    let id = insert_bound_inner(staged,binding)?;
    ring();
    Ok(id)
}

fn insert_bound_inner(mut staged: Staged, binding: Option<([u8;16],u64)>) -> Result<u64> {
    // Hold the session read guard through publication. Locking either sees a bound item and
    // discards it, or wins first and prevents publication entirely.
    let sessions = core().db.sessions.read();
    if let Some((conv, generation)) = binding {
        anyhow::ensure!(generation == core().db.generation.load(Ordering::SeqCst)
            && sessions.contains_key(&conv), "Chat is locked");
    }
    staged.privacy = binding;
    let id = staged.id;
    core().staging.items.lock().insert(id, staged);
    drop(sessions);
    Ok(id)
}

fn retain_staged(staged: Staged, path: String, manifest: store::files::Manifest, binding: Option<([u8;16],u64)>) -> Result<u64> {
    let expires = common::utils::now_secs() + crate::chats::retention::secs();
    // The messages lock serializes composer ownership with deletion and storage collection.
    let messages = core().db.messages().lock();
    let id = match insert_bound_inner(staged, binding) {
        Ok(id) => id,
        Err(error) => { store::files::remove_temporary(&path); return Err(error) }
    };
    let result = put_retention(&path, &manifest, expires);
    drop(messages);
    ring();
    if let Err(error) = result { discard(id); store::files::remove_temporary(&path); return Err(error) }
    Ok(id)
}

fn put_retention(path: &str, manifest: &store::files::Manifest, expires: u64) -> Result<()> {
    let file = manifest.file_id();
    let transfers = core().db.transfers().lock();
    if let Some(old) = crate::transfer::store::retention_get_tx(&transfers, &file).filter(|old| store::files::present(&old.path)) {
        crate::transfer::store::retention_put_tx(&transfers, &file, &old.path, old.size,
            old.chunk_size, &old.manifest, old.expires_at.max(expires))?;
        if old.path != path { store::files::remove_temporary(path); }
    } else {
        crate::transfer::store::retention_put_tx(&transfers, &file, path, manifest.total_size,
            manifest.chunk_size, &postcard::to_allocvec(manifest)?, expires)?;
    }
    Ok(())
}

pub(crate) fn lock_private() {
    let ids=core().staging.items.lock().values().filter(|s|s.privacy.is_some()).map(|s|s.id).collect::<Vec<_>>();
    for id in ids {discard(id);}
}

/// `original` is a document URI the host can reopen; an ordinary chat then serves it in place.
/// A locked chat still copies, since its files stay encrypted at rest. The chip shows at once and
/// fills in off-thread.
pub(crate) fn stage_source_attachment(mut source:media::ports::SourceLease,name:String,mime:String,binding:Option<([u8;16],u64)>,original:Option<String>)->Result<u64> {
    let size=source.attachment_size()?;
    let mut staged=blank(KIND_ATTACHMENT);
    staged.mime=mime.clone();staged.name=name;staged.size=size;
    let id=insert_bound(staged,binding)?;
    core().spawn_blocking(move || {
        if let Err(error)=prepare_source(id,&mut source,size,&mime,binding,original.clone()) {
            if let Some(uri)=&original {store::files::remove_temporary(uri)}
            finish(id,|s|{s.state=FAILED;s.error=Some(error.to_string())});
        }
    });
    Ok(id)
}

fn prepare_source(id:u64,source:&mut media::ports::SourceLease,size:u64,mime:&str,binding:Option<([u8;16],u64)>,original:Option<String>)->Result<()> {
    use std::io::{self,Read,Seek};
    // A descriptor reads at disk speed; chunked reads through the host are the fallback.
    let file=source.file().and_then(|mut f|f.rewind().ok().map(|_|f));
    struct Reader<'a>{id:u64,source:&'a mut media::ports::SourceLease,file:Option<std::fs::File>,offset:u64,shown:u64,step:u64}
    impl Read for Reader<'_> {
        fn read(&mut self,out:&mut[u8])->io::Result<usize> {
            if out.is_empty(){return Ok(0)}
            self.source.ensure_live().map_err(io::Error::other)?;
            let n=if let Some(file)=&mut self.file {file.read(out)?} else {
                let bytes=self.source.read_chunk(self.offset,out.len().min(256*1024) as u32).map_err(io::Error::other)?;
                out[..bytes.len()].copy_from_slice(&bytes);bytes.len()
            };
            self.offset+=n as u64;
            if self.offset-self.shown>=self.step {
                self.shown=self.offset;let at=self.offset;
                if !finish(self.id,|s|s.progress=at) {return Err(io::Error::other("Removed from the composer"))}
            }
            Ok(n)
        }
    }
    let mut reader=Reader{id,source:&mut *source,file,offset:0,shown:0,step:(size/100).max(1<<20)};
    let (path,manifest)=match original {
        Some(uri) if binding.is_none() => {let manifest=store::files::hash_reader(&mut reader,size)?;(uri,manifest)},
        original => {
            if let Some(uri)=original {store::files::remove_temporary(&uri)}
            if binding.is_none() {store::files::stage_ordinary(&mut reader,size)?} else {store::files::stage_reader(&mut reader,size)?}
        },
    };
    // A poster lets a photo or video sent as a file show as media on the other side.
    let poster=attachment_poster(source,mime);
    let file=manifest.file_id();
    let expires=common::utils::now_secs()+crate::chats::retention::secs();
    // The messages lock serializes composer ownership with deletion and storage collection.
    let messages=core().db.messages().lock();
    let live={
        let sessions=core().db.sessions.read();
        let mut items=core().staging.items.lock();
        match items.get_mut(&id) {
            Some(s) if s.privacy.is_none_or(|(conv,generation)|generation==core().db.generation.load(Ordering::SeqCst)&&sessions.contains_key(&conv)) => {
                if let Some((poster,width,height,duration_ms))=poster {s.thumb=Some(poster);s.width=width;s.height=height;s.duration_ms=duration_ms;}
                s.file_id=Some(file);s.progress=size;s.state=READY;true
            },
            _ => false,
        }
    };
    if !live {drop(messages);store::files::remove_temporary(&path);return Ok(())}
    let result=put_retention(&path,&manifest,expires);
    drop(messages);
    if let Err(error)=result {
        store::files::remove_temporary(&path);
        finish(id,|s|{s.file_id=None;s.state=FAILED;s.error=Some(error.to_string())});
    } else {ring()}
    Ok(())
}

fn attachment_poster(source:&mut media::ports::SourceLease,mime:&str)->Option<(Vec<u8>,u32,u32,u32)> {
    use media::{policy::POSTER,ports::{ImageFrameRequestRecord,VideoFrameRequestRecord}};
    let edge=POSTER.max_edge*2;
    let (frame,width,height,duration_ms)=if mime.starts_with("video/") {
        let probe=source.inspect_video().ok()?;
        let frame=source.open_video_frame(VideoFrameRequestRecord{timestamp_us:0,max_edge:edge}).ok()?;
        (frame,probe.display_width.round() as u32,probe.display_height.round() as u32,(probe.duration_us/1000).min(u32::MAX as u64) as u32)
    } else if mime.starts_with("image/") {
        let frame=source.decode_image(ImageFrameRequestRecord{max_edge:edge}).ok()?;
        let (w,h)=source.inspect_image().map(|p|(p.width,p.height)).unwrap_or((frame.width,frame.height));
        (frame,w,h,0)
    } else {return None};
    if frame.rgba16 {return None}
    let still=media::image::encode_sdr_still(media::image::DecodedStill{rgba:frame.pixels,width:frame.width,height:frame.height},POSTER).ok()?;
    Some((still.bytes,width,height,duration_ms))
}

/// Items leave the buffer as they commit to the last chat, so a partial failure there does not
/// re-send what already went. The caption rides the first item and `reply_to` rides all of them.
pub async fn commit(
    conversation: [u8; 16], ids: Vec<u64>, caption: String, reply_to: Option<[u8; 16]>,
) -> Result<()> {
    commit_all(&[conversation], ids, caption, reply_to).map(|_| ())
}

/// Returns the chats that failed, so a retry goes only to them; items stay staged until every
/// chat has them. Fails outright only when no chat got anything.
pub fn commit_all(
    conversations: &[[u8; 16]], ids: Vec<u64>, caption: String, reply_to: Option<[u8; 16]>,
) -> Result<Vec<[u8; 16]>> {
    if ids.is_empty() {
        bail!("nothing staged");
    }
    let staged: Vec<Staged> = {
        let items = core().staging.items.lock();
        ids.iter()
            .map(|id| items.get(id).cloned().ok_or_else(|| anyhow!("staged item {id} is gone")))
            .collect::<Result<_>>()?
    };
    if let Some(s) = staged.iter().find(|s| s.state != READY) {
        bail!("staged item {} is not ready ({})", s.id, s.error.as_deref().unwrap_or("preparing"));
    }

    let mut access = Vec::new();
    for conversation in conversations {
        access.push(crate::locked::require_access(conversation)?);
        for item in &staged {
            if let Some((conv,generation))=item.privacy {
                anyhow::ensure!(conv==*conversation,"This media belongs to another chat");
                anyhow::ensure!(generation==core().db.generation.load(Ordering::SeqCst),"Chat is locked");
            }
        }
    }
    each_chat(conversations, |conversation, last| commit_to(conversation, &staged, &caption, reply_to, last))
}

/// Runs `send` for every chat, telling it whether it is the last with nothing failed before it.
pub(crate) fn each_chat(
    conversations: &[[u8; 16]], mut send: impl FnMut([u8; 16], bool) -> Result<()>,
) -> Result<Vec<[u8; 16]>> {
    let mut failed = Vec::new();
    let mut error = None;
    for (i, &conversation) in conversations.iter().enumerate() {
        if let Err(e) = send(conversation, i + 1 == conversations.len() && failed.is_empty()) {
            log::warn!("SEND: one chat failed: {e:#}");
            failed.push(conversation);
            error = Some(e);
        }
    }
    match error {
        Some(e) if failed.len() == conversations.len() => Err(e),
        _ => Ok(failed),
    }
}

fn commit_to(
    conversation: [u8; 16], staged: &[Staged], caption: &str, reply_to: Option<[u8; 16]>, last: bool,
) -> Result<()> {
    // A lone item gets no group id, so it renders as a single photo, not a one-member album.
    let group_id: Option<[u8; 16]> = (staged.len() > 1).then(rand::random);

    for (i, s) in staged.iter().enumerate() {
        let media = s.media_row(group_id).ok_or_else(|| anyhow!("staged item {} not ready", s.id))?;
        let cap = if i == 0 { caption } else { "" };
        let msg =
            crate::chats::media::save_outgoing_with_media(&conversation, cap, reply_to, &media)?;
        if last {
            discard(s.id);
        }
        let payload = crate::messaging::body::rebuild_pending_payload(&conversation, &msg)?;
        // The durable message owns it now; a network failure must not stop the rest of the album.
        core().spawn(async move {
            if let Err(e) = crate::messaging::send_prepared(conversation, &msg, payload).await {
                log::debug!("STAGING: message remains pending: {e}");
            }
        });
    }
    Ok(())
}

/// For a revise: leaves the item in the buffer for the caller to commit or discard.
pub fn body_of(id: u64, caption: String) -> Result<common::proto::mls_wire::Body> {
    use common::proto::mls_wire::Body;

    let items = core().staging.items.lock();
    let s = items.get(&id).ok_or_else(|| anyhow!("staged item {id} is gone"))?;
    if s.state != READY {
        bail!("staged item {id} is not ready");
    }
    Ok(match s.kind {
        KIND_IMAGE => Body::Image {
            caption,
            group_id: None,
            mime: s.mime.clone(),
            width: s.width,
            height: s.height,
            data: s.blob.clone().ok_or_else(|| anyhow!("ready image with no bytes"))?,
            hd: None,
        },
        KIND_ATTACHMENT => Body::Attachment {
            caption,
            group_id: None,
            mime: s.mime.clone(),
            name: s.name.clone(),
            size: s.size,
            thumb: s.thumb.clone().unwrap_or_default(),
            file_id: s.file_id.ok_or_else(|| anyhow!("ready attachment with no file_id"))?,
        },
        k => bail!("staged item {id} has unknown kind {k}"),
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::test_support::ScopedCore;

    #[test]
    fn a_partial_send_names_only_the_failed_chats_and_holds_the_items() {
        let mut lasts = Vec::new();
        let failed = each_chat(&[[1; 16], [2; 16], [3; 16]], |c, last| {
            lasts.push(last);
            if c == [2; 16] { bail!("no") } else { Ok(()) }
        }).unwrap();
        assert_eq!(failed, vec![[2; 16]]);
        assert_eq!(lasts, [false, false, false], "a failure keeps the items for the retry");
        assert!(each_chat(&[[1; 16]], |_, _| bail!("no")).is_err());
        assert_eq!(each_chat(&[[1; 16], [2; 16]], |_, _| Ok(())).unwrap(), Vec::<[u8; 16]>::new());
    }

    #[tokio::test]
    async fn stale_private_work_cannot_publish_after_lock_or_a_later_unlock() {
        let scope = ScopedCore::new(); let conv = [67;16];
        scope.core.db.messages().lock().execute("INSERT INTO conversations(id) VALUES(?1)",[conv]).unwrap();
        crate::locked::lock(&conv,"staging-code").unwrap(); crate::locked::unlock("staging-code").unwrap();
        let generation = scope.core.db.generation.load(Ordering::SeqCst);
        let image = || media::image::PreparedImage { bytes: b"private pixels".to_vec(), width:1,height:1,animated:false,animation_fallback:false };
        let id = stage_prepared_image(image(),Some((conv,generation))).unwrap();
        assert_eq!(list()[0].id,id);
        crate::api::privacy::lock_private_conversations(); assert!(list().is_empty());
        assert!(stage_prepared_image(image(),Some((conv,generation))).is_err());
        crate::locked::unlock("staging-code").unwrap();
        assert!(stage_prepared_image(image(),Some((conv,generation))).is_err()); assert!(list().is_empty());
    }

    #[test]
    fn documents_preserve_media_bytes_mime_and_shared_ownership() {
        let scoped = std::sync::Arc::new(std::sync::OnceLock::new());
        let threads = scoped.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .on_thread_start(move || { crate::state::set_scoped(Some(*threads.get().unwrap())); })
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let scope = ScopedCore::new();
        scoped.set(scope.core).ok().unwrap();
        let bytes = include_bytes!("../../testdata/media/animated-exif-xmp.avif");
        let mut ids = Vec::new();
        for (index, mime) in
            ["image/avif", "video/mp4", "application/octet-stream"].iter().enumerate()
        {
            let path = format!("{}/original-{index}", scope.core.db.files_dir("picked"));
            std::fs::write(&path, bytes).unwrap();
            ids.push(stage_raw_attachment(path, "original.avif".into(), (*mime).into()).unwrap());
        }
        scope.core.tasks.close();
        runtime.block_on(scope.core.tasks.wait());

        let staged = list();
        let file = staged[0].file_id.unwrap();
        let kept = crate::transfer::store::retention_get(&file).unwrap();
        let mut logical = Vec::new();
        std::io::Read::read_to_end(&mut store::files::StorageFile::open(&kept.path, false).unwrap(), &mut logical).unwrap();
        assert_eq!(logical, bytes);
        assert_ne!(std::fs::read(&kept.path).unwrap(), bytes);
        assert_eq!(store::files::Manifest::from_file(&kept.path).unwrap().file_id(), file);
        for (item, mime) in
            staged.iter().zip(["image/avif", "video/mp4", "application/octet-stream"])
        {
            assert_eq!((item.state, item.kind), (READY, KIND_ATTACHMENT));
            assert_eq!((item.mime.as_str(), item.name.as_str()), (mime, "original.avif"));
            assert_eq!(item.file_id, Some(file));
            assert!(item.blob.is_none() && item.thumb.is_none());
            discard(item.id);
            if item.id != *ids.last().unwrap() {
                assert!(Path::new(&kept.path).exists(), "another document still owns it");
            }
        }
        assert!(!Path::new(&kept.path).exists());
    }

    /// Retention is one row per content hash, so two chips from one document share a file.
    #[test]
    fn a_file_stays_held_while_any_chip_still_names_it() {
        let file = [9u8; 32];
        let chip = || Staged { file_id: Some(file), state: READY, ..blank(KIND_ATTACHMENT) };
        let (a, b) = (chip(), chip());
        let mut items = HashMap::from([(a.id, a.clone()), (b.id, b.clone())]);

        let gone = items.remove(&a.id);
        assert!(orphans_of(&items, gone.into_iter()).is_empty(), "the other chip still names it");
        let gone = items.remove(&b.id);
        assert_eq!(orphans_of(&items, gone.into_iter()), vec![file]);
    }

    /// A chip names its file before the copy is retained, so deleting the same content elsewhere
    /// in the meantime keeps the chip's copy, which only its own discard frees.
    #[tokio::test]
    async fn a_chip_holds_its_file_from_before_it_is_retained() {
        let scope = ScopedCore::new();
        let db = scope.core.db;
        let picked = format!("{}/picked.bin", db.files_dir("picked"));
        std::fs::write(&picked, [5u8; 2048]).unwrap();
        let id = insert(blank(KIND_ATTACHMENT));
        let (file_id, _) = crate::transfer::prepare_send(&picked, 60, |f| hold(id, f)).unwrap();
        let retained = || {
            let transfers = db.transfers().lock();
            crate::transfer::store::retention_get_tx(&transfers, &file_id).map(|r| r.path)
        };

        // A message with the same content is deleted before the chip lands.
        crate::chats::media::unlink_orphaned(scope.core, &db.messages().lock(), [file_id]);
        let kept = retained().expect("the chip keeps its retention");
        assert!(Path::new(&kept).exists());

        // Its copy is lost, and choosing the file again brings one back.
        std::fs::remove_file(&kept).unwrap();
        std::fs::write(&picked, [5u8; 2048]).unwrap();
        crate::transfer::prepare_send(&picked, 60, |_| {}).unwrap();
        let kept = retained().unwrap();
        assert!(Path::new(&kept).exists());
        discard(id);
        assert_eq!(retained(), None);
        assert!(!Path::new(&kept).exists());
    }
}
