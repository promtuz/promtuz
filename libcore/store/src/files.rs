//! Code-bound chunk storage. File keys are wrapped exclusively for the private chat; the
//! identity/storage key never unwraps them. Every operation revalidates its session generation.
use std::{collections::HashMap, fs::File, io::{self, Read, Seek, SeekFrom, Write}, sync::{Arc, OnceLock, atomic::Ordering}};
use anyhow::{Result, anyhow, ensure};
use chacha20poly1305::{XChaCha20Poly1305, XNonce, aead::{Aead, KeyInit, Payload}};
use parking_lot::Mutex;
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde::Serialize;
use zeroize::Zeroizing;
use crate::stores;
use crate::vault::open_bytes;

pub const CHUNK_SIZE: usize = 256 * 1024;
pub const BLOCK: usize = 64 * 1024;
pub const SLOT: u64 = (24 + BLOCK + 16) as u64;
pub const MAGIC: &[u8; 8] = b"PZFILE01";
/// An ordinary chat's file on a host with a database key. A salt and the size follow the magic.
const DEVICE_MAGIC: &[u8; 8] = b"PZFILE02";
const DEVICE_HEAD: usize = 8 + 32 + 8;

fn random<const N: usize>() -> [u8; N] {
    rand::random()
}
fn io_error(e: impl std::fmt::Display) -> io::Error { io::Error::other(e.to_string()) }

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Details {
    pub key: [u8; 32],
    pub size: u64,
    pub manifest: Vec<u8>,
    pub expires_at: u64,
}
impl Drop for Details { fn drop(&mut self) { use zeroize::Zeroize; self.key.zeroize(); } }

pub struct Temporary { pub key: Zeroizing<[u8; 32]>, pub size: u64 }
pub fn temporary() -> &'static Mutex<HashMap<String, Temporary>> {
    static KEYS: OnceLock<Mutex<HashMap<String, Temporary>>> = OnceLock::new();
    KEYS.get_or_init(Default::default)
}

type Open = Arc<dyn Fn(String) -> Option<i32> + Send + Sync>;
type Release = Arc<dyn Fn(String) + Send + Sync>;
static DOCUMENTS: OnceLock<(Open, Release)> = OnceLock::new();
pub fn set_documents(open: Open, release: Release) { let _ = DOCUMENTS.set((open, release)); }
pub fn is_document(path: &str) -> bool { path.starts_with("content://") }
pub fn present(path: &str) -> bool { is_document(path) || std::path::Path::new(path).exists() }
fn open_document(path: &str) -> Result<File> {
    let fd = DOCUMENTS.get().and_then(|d| (d.0)(path.into())).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    #[cfg(unix)] { use std::os::fd::FromRawFd; Ok(unsafe { File::from_raw_fd(fd) }) }
    #[cfg(not(unix))] { let _ = fd; Err(anyhow!("Originals are unsupported here")) }
}

pub enum Access {
    Plain,
    Temporary(Zeroizing<[u8; 32]>),
    Device(Zeroizing<[u8; 32]>),
    Private { conversation: [u8; 16], generation: u64 },
}
/// The transfer engine reads the logical bytes; ciphertext never changes its wire manifest.
pub struct StorageFile { pub file: File, pub path: String, pub access: Access, pub position: u64, pub size: u64 }
impl StorageFile {
    pub fn plain(file: File) -> io::Result<Self> {
        let size = file.metadata()?.len();
        Ok(Self { file, path: String::new(), access: Access::Plain, position: 0, size })
    }
    /// A file no locked chat owns. Writing never continues a file without a whole header: it starts
    /// over, and the transfer fetches those bytes again.
    pub fn ordinary(mut file: File, write: bool, key: Option<Zeroizing<[u8; 32]>>) -> Result<Self> {
        // Two openers of a new file must end up with the same salt.
        static HEADER: Mutex<()> = Mutex::new(());
        let Some(key) = key else { return Ok(Self::plain(file)?) };
        let _one = HEADER.lock();
        let mut head = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        (&mut file).take(DEVICE_HEAD as u64).read_to_end(&mut head)?;
        if write && (head.len() < DEVICE_HEAD || !head.starts_with(DEVICE_MAGIC)) {
            file.set_len(0)?;
            head = [&DEVICE_MAGIC[..], &random::<32>(), &[0; 8]].concat();
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&head)?;
        }
        if !head.starts_with(DEVICE_MAGIC) { return Ok(Self::plain(file)?) }
        ensure!(head.len() == DEVICE_HEAD, "Encrypted file is damaged");
        let access = Access::Device(Zeroizing::new(*blake3::keyed_hash(&key, &head[8..40]).as_bytes()));
        let size = u64::from_le_bytes(head[40..].try_into()?);
        Ok(Self { file, path: String::new(), access, position: 0, size })
    }
    fn resize(&mut self, size: u64) -> io::Result<()> {
        self.size = size;
        self.file.seek(SeekFrom::Start(40))?;
        self.file.write_all(&size.to_le_bytes())
    }
    fn slot(&self, index: u64) -> io::Result<SeekFrom> {
        let head = if let Access::Device(_) = self.access { DEVICE_HEAD } else { MAGIC.len() };
        index.checked_mul(SLOT).and_then(|at| at.checked_add(head as u64)).map(SeekFrom::Start).ok_or_else(|| io_error("file offset overflow"))
    }
    pub fn open(path: &str, write: bool) -> Result<Self> {
        if is_document(path) { ensure!(!write, "Originals are read only"); return Ok(Self::plain(open_document(path)?)?) }
        if let Some(temp) = temporary().lock().get(path) {
            return Ok(Self { file: File::options().read(true).write(write).open(path)?, path: path.into(),
                access: Access::Temporary(Zeroizing::new(*temp.key)), position: 0, size: temp.size });
        }
        let mut opened = File::options().read(true).write(write).create(write).truncate(false).open(path)?;
        let mut header=[0;8];let n=opened.read(&mut header)?;opened.seek(SeekFrom::Start(0))?;
        if n!=8 || &header!=MAGIC {return Self::ordinary(opened, write, stores().file_key())}
        let row: Option<([u8; 16], Vec<u8>)> = stores().messages().lock().query_row(
            "SELECT conversation_id,details FROM private_files WHERE path=?1", [path],
            |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if let Some((conversation, bytes)) = row {
            let generation = stores().generation.load(Ordering::SeqCst);
            let plain = Zeroizing::new(open_bytes(&conversation, &bytes)?);
            let details: Details = postcard::from_bytes(&plain)?;
            ensure!(generation == stores().generation.load(Ordering::SeqCst), "Chat is locked");
            return Ok(Self { file: File::options().read(true).write(write).open(path)?, path: path.into(),
                access: Access::Private { conversation, generation }, position: 0, size: details.size });
        }
        Err(anyhow!("Encrypted file is unavailable"))
    }
    fn key(&self) -> Result<Option<Zeroizing<[u8; 32]>>> {
        match &self.access {
            Access::Plain => Ok(None),
            Access::Temporary(key) | Access::Device(key) => Ok(Some(Zeroizing::new(**key))),
            Access::Private { conversation, generation } => {
                ensure!(*generation == stores().generation.load(Ordering::SeqCst), "Chat is locked");
                let bytes: Vec<u8> = stores().messages().lock().query_row(
                    "SELECT details FROM private_files WHERE conversation_id=?1 AND path=?2",
                    (conversation.as_slice(), &self.path), |r| r.get(0))?;
                let plain = Zeroizing::new(open_bytes(conversation, &bytes)?);
                let details: Details = postcard::from_bytes(&plain)?;
                Ok(Some(Zeroizing::new(details.key)))
            },
        }
    }
    fn check(&self) -> Result<()> {
        if let Access::Private { conversation, generation } = &self.access {
            ensure!(*generation == stores().generation.load(Ordering::SeqCst)
                && stores().sessions.read().contains_key(conversation), "Chat is locked");
        }
        Ok(())
    }
    fn block(&mut self, index: u64, key: &[u8; 32]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.file.seek(self.slot(index)?)?;
        let mut nonce = [0; 24]; self.file.read_exact(&mut nonce)?;
        let mut cipher = vec![0; BLOCK + 16]; self.file.read_exact(&mut cipher)?;
        // A sparse unwritten slot contains only zeros. It is missing data, not an authenticated block.
        if nonce.iter().all(|b| *b == 0) && cipher.iter().all(|b| *b == 0) {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "encrypted block is not written"));
        }
        let plain = XChaCha20Poly1305::new(key.into()).decrypt(&XNonce::from(nonce),
            Payload { msg: &cipher, aad: &index.to_le_bytes() }).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "file authentication failed"))?;
        Ok(Zeroizing::new(plain))
    }
    fn write_block(&mut self, index: u64, key: &[u8; 32], bytes: &[u8]) -> io::Result<()> {
        let nonce = random::<24>();
        let cipher = XChaCha20Poly1305::new(key.into()).encrypt(&XNonce::from(nonce),
            Payload { msg: bytes, aad: &index.to_le_bytes() }).map_err(io_error)?;
        self.file.seek(self.slot(index)?)?;
        self.file.write_all(&nonce)?; self.file.write_all(&cipher)
    }
    pub fn sync_data(&self) -> io::Result<()> { self.check().map_err(io_error)?; self.file.sync_data() }
    pub fn set_len(&mut self, size: u64) -> io::Result<()> {
        self.check().map_err(io_error)?;
        match self.access { Access::Plain => self.file.set_len(size)?,
            Access::Device(_) => {
                self.file.set_len(DEVICE_HEAD as u64 + size.div_ceil(BLOCK as u64) * SLOT)?;
                self.resize(size)?;
            },
            _ => {
            ensure_io(size == self.size, "Encrypted file size changed")?;
            self.file.set_len(8 + size.div_ceil(BLOCK as u64) * SLOT)?;
        }}
        self.size = size; Ok(())
    }
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> u64 { self.size }
}
fn ensure_io(condition: bool, message: &str) -> io::Result<()> { if condition { Ok(()) } else { Err(io_error(message)) } }
impl Read for StorageFile {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let key = self.key().map_err(io_error)?;
        let Some(key) = key else { self.file.seek(SeekFrom::Start(self.position))?; let n = self.file.read(output)?; self.position += n as u64; return Ok(n) };
        if output.is_empty() || self.position >= self.size { return Ok(0) }
        let mut count = 0;
        let wanted = output.len().min((self.size - self.position).min(usize::MAX as u64) as usize);
        while count < wanted {
            let index = self.position / BLOCK as u64; let offset = self.position as usize % BLOCK;
            let bytes = self.block(index, &key)?; let n = (BLOCK - offset).min(wanted - count);
            output[count..count+n].copy_from_slice(&bytes[offset..offset+n]);
            count += n; self.position += n as u64;
        }
        if let Err(error) = self.check() { use zeroize::Zeroize; output[..count].zeroize(); return Err(io_error(error)); }
        Ok(count)
    }
}
impl Write for StorageFile {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let key = self.key().map_err(io_error)?;
        let Some(key) = key else { self.file.seek(SeekFrom::Start(self.position))?; let n=self.file.write(input)?; self.position+=n as u64; self.size=self.size.max(self.position); return Ok(n) };
        let grows = matches!(self.access, Access::Device(_));
        ensure_io(self.position.checked_add(input.len() as u64).is_some_and(|end| grows || end <= self.size), "Write exceeds encrypted file size")?;
        let mut count = 0;
        while count < input.len() {
            let index = self.position / BLOCK as u64; let offset = self.position as usize % BLOCK;
            let n = (BLOCK - offset).min(input.len() - count);
            let mut bytes = if offset == 0 && (n == BLOCK || self.position + n as u64 >= self.size) { Zeroizing::new(vec![0; BLOCK]) }
                else { match self.block(index, &key) { Ok(bytes) => bytes, Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Zeroizing::new(vec![0; BLOCK]), Err(error) => return Err(error) }};
            bytes[offset..offset+n].copy_from_slice(&input[count..count+n]);
            self.check().map_err(io_error)?; self.write_block(index, &key, &bytes)?;
            count += n; self.position += n as u64;
        }
        if self.position > self.size { self.resize(self.position)?; }
        self.check().map_err(io_error)?; Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> { self.check().map_err(io_error)?; self.file.flush() }
}
impl Seek for StorageFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check().map_err(io_error)?;
        let next = match position { SeekFrom::Start(n) => i128::from(n), SeekFrom::Current(n) => i128::from(self.position)+i128::from(n), SeekFrom::End(n) => i128::from(self.size)+i128::from(n) };
        self.position = u64::try_from(next).map_err(io_error)?; Ok(self.position)
    }
}

pub fn create(path: &str, key: &[u8; 32], size: u64) -> Result<StorageFile> {
    let mut file = File::options().read(true).write(true).create_new(true).open(path)?;
    file.write_all(MAGIC)?;
    Ok(StorageFile { file, path: path.into(), access: Access::Temporary(Zeroizing::new(*key)), position: 0, size })
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Manifest {
    pub total_size: u64,
    pub chunk_size: u32,
    pub chunks: Vec<[u8; 32]>,
}

impl Manifest {
    pub fn from_file(path: &str) -> Result<Manifest> {
        use std::io::Read;
        let mut f = StorageFile::open(path,false)?;
        let mut chunks = Vec::new();
        let mut total = 0u64;
        let mut buf = vec![0u8; CHUNK_SIZE];
        loop {
            let mut filled = 0;
            while filled < CHUNK_SIZE {
                let n = f.read(&mut buf[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            chunks.push(*blake3::hash(&buf[..filled]).as_bytes());
            total += filled as u64;
            if filled < CHUNK_SIZE {
                break;
            }
        }
        Ok(Manifest { total_size: total, chunk_size: CHUNK_SIZE as u32, chunks })
    }

    /// Content-addresses the manifest, not the file bytes: the same chunks always give the same id.
    pub fn file_id(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(b"promtuz/transfer/manifest");
        h.update(&self.total_size.to_le_bytes());
        h.update(&self.chunk_size.to_le_bytes());
        for c in &self.chunks {
            h.update(c);
        }
        *h.finalize().as_bytes()
    }
}

/// The unsent copy has no persistent key, even when its destination chat is chosen later.
pub fn stage_reader(reader: &mut impl Read, size: u64) -> Result<(String, Manifest)> {
    stage_reader_in(reader,size,std::path::Path::new(&stores().files_dir("private-files")))
}

/// The copy an ordinary chat keeps. Where files are sealed it is written once, sealed for good.
pub fn stage_ordinary(reader: &mut impl Read, size: u64) -> Result<(String, Manifest)> {
    if stores().file_key().is_none() { return stage_reader(reader, size) }
    let name = hex::encode(random::<24>());
    let path = format!("{}/{name}.stage", stores().files_dir("private-files"));
    let result = (|| {
        let mut out = StorageFile::open(&path, true)?;
        let mut blocks = io::BufWriter::with_capacity(BLOCK, &mut out);
        let manifest = manifest_into(reader, size, &mut blocks)?;
        blocks.flush()?;
        drop(blocks);
        out.sync_data()?;
        let kept = format!("{}/{name}.src", stores().files_dir("transfers"));
        std::fs::rename(&path, &kept)?;
        Ok((kept, manifest))
    })();
    if result.is_err() { let _ = std::fs::remove_file(&path); }
    result
}

/// Copies the last run left behind. Their keys went with it.
pub fn sweep_stages(started: std::time::SystemTime) {
    let folders = ["private-files", "media-imports"].map(|it| std::fs::read_dir(stores().files_dir(it)));
    for entry in folders.into_iter().flatten().flatten().flatten() {
        let before = entry.metadata().and_then(|it| it.modified()).is_ok_and(|at| at < started);
        if before && entry.path().extension().is_some_and(|it| it == "stage") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn stage_reader_in(reader:&mut impl Read,size:u64,directory:&std::path::Path)->Result<(String,Manifest)> {
    std::fs::create_dir_all(directory)?;
    let path=directory.join(format!("{}.stage",hex::encode(random::<24>()))).to_string_lossy().into_owned();
    let key = Zeroizing::new(random::<32>()); let mut file = create(&path, &key, size)?;
    let result = manifest_into(reader, size, &mut file).and_then(|manifest| { file.sync_data()?; Ok(manifest) });
    match result { Ok(manifest) => { temporary().lock().insert(path.clone(), Temporary{key:Zeroizing::new(*key),size}); Ok((path,manifest)) }, Err(error) => { let _=std::fs::remove_file(path); Err(error) }}
}

pub fn hash_reader(reader: &mut impl Read, size: u64) -> Result<Manifest> {
    manifest_into(reader, size, io::sink())
}

fn manifest_into(reader: &mut impl Read, size: u64, mut out: impl Write) -> Result<Manifest> {
    let mut hashes=Vec::new(); let mut remaining=size; let mut bytes=Zeroizing::new(vec![0; CHUNK_SIZE]);
    while remaining > 0 { let n=(remaining.min(bytes.len() as u64)) as usize; reader.read_exact(&mut bytes[..n])?; out.write_all(&bytes[..n])?; hashes.push(*blake3::hash(&bytes[..n]).as_bytes()); remaining-=n as u64; }
    let mut extra=[0]; ensure!(reader.read(&mut extra)? == 0, "Media source size changed");
    Ok(Manifest { total_size:size, chunk_size:CHUNK_SIZE as u32, chunks:hashes })
}

pub fn remove_temporary(path:&str) {
    if is_document(path) { if let Some(d)=DOCUMENTS.get() { (d.1)(path.into()) } return }
    temporary().lock().remove(path);
    let _=std::fs::remove_file(path);
}

/// Bounded image/frame scratch is encrypted with a process-only key. It is never recoverable
/// from the ordinary storage key or an identity backup after the process exits.
pub struct Scratch { path:String, file:StorageFile }
impl Scratch {
    pub fn new(size:u64)->Result<Self> {
        let directory=std::env::temp_dir();
        let path=directory.join(format!("pz-{}.scratch",hex::encode(random::<24>()))).to_string_lossy().into_owned();
        let key=Zeroizing::new(random::<32>());let file=create(&path,&key,size)?;
        temporary().lock().insert(path.clone(),Temporary{key:Zeroizing::new(*key),size});
        Ok(Self{path,file})
    }
    pub fn as_file_mut(&mut self)->&mut StorageFile {&mut self.file}
}
impl Drop for Scratch {fn drop(&mut self){remove_temporary(&self.path)}}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_random_access_handles_sparse_slots_without_accepting_corruption() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("encrypted").to_string_lossy().into_owned();
        let mut file = create(&path, &[19;32], 3 * BLOCK as u64 + 7).unwrap();
        file.seek(SeekFrom::Start(2 * BLOCK as u64 + 3)).unwrap();
        file.write_all(b"tail").unwrap();
        file.seek(SeekFrom::Start(BLOCK as u64 + 5)).unwrap();
        file.write_all(b"middle").unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        assert_eq!(file.read(&mut [0;1]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        file.write_all(b"head").unwrap();
        for (offset, expected) in [(0, b"head".as_slice()), (BLOCK as u64 + 5, b"middle"), (2 * BLOCK as u64 + 3, b"tail")] {
            file.seek(SeekFrom::Start(offset)).unwrap();
            let mut visible = vec![0;expected.len()]; file.read_exact(&mut visible).unwrap(); assert_eq!(visible,expected);
        }
        let disk = std::fs::read(&path).unwrap();
        assert!(!disk.windows(6).any(|bytes| bytes == b"middle"));
        let mut corrupt = File::options().write(true).open(&path).unwrap();
        corrupt.seek(SeekFrom::Start(8 + SLOT + 24)).unwrap(); corrupt.write_all(&[disk[(8 + SLOT + 24) as usize] ^ 1]).unwrap();
        file.seek(SeekFrom::Start(BLOCK as u64 + 5)).unwrap();
        assert!(file.read(&mut [0;6]).is_err());
        assert!(file.write(b"replace").is_err(), "partial overwrites must not silently replace an unauthenticated block");
    }

    #[test]
    fn a_device_file_grows_shrinks_and_reopens_without_plain_bytes_on_disk() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("part");
        let open = |write, key: u8| StorageFile::ordinary(File::options().read(true).write(true).create(true).truncate(false)
            .open(&path).unwrap(), write, Some(Zeroizing::new([key; 32])));
        let bytes: Vec<u8> = (0..BLOCK * 3 + 9).map(|i| (i % 251) as u8).collect();
        // Out of order, as chunks arrive.
        let mut file = open(true, 1).unwrap();
        file.seek(SeekFrom::Start(2 * BLOCK as u64)).unwrap(); file.write_all(&bytes[2 * BLOCK..]).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        assert_eq!(file.read(&mut [0; 1]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        file.write_all(&bytes[..2 * BLOCK]).unwrap();
        let read = |key| { let mut out = Vec::new(); open(false, key).unwrap().read_to_end(&mut out).map(|_| out) };
        assert_eq!(read(1).unwrap(), bytes);
        assert!(read(2).is_err());
        let disk = std::fs::read(&path).unwrap();
        assert!(!disk.windows(32).any(|w| w == &bytes[..32]));
        open(true, 1).unwrap().set_len(BLOCK as u64 + 5).unwrap();
        assert_eq!(read(1).unwrap(), bytes[..BLOCK + 5]);
        // Power loss tears the short last block; fetching it again must be enough.
        let mut torn = File::options().write(true).open(&path).unwrap();
        torn.seek(SeekFrom::Start(DEVICE_HEAD as u64 + SLOT + 40)).unwrap(); torn.write_all(&[0; 64]).unwrap();
        assert_eq!(read(1).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let mut file = open(true, 1).unwrap();
        file.seek(SeekFrom::Start(BLOCK as u64)).unwrap(); file.write_all(&bytes[BLOCK..BLOCK + 5]).unwrap();
        assert_eq!(read(1).unwrap(), bytes[..BLOCK + 5]);
        for lost_header in [&[0; 100][..], b"PZFILE02 cut short"] {
            std::fs::write(&path, lost_header).unwrap();
            open(true, 1).unwrap().write_all(b"never readable").unwrap();
            assert_eq!(read(1).unwrap(), b"never readable");
            assert!(!std::fs::read(&path).unwrap().windows(14).any(|w| w == b"never readable"));
        }
    }

    #[test]
    fn encrypted_staging_validates_length_and_never_leaves_a_failed_candidate() {
        let directory = tempfile::tempdir().unwrap();
        assert!(stage_reader_in(&mut b"short".as_slice(), 6, directory.path()).is_err());
        assert!(stage_reader_in(&mut b"too long".as_slice(), 7, directory.path()).is_err());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        let bytes = vec![91; BLOCK * 2 + 17];
        let (path, manifest) = stage_reader_in(&mut bytes.as_slice(), bytes.len() as u64, directory.path()).unwrap();
        let mut decoded = Vec::new(); StorageFile::open(&path,false).unwrap().read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded,bytes); assert_eq!(manifest.total_size,bytes.len() as u64);
        assert_ne!(std::fs::read(&path).unwrap(),bytes);
        remove_temporary(&path);
        assert!(!temporary().lock().contains_key(&path)); assert!(!std::path::Path::new(&path).exists());
    }
}
