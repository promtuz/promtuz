//! One bounded record per owner/field. A reader gets the value only by presenting the hash of the
//! field key the owner gave it, so the store never learns or holds an audience.
use anyhow::{Result, ensure};
use common::proto::pack::{Packer, Unpacker};
use common::proto::profile::{Field, MAX_CIPHERTEXT, Response, Value};
use fjall::{Database, Keyspace, KeyspaceCreateOptions};

const MAX_BYTES: u64 = 1_000_000_000;
const MAX_RECORDS: u64 = 300_000;

pub struct Profiles {
    db: Database,
    pub(super) values: Keyspace,
    /// owner || field || reader, for readers who fetched the current key: they hear of changes.
    pub(super) readers: Keyspace,
    pub(super) usage: Keyspace,
    // ponytail: publication is infrequent; one lock makes global admission exact.
    // Shard with a reserved-byte counter if measured write contention warrants it.
    write: parking_lot::Mutex<()>,
}

fn counter(usage: &Keyspace, key: &[u8]) -> Result<u64> {
    Ok(usage.get(key)?.map(|v| v.as_ref().try_into().map(u64::from_be_bytes)).transpose()?.unwrap_or(0))
}

impl Profiles {
    pub fn open(db: &Database) -> Result<Self> {
        for old in ["profile_values", "profile_reader_keys", "profile_usage"] {
            if db.keyspace_exists(old) {
                db.delete_keyspace(db.keyspace(old, KeyspaceCreateOptions::default)?)?;
            }
        }
        Ok(Self {
            db: db.clone(),
            values: db.keyspace("profile_values_v2", || {
                KeyspaceCreateOptions::default().max_memtable_size(super::METADATA_MEMTABLE_BYTES)
            })?,
            readers: db.keyspace("profile_readers", || {
                KeyspaceCreateOptions::default().max_memtable_size(super::METADATA_MEMTABLE_BYTES)
            })?,
            usage: db.keyspace("profile_usage_v2", || {
                KeyspaceCreateOptions::default().max_memtable_size(super::METADATA_MEMTABLE_BYTES)
            })?,
            write: parking_lot::Mutex::new(()),
        })
    }
    pub fn publish(&self, owner: &[u8; 32], value: &Value) -> Result<bool> {
        ensure!(
            value.owner.0 == *owner && value.version > 0 && value.version <= i64::MAX as u64,
            "invalid profile owner/version"
        );
        ensure!(value.ciphertext.len() <= MAX_CIPHERTEXT, "profile too large");
        ensure!(value.signed(), "profile signature invalid");
        let _guard = self.write.lock();
        let key = [owner.as_slice(), &[value.field.id()]].concat();
        let bytes = value.ser()?;
        let old = self.values.get(&key)?;
        let mut rotated = false;
        if let Some(old) = &old {
            let previous = Value::deser(old)?;
            rotated = previous.access != value.access;
            if value.version <= previous.version {
                return Ok(bytes.as_slice() == old.as_ref());
            }
            // The logical object survives updates; no implicit migration/recreation on restore.
            if value.object != previous.object {
                return Ok(false);
            }
        }
        let records = counter(&self.usage, b"records")?;
        if old.is_none() && records >= MAX_RECORDS {
            return Ok(false);
        }
        let used = counter(&self.usage, b"bytes")?;
        let next = used
            .checked_sub(old.as_ref().map_or(0, |v| v.len()) as u64)
            .and_then(|n| n.checked_add(bytes.len() as u64))
            .ok_or_else(|| anyhow::anyhow!("profile usage overflow"))?;
        // Shrinking stays possible under storage pressure.
        if next > used
            && (next > MAX_BYTES
                || self
                    .db
                    .disk_space()?
                    .saturating_add(self.db.write_buffer_size())
                    .saturating_add(bytes.len() as u64)
                    > super::queue::MAX_QUEUE_DB_BYTES)
        {
            return Ok(false);
        }
        let mut batch = self.db.batch();
        batch.insert(&self.values, key.as_slice(), bytes);
        batch.insert(&self.usage, b"bytes", next.to_be_bytes());
        if old.is_none() {
            batch.insert(&self.usage, b"records", (records + 1).to_be_bytes());
        }
        // A new key starts a new audience; whoever got it registers again on its next fetch.
        if rotated {
            for item in self.readers.prefix(&key) {
                batch.remove(&self.readers, item.key()?);
            }
        }
        batch.commit()?;
        Ok(true)
    }
    pub fn fetch(
        &self, reader: &[u8; 32], owner: &[u8; 32], field: Field, known: Option<u64>, access: &[[u8; 32]],
    ) -> Result<Response> {
        let key = [owner.as_slice(), &[field.id()]].concat();
        let interest = [key.as_slice(), reader].concat();
        // Under the write lock, so a reader can't register after a publish replaced its key.
        let _guard = self.write.lock();
        let Some(bytes) = self.values.get(&key)? else { return Ok(Response::Missing) };
        let value = Value::deser(&bytes)?;
        if !access.contains(&value.access.0) {
            return Ok(Response::Rotated);
        }
        if self.readers.get(&interest)?.is_none() {
            self.readers.insert(interest, [])?;
        }
        if known == Some(value.version) {
            return Ok(Response::Unchanged);
        }
        Ok(Response::Value(value))
    }
    pub fn head(&self, owner: &[u8; 32], field: Field) -> Result<Response> {
        let key = [owner.as_slice(), &[field.id()]].concat();
        let record = self.values.get(key)?.map(|v| Value::deser(&v)).transpose()?;
        Ok(Response::Head(record.map(|v| (v.object, v.version))))
    }
    // ponytail: uncapped; anyone holding the current key can register. Cap per record if a
    // contact handing the key to many accounts ever matters.
    pub fn readers(&self, owner: &[u8; 32], field: Field) -> Result<Vec<[u8; 32]>> {
        let prefix = [owner.as_slice(), &[field.id()]].concat();
        let mut out = Vec::new();
        for item in self.readers.prefix(&prefix) {
            let (key, _) = item.into_inner()?;
            if let Ok(reader) = key[prefix.len()..].try_into() {
                out.push(reader);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    pub(crate) fn fixture(version: u64, access: [u8; 32]) -> Value {
        let key = SigningKey::from_bytes(&[31; 32]);
        let owner = key.verifying_key().to_bytes();
        let mut value = Value {
            owner: owner.into(),
            field: Field::Avatar,
            object: [33; 32].into(),
            version,
            access: access.into(),
            ciphertext: vec![version as u8; 40].into(),
            device: common::proto::device::DeviceAuth::certify(&key, 1, owner, owner),
            signature: [0; 64].into(),
        };
        value.signature = key.sign(&value.input()).to_bytes().into();
        value
    }

    #[test]
    fn replacement_rotation_and_usage_survive_abrupt_exit() {
        const CHILD: &str = "PROMTUZ_PROFILE_CRASH_PATH";
        let original = fixture(1, [42; 32]);
        let owner = original.owner.0;
        let rotated = fixture(3, [43; 32]);
        if let Some(path) = std::env::var_os(CHILD) {
            let store = crate::storage::db::Store::open(path).unwrap();
            assert!(store.profiles.publish(&owner, &original).unwrap());
            assert!(store.profiles.publish(&owner, &original).unwrap(), "lost ACK retry");
            let middle = fixture(2, [42; 32]);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    store.profiles.publish(&owner, &middle).unwrap();
                });
                scope.spawn(|| {
                    store.profiles.publish(&owner, &rotated).unwrap();
                });
            });
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(store.persist_barrier().wait())
                .unwrap();
            std::process::exit(0);
        }
        let dir = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "storage::profiles::tests::replacement_rotation_and_usage_survive_abrupt_exit"])
            .env(CHILD, dir.path())
            .status()
            .unwrap();
        assert!(result.success());
        let store = crate::storage::db::Store::open(dir.path()).unwrap();
        let reader = [7; 32];
        assert_eq!(store.profiles.fetch(&reader, &owner, Field::Avatar, None, &[[42; 32]]).unwrap(), Response::Rotated);
        assert!(store.profiles.readers(&owner, Field::Avatar).unwrap().is_empty());
        assert_eq!(
            store.profiles.fetch(&reader, &owner, Field::Avatar, None, &[[42; 32], [43; 32]]).unwrap(),
            Response::Value(rotated.clone())
        );
        assert_eq!(store.profiles.readers(&owner, Field::Avatar).unwrap(), vec![reader]);
        assert_eq!(store.profiles.fetch(&reader, &owner, Field::Avatar, Some(3), &[[43; 32]]).unwrap(), Response::Unchanged);
        assert_eq!(store.profiles.fetch(&reader, &owner, Field::Bio, None, &[[43; 32]]).unwrap(), Response::Missing);
        assert!(!store.profiles.publish(&owner, &original).unwrap());
        assert!(store.profiles.publish(&owner, &rotated).unwrap());
        assert_eq!(store.profiles.values.len().unwrap(), 1);
        let usage = store.profiles.usage.get(b"bytes").unwrap().unwrap();
        assert_eq!(u64::from_be_bytes(usage.as_ref().try_into().unwrap()), rotated.ser().unwrap().len() as u64);
        assert!(store.profiles.publish(&[9; 32], &original).is_err());
        let mut invalid = fixture(4, [42; 32]);
        invalid.ciphertext[0] ^= 1;
        assert!(store.profiles.publish(&owner, &invalid).is_err());
        let mut invalid = fixture(4, [42; 32]);
        invalid.ciphertext = vec![0; MAX_CIPHERTEXT + 1].into();
        assert!(store.profiles.publish(&owner, &invalid).is_err());
        assert_eq!(store.profiles.head(&owner, Field::Avatar).unwrap(), Response::Head(Some((rotated.object, 3))));
        assert!(store.profiles.publish(&owner, &fixture(4, [43; 32])).unwrap());
        assert_eq!(store.profiles.readers(&owner, Field::Avatar).unwrap(), vec![reader], "same key keeps readers");
        assert!(store.profiles.publish(&owner, &fixture(5, [44; 32])).unwrap());
        assert!(store.profiles.readers(&owner, Field::Avatar).unwrap().is_empty(), "a new key drops old readers");
    }
}
