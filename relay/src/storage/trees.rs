//! Sealed ratchet trees that Welcomes point to, stored by the BLAKE3 hash of each chunk. A chunk is
//! useless without the key inside the Welcome, so anyone may fetch it; the hash check is all a home
//! needs to refuse a poisoned one.
use std::collections::HashMap;

use anyhow::Result;
use common::proto::mls_wire::{MAX_TREE_CHUNK, TREE_LIFETIME_MS};
use fjall::{Database, Keyspace, KeyspaceCreateOptions};

const MAX_STORE_BYTES: u64 = 2_000_000_000;
/// Per account a day, at the uploader's own relay.
pub const MAX_ACCOUNT_BYTES_PER_DAY: u64 = 32 * 1024 * 1024;
/// Per peer relay a day, at a home.
pub const MAX_PEER_BYTES_PER_DAY: u64 = 512 * 1024 * 1024;
const DAY_MS: u64 = 86_400_000;

pub struct Trees {
    db: Database,
    pub(super) chunks: Keyspace,
    /// hash -> first put (8) || last fetch (8) || length (8), all ms or bytes, big endian.
    pub(super) meta: Keyspace,
    pub(super) usage: Keyspace,
    write: parking_lot::Mutex<()>,
    swept: std::sync::atomic::AtomicU64,
    // ponytail: daily quotas are in memory and reset on restart. Persist them if restarts are
    // ever used to dodge them.
    spent: parking_lot::Mutex<HashMap<[u8; 32], (u64, u64)>>,
}

pub use common::proto::mls_wire::tree_chunk_hash as chunk_hash;

fn meta_of(bytes: &[u8]) -> Option<(u64, u64, u64)> {
    let field = |i: usize| bytes.get(i * 8..i * 8 + 8)?.try_into().ok().map(u64::from_be_bytes);
    Some((field(0)?, field(1)?, field(2)?))
}

fn meta_bytes(first: u64, fetched: u64, len: u64) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[..8].copy_from_slice(&first.to_be_bytes());
    out[8..16].copy_from_slice(&fetched.to_be_bytes());
    out[16..].copy_from_slice(&len.to_be_bytes());
    out
}

impl Trees {
    pub fn open(db: &Database) -> Result<Self> {
        Ok(Self {
            db: db.clone(),
            chunks: db.keyspace("tree_chunks", || {
                KeyspaceCreateOptions::default().max_memtable_size(super::METADATA_MEMTABLE_BYTES)
            })?,
            meta: db.keyspace("tree_meta", || {
                KeyspaceCreateOptions::default().max_memtable_size(super::METADATA_MEMTABLE_BYTES)
            })?,
            usage: db.keyspace("tree_usage", || {
                KeyspaceCreateOptions::default().max_memtable_size(super::METADATA_MEMTABLE_BYTES)
            })?,
            write: parking_lot::Mutex::new(()),
            swept: std::sync::atomic::AtomicU64::new(0),
            spent: parking_lot::Mutex::new(HashMap::new()),
        })
    }

    fn total(&self) -> Result<u64> {
        Ok(self.usage.get(b"bytes")?.and_then(|v| v.as_ref().try_into().ok()).map(u64::from_be_bytes).unwrap_or(0))
    }

    /// Whether `who` (an account or a peer relay) may spend `len` more bytes today; spends them if so.
    pub fn spend(&self, who: [u8; 32], len: u64, cap: u64, now_ms: u64) -> bool {
        let day = now_ms / DAY_MS;
        let mut spent = self.spent.lock();
        spent.retain(|_, (d, _)| *d == day);
        let used = spent.entry(who).or_insert((day, 0));
        if used.1.saturating_add(len) > cap {
            return false;
        }
        used.1 += len;
        true
    }

    pub fn refund(&self, who: [u8; 32], len: u64) {
        if let Some(used) = self.spent.lock().get_mut(&who) {
            used.1 = used.1.saturating_sub(len);
        }
    }

    /// Stores a chunk under its own hash. A re-put of a held chunk keeps its first-put time, so
    /// nobody pins one past its life. When full, the least recently fetched chunks go first.
    pub fn put(&self, chunk: &[u8], first_put_ms: u64, now_ms: u64) -> Result<bool> {
        if chunk.is_empty() || chunk.len() > MAX_TREE_CHUNK {
            return Ok(false);
        }
        // Swept as puts arrive, at most hourly, so a relay without the DHT scheduler sweeps too.
        let last = self.swept.load(std::sync::atomic::Ordering::Relaxed);
        if now_ms.saturating_sub(last) >= 3_600_000
            && self.swept.compare_exchange(last, now_ms, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed).is_ok()
            && let Err(e) = self.sweep(now_ms)
        {
            common::warn!("TREE: sweep failed: {e}");
        }
        let hash = chunk_hash(chunk);
        let _guard = self.write.lock();
        if self.meta.get(hash)?.and_then(|m| meta_of(&m)).is_some_and(|(first, ..)| now_ms < first + TREE_LIFETIME_MS) {
            return Ok(true);
        }
        let first = first_put_ms.min(now_ms);
        if now_ms >= first + TREE_LIFETIME_MS {
            return Ok(false);
        }
        let len = chunk.len() as u64;
        let mut total = self.total()?;
        let mut batch = self.db.batch();
        // ponytail: eviction scans every chunk's metadata, a few thousand rows at most. Keep an
        // index by fetch time if the store ever holds far more.
        if total + len > MAX_STORE_BYTES {
            let mut rows: Vec<([u8; 32], u64, u64)> = self
                .meta
                .iter()
                .filter_map(|item| {
                    let (k, v) = item.into_inner().ok()?;
                    let (_, fetched, len) = meta_of(&v)?;
                    Some((k.as_ref().try_into().ok()?, fetched, len))
                })
                .filter(|(old, ..)| *old != hash)
                .collect();
            rows.sort_by_key(|(_, fetched, _)| *fetched);
            for (old, _, old_len) in rows {
                if total + len <= MAX_STORE_BYTES {
                    break;
                }
                batch.remove(&self.chunks, old);
                batch.remove(&self.meta, old);
                total = total.saturating_sub(old_len);
            }
        }
        if let Some((.., stale)) = self.meta.get(hash)?.and_then(|m| meta_of(&m)) {
            total = total.saturating_sub(stale);
        }
        batch.insert(&self.chunks, hash, chunk);
        batch.insert(&self.meta, hash, meta_bytes(first, now_ms, len));
        batch.insert(&self.usage, b"bytes", (total + len).to_be_bytes());
        batch.commit()?;
        Ok(true)
    }

    pub fn get(&self, hash: &[u8; 32], now_ms: u64) -> Result<Option<Vec<u8>>> {
        let _guard = self.write.lock();
        let Some((first, fetched, len)) = self.meta.get(hash)?.and_then(|m| meta_of(&m)) else { return Ok(None) };
        if now_ms >= first + TREE_LIFETIME_MS {
            return Ok(None);
        }
        let Some(chunk) = self.chunks.get(hash)? else { return Ok(None) };
        // Eviction only needs a rough order, so a fetch writes at most hourly.
        if now_ms.saturating_sub(fetched) >= 3_600_000 {
            self.meta.insert(hash, meta_bytes(first, now_ms, len))?;
        }
        Ok(Some(chunk.to_vec()))
    }

    /// Chunks past their life. Returns how many went.
    pub fn sweep(&self, now_ms: u64) -> Result<usize> {
        let _guard = self.write.lock();
        let expired: Vec<([u8; 32], u64)> = self
            .meta
            .iter()
            .filter_map(|item| {
                let (k, v) = item.into_inner().ok()?;
                let (first, _, len) = meta_of(&v)?;
                (now_ms >= first + TREE_LIFETIME_MS).then(|| Some((k.as_ref().try_into().ok()?, len)))?
            })
            .collect();
        if expired.is_empty() {
            return Ok(0);
        }
        let mut total = self.total()?;
        let mut batch = self.db.batch();
        for (hash, len) in &expired {
            batch.remove(&self.chunks, *hash);
            batch.remove(&self.meta, *hash);
            total = total.saturating_sub(*len);
        }
        batch.insert(&self.usage, b"bytes", total.to_be_bytes());
        batch.commit()?;
        Ok(expired.len())
    }

    /// Live chunks for which `keep` says this relay is no longer a home, up to `max`, with their
    /// first-put time.
    pub fn drifted(&self, max: usize, now_ms: u64, mut keep: impl FnMut(&[u8; 32]) -> bool) -> Vec<([u8; 32], u64, Vec<u8>)> {
        let mut out = Vec::new();
        for item in self.meta.iter() {
            if out.len() >= max {
                break;
            }
            let Ok((k, v)) = item.into_inner() else { continue };
            let Ok(hash) = <[u8; 32]>::try_from(k.as_ref()) else { continue };
            let Some((first, ..)) = meta_of(&v) else { continue };
            if now_ms >= first + TREE_LIFETIME_MS || keep(&hash) {
                continue;
            }
            if let Ok(Some(chunk)) = self.chunks.get(hash) {
                out.push((hash, first, chunk.to_vec()));
            }
        }
        out
    }

    pub fn remove(&self, hash: &[u8; 32]) -> Result<()> {
        let _guard = self.write.lock();
        let Some((.., len)) = self.meta.get(hash)?.and_then(|m| meta_of(&m)) else { return Ok(()) };
        let mut batch = self.db.batch();
        batch.remove(&self.chunks, *hash);
        batch.remove(&self.meta, *hash);
        batch.insert(&self.usage, b"bytes", self.total()?.saturating_sub(len).to_be_bytes());
        batch.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_check_their_hash_expire_and_never_extend() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage::db::Store::open(dir.path()).unwrap();
        let trees = &store.trees;
        let chunk = vec![7u8; 1000];
        let hash = chunk_hash(&chunk);
        assert!(trees.put(&chunk, 1_000, 1_000).unwrap());
        assert_eq!(trees.get(&hash, 2_000).unwrap(), Some(chunk.clone()));
        assert_eq!(trees.get(&[0; 32], 2_000).unwrap(), None);
        assert!(!trees.put(&vec![0u8; MAX_TREE_CHUNK + 1], 2_000, 2_000).unwrap());
        assert!(trees.put(&chunk, 1_000 + TREE_LIFETIME_MS - 1, 1_000 + TREE_LIFETIME_MS - 1).unwrap(), "a re-put is fine");
        assert_eq!(trees.get(&hash, 1_000 + TREE_LIFETIME_MS).unwrap(), None, "but keeps the first put's life");
        assert_eq!(trees.sweep(1_000 + TREE_LIFETIME_MS).unwrap(), 1);
        assert_eq!(trees.total().unwrap(), 0);
        assert!(trees.drifted(8, 5_000, |_| true).is_empty());
        trees.put(&chunk, 4_000, 5_000).unwrap();
        assert_eq!(trees.drifted(8, 5_000, |_| false), vec![(hash, 4_000, chunk.clone())]);
        assert!(trees.drifted(8, 4_000 + TREE_LIFETIME_MS, |_| false).is_empty(), "expired chunks don't move");
        trees.remove(&hash).unwrap();
        assert_eq!(trees.total().unwrap(), 0);
        assert!(!trees.put(&chunk, 0, TREE_LIFETIME_MS).unwrap(), "a migrated chunk keeps its age");
    }

    #[test]
    fn daily_quotas_reset_each_day() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage::db::Store::open(dir.path()).unwrap();
        let who = [3; 32];
        assert!(store.trees.spend(who, 600, 1_000, 0));
        assert!(!store.trees.spend(who, 600, 1_000, 1), "over the cap");
        assert!(store.trees.spend([4; 32], 600, 1_000, 1), "someone else's share is separate");
        store.trees.refund([4; 32], 600);
        assert!(store.trees.spend([4; 32], 1_000, 1_000, 1), "a refund gives it back");
        assert!(store.trees.spend(who, 600, 1_000, DAY_MS), "a new day");
    }
}
