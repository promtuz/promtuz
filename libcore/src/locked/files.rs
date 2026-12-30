use std::{fs::File, io::{self, Read, Seek, SeekFrom, Write}};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension};
use zeroize::Zeroizing;
use store::files::{Access, BLOCK, CHUNK_SIZE, Details, MAGIC, Manifest, StorageFile, create, is_document, remove_temporary, temporary};
use super::random;
use crate::state::core;

pub(crate) fn protect_tx(conn: &Connection, conversation: &[u8;16], file: &[u8;32]) -> Result<()> {
    if conn.query_row("SELECT EXISTS(SELECT 1 FROM private_files WHERE conversation_id=?1 AND file_id=?2)",
        (conversation.as_slice(), file.as_slice()), |r| r.get::<_,bool>(0))? { return Ok(()) }
    let retained = crate::transfer::store::retention_get(file);
    // A completed private copy may be the only remaining authoritative local source. Select
    // an unlocked owner explicitly; never treat its ciphertext as ordinary source bytes.
    let retained = if retained.is_some() { retained } else {
        let owners: Vec<[u8;16]> = store::all(conn,
            "SELECT conversation_id FROM private_files WHERE file_id=?1 AND complete=1", [file], |r| r.get(0))?;
        let mut found = None;
        for owner in owners {
            if core().db.sessions.read().contains_key(&owner) {
                found = retention_tx(conn,&owner,file)?;
                if found.is_some() { break; }
            }
        }
        found
    };
    let partial = crate::transfer::store::partial_get(file);
    let source = retained.as_ref().map(|r|r.path.as_str()).or_else(||partial.as_ref().map(|p|p.path.as_str()));
    let Some(source) = source else { return Ok(()) }; // A remote-only offer has no local bytes yet.
    let document = if is_document(source) { match StorageFile::open(source,false) { Ok(file)=>Some(file), Err(_)=>return Ok(()) } }
        else if std::path::Path::new(source).exists() { None } else { return Ok(()) };
    let (size,manifest,expires)=match retained { Some(ref r)=>(r.size,r.manifest.clone(),r.expires_at), None=> {let p=partial.as_ref().unwrap();(p.total,p.manifest.clone().unwrap_or_default(),u64::MAX)} };
    let protected_source:Option<([u8;16],Vec<u8>)>=conn.query_row("SELECT conversation_id,details FROM private_files WHERE path=?1",[source],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    let source_key=if let Some((owner,sealed))=protected_source {
        let Ok(plain)=store::vault::open_bytes(&owner,&sealed) else{return Ok(())};
        let plain = Zeroizing::new(plain);
        let details:Details=postcard::from_bytes(&plain)?;Some(Zeroizing::new(details.key))
    }else{None};
    let path=format!("{}/{}.private",core().db.files_dir("private-files"),hex::encode(random::<24>()));
    let key=Zeroizing::new(random::<32>());
    let result=(|| {
        // The old file remains immutable until its new encrypted copy and key record are durable.
        let mut source = if let Some(document)=document { document } else if let Some(source_key)=source_key {
            StorageFile {file:File::open(source)?,path:source.into(),access:Access::Temporary(source_key),position:0,size}
        }else if let Some(temp)=temporary().lock().get(source) {
            StorageFile { file:File::open(source)?,path:source.into(),access:Access::Temporary(Zeroizing::new(*temp.key)),position:0,size:temp.size }
        } else {
            // Existing private copies are never opened here: they are selected explicitly by chat.
            StorageFile::ordinary(File::open(source)?, false, core().db.file_key())?
        };
        let mut output=create(&path,&key,size)?;
        let expected=postcard::from_bytes::<Manifest>(&manifest).ok();
        let incomplete=retained.is_none() && partial.as_ref().is_some_and(|p|!p.is_complete());
        if let Some(expected) = &expected { ensure!(expected.file_id() == *file && expected.total_size == size
            && expected.chunk_size > 0 && expected.chunk_size as usize <= CHUNK_SIZE,
            "Invalid stored media manifest"); }
        let chunk_size = expected.as_ref().map(|m| m.chunk_size as usize).unwrap_or(CHUNK_SIZE);
        let mut bytes=Zeroizing::new(vec![0;chunk_size]); let mut offset=0;
        while offset<size {
            let n=(size-offset).min(bytes.len() as u64) as usize;
            let read=source.read_exact(&mut bytes[..n]);
            // Incomplete incoming files have holes; only verified ranges are reused after reopening.
            if let Err(error)=read {
                if !incomplete || !matches!(error.kind(),io::ErrorKind::UnexpectedEof|io::ErrorKind::InvalidData) {return Err(error.into())}
                offset+=n as u64;source.seek(SeekFrom::Start(offset))?;output.seek(SeekFrom::Start(offset))?;continue
            }
            if !incomplete && let Some(expected)=&expected {
                ensure!(expected.chunks.get((offset/chunk_size as u64) as usize)==Some(blake3::hash(&bytes[..n]).as_bytes()),"Media changed during private conversion");
            }
            output.write_all(&bytes[..n])?;offset+=n as u64;
        }
        output.sync_data()?;
        let details=Details{key:*key,size,manifest,expires_at:expires};
        let plain = Zeroizing::new(postcard::to_allocvec(&details)?);
        let sealed=store::vault::seal_bytes_tx(conn,conversation,&plain)?;
        conn.execute("INSERT INTO private_files(conversation_id,file_id,path,details,complete) VALUES(?1,?2,?3,?4,?5)",
            (conversation.as_slice(),file.as_slice(),&path,sealed,!incomplete))?;
        Ok(())
    })();
    if result.is_err() { let _=std::fs::remove_file(&path); } result
}

pub(crate) fn retention_tx(conn:&Connection,conversation:&[u8;16],file:&[u8;32])->Result<Option<crate::transfer::store::Retention>> {
    let row:Option<(String,Vec<u8>)>=conn.query_row("SELECT path,details FROM private_files WHERE conversation_id=?1 AND file_id=?2",(conversation.as_slice(),file.as_slice()),|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((path,sealed))=row else{return Ok(None)};
    let plain = Zeroizing::new(store::vault::open_bytes(conversation,&sealed)?);
    let details:Details=postcard::from_bytes(&plain)?;
    let chunk_size=postcard::from_bytes::<Manifest>(&details.manifest).map(|m|m.chunk_size).unwrap_or(CHUNK_SIZE as u32);
    Ok(Some(crate::transfer::store::Retention{path,size:details.size,chunk_size,manifest:details.manifest.clone(),expires_at:details.expires_at}))
}

pub(crate) fn clear_conversation_tx(conn:&Connection,conversation:&[u8;16])->Result<Vec<String>> {
    let paths=store::all(conn,"SELECT path FROM private_files WHERE conversation_id=?1",[conversation],|r|r.get(0))?;
    conn.execute("DELETE FROM private_files WHERE conversation_id=?1",[conversation])?;
    conn.execute("DELETE FROM private_file_refs WHERE conversation_id=?1",[conversation])?;Ok(paths)
}

/// Called after publication and on startup to finish an interrupted conversion. Ordinary shared
/// ownership is authoritative; private references never keep an ordinary plaintext copy alive.
pub(crate) fn cleanup_plaintext_tx(conn:&Connection)->Result<()> {
    let files:Vec<([u8;16],[u8;32],String)>=store::all(conn,"SELECT conversation_id,file_id,path FROM private_files",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    for (conv,file,path) in files {
        let owned:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM private_file_refs WHERE conversation_id=?1 AND file_id=?2)",(conv.as_slice(),file.as_slice()),|r|r.get(0))?;
        if !owned {
            conn.execute("DELETE FROM private_files WHERE conversation_id=?1 AND file_id=?2",(conv.as_slice(),file.as_slice()))?;
            let _=std::fs::remove_file(&path);continue
        }
        if crate::transfer::staging::holds(core(),&file) {continue}
        let ordinary:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM message_media WHERE file_id=?1) OR EXISTS(SELECT 1 FROM message_media_renditions WHERE file_id=?1)",[file],|r|r.get(0))?;
        if !ordinary {
            let transfers=core().db.transfers().lock();
            // Stop old writers before retiring their ordinary path. Rechecking the bitmap after
            // reopening keeps every verified range, including interrupted downloads.
            crate::transfer::store::cancel_file(core(),&file);
            if let Some(partial)=crate::transfer::store::partial_get_tx(&transfers,&file) && partial.path != path {
                transfers.execute("UPDATE partials SET path=?2 WHERE file_id=?1",(file.as_slice(),&path))?;
                if !conn.query_row("SELECT EXISTS(SELECT 1 FROM private_files WHERE path=?1)",[&partial.path],|r|r.get::<_,bool>(0))? {let _=std::fs::remove_file(partial.path);}
            }
            if let Some(ret)=crate::transfer::store::retention_get_tx(&transfers,&file) {
                transfers.execute("DELETE FROM retention WHERE file_id=?1",[file])?;
                if !conn.query_row("SELECT EXISTS(SELECT 1 FROM private_files WHERE path=?1)",[&ret.path],|r|r.get::<_,bool>(0))? {remove_temporary(&ret.path);}
            }
        }
    }
    Ok(())
}

/// Copies a chat's private files to ordinary storage before its lock is removed, and returns the
/// encrypted paths to delete once the removal commits. Until then startup cleanup drops the copies.
pub(crate) fn publish_conversation(conversation:&[u8;16])->Result<Vec<String>> {
    let rows:Vec<([u8;32],String,Vec<u8>)>=store::all(&core().db.messages().lock(),
        "SELECT file_id,path,details FROM private_files WHERE conversation_id=?1",[conversation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let mut paths=Vec::new();
    for (file,path,sealed) in rows {
        paths.push(path.clone());
        let transfers=core().db.transfers();
        transfers.lock().execute("DELETE FROM partials WHERE path=?1",[&path])?;
        if crate::transfer::store::retention_get(&file).is_some_and(|r|r.path!=path && !is_private_path(&r.path).unwrap_or(true)) {continue}
        let plain=Zeroizing::new(store::vault::open_bytes(conversation,&sealed)?);
        let details:Details=postcard::from_bytes(&plain)?;
        let chunk_size=postcard::from_bytes::<Manifest>(&details.manifest).map(|m|m.chunk_size).unwrap_or(CHUNK_SIZE as u32);
        let mut source=StorageFile::open(&path,false)?;
        let target=format!("{}/{}.src",core().db.files_dir("transfers"),hex::encode(file));
        publish(&mut source,&target)?;
        crate::transfer::store::retention_put_tx(&transfers.lock(),&file,&target,details.size,chunk_size,&details.manifest,details.expires_at)?;
    }
    Ok(paths)
}

/// Commits ordinary composer bytes to ordinary storage; private commits use protect_tx instead.
pub(crate) fn publish_ordinary(file:&[u8;32])->Result<()> {
    let Some(ret)=crate::transfer::store::retention_get(file) else{return Ok(())};
    if !temporary().lock().contains_key(&ret.path) {return Ok(())}
    let mut source=StorageFile::open(&ret.path,false)?;
    let path=format!("{}/{}.src",core().db.files_dir("transfers"),hex::encode(file));
    publish(&mut source,&path)?;
    crate::transfer::store::retention_put_tx(&core().db.transfers().lock(),file,&path,ret.size,ret.chunk_size,&ret.manifest,ret.expires_at)?;
    remove_temporary(&ret.path);
    Ok(())
}

fn publish(source: &mut StorageFile, target: &str) -> Result<()> {
    let candidate = format!("{target}.{}", hex::encode(random::<8>()));
    let result = (|| {
        let mut out = StorageFile::open(&candidate, true)?;
        // Whole blocks, or each one would be sealed again for every small write into it.
        let mut blocks = io::BufWriter::with_capacity(BLOCK, &mut out);
        io::copy(source, &mut blocks)?;
        blocks.flush()?;
        drop(blocks);
        out.sync_data()?;
        Ok(std::fs::rename(&candidate, target)?)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&candidate); }
    result
}

/// Selects a code-bound target before the first incoming chunk can be written.
pub(crate) fn download_path(db:&store::Stores,file:&[u8;32],manifest:&Manifest)->Result<Option<String>> {
    if !crate::state::owns_stores(db) {return Ok(None)}
    let conn=core().db.messages().lock();
    let ordinary:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM message_media WHERE file_id=?1) OR EXISTS(SELECT 1 FROM message_media_renditions WHERE file_id=?1)",[file],|r|r.get(0))?;
    if ordinary{return Ok(None)}
    let rows=crate::chats::media::private_file_rows_tx(&conn,file)?;
    let Some((conv,_,_))=rows.first() else {
        let known:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM private_files WHERE file_id=?1)",[file],|r|r.get(0))?;
        ensure!(!known,"Chat is locked"); return Ok(None)
    };
    if let Some(ret)=retention_tx(&conn,conv,file)? {
        // The manifest is authenticated by the message offer and validated by the receiver.
        ensure!(ret.size==manifest.total_size,"Private media size changed");
        let mut head=[0;8];
        match File::open(&ret.path).and_then(|mut f|f.read_exact(&mut head)) {
            Ok(()) if &head==MAGIC => return Ok(Some(ret.path)),
            Err(e) if !matches!(e.kind(),io::ErrorKind::NotFound|io::ErrorKind::UnexpectedEof) => return Err(e.into()),
            _ => {},
        }
        // Lost or damaged: writing on at that path would make an ordinary file of it.
        conn.execute("DELETE FROM private_files WHERE conversation_id=?1 AND file_id=?2",(conv.as_slice(),file.as_slice()))?;
        let _=std::fs::remove_file(&ret.path);
    }
    let path=format!("{}/{}.private",core().db.files_dir("private-files"),hex::encode(random::<24>()));
    let key=Zeroizing::new(random::<32>());let output=create(&path,&key,manifest.total_size)?;output.sync_data()?;
    let details=Details{key:*key,size:manifest.total_size,manifest:postcard::to_allocvec(manifest)?,expires_at:u64::MAX};
    let result=(|| {
        let plain = Zeroizing::new(postcard::to_allocvec(&details)?);
        let sealed=store::vault::seal_bytes_tx(&conn,conv,&plain)?;
        conn.execute("INSERT INTO private_files(conversation_id,file_id,path,details) VALUES(?1,?2,?3,?4)",(conv.as_slice(),file.as_slice(),&path,sealed))?;
        Ok(Some(path.clone()))
    })();
    if result.is_err(){let _=std::fs::remove_file(path);}result
}

pub(crate) fn available_retention(file:&[u8;32])->Result<Option<crate::transfer::store::Retention>> {
    let conn=core().db.messages().lock();
    for (conv,_,_) in crate::chats::media::private_file_rows_tx(&conn,file)? {
        protect_tx(&conn,&conv,file)?;
        if complete_tx(&conn,&conv,file)? && let Some(ret)=retention_tx(&conn,&conv,file)? {return Ok(Some(ret))}
    }
    Ok(None)
}

pub(crate) fn is_private_path(path:&str)->Result<bool> {
    Ok(core().db.messages().lock().query_row("SELECT EXISTS(SELECT 1 FROM private_files WHERE path=?1)",[path],|r|r.get(0))?)
}


pub(crate) fn complete_tx(conn:&Connection,conv:&[u8;16],file:&[u8;32])->Result<bool> {
    Ok(conn.query_row("SELECT complete FROM private_files WHERE conversation_id=?1 AND file_id=?2",(conv.as_slice(),file.as_slice()),|r|r.get(0)).optional()?.unwrap_or(false))
}
pub(crate) fn mark_complete(path:&str)->Result<()> {
    let conn=core().db.messages().lock();
    conn.execute("UPDATE private_files SET complete=1 WHERE path=?1",[path])?;
    let file: Option<[u8;32]> = conn.query_row("SELECT file_id FROM private_files WHERE path=?1",[path],|r|r.get(0)).optional()?;
    if let Some(file) = file {
        let owners: Vec<[u8;16]> = store::all(&conn,"SELECT DISTINCT conversation_id FROM private_file_refs WHERE file_id=?1",[file],|r|r.get(0))?;
        for owner in owners { protect_tx(&conn,&owner,&file)?; }
    }
    Ok(())
}
