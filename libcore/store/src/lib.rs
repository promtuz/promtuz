#[cfg(feature = "test-support")]
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;

use parking_lot::Mutex;
use parking_lot::RwLock;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Params;
use rusqlite::Row;
use zeroize::Zeroizing;

pub mod files;
pub mod identity;
mod macros;
pub mod messages;
pub mod mls;
pub mod network;
pub mod outbox;
pub mod peers;
pub mod transfers;
pub mod ulid;
pub mod vault;

const PACKAGE_NAME: &str = "com.promtuz.chat";

/// The client's SQLite databases, each opened on first use.
pub struct Stores {
    /// `None` keeps every database in memory.
    dir: Option<String>,
    files: String,
    /// `None` once a database was opened without one, so a late key can't go unnoticed.
    key: OnceLock<Option<Zeroizing<[u8; 32]>>>,
    identity: OnceLock<Mutex<Connection>>,
    contacts: OnceLock<Mutex<Connection>>,
    messages: OnceLock<Mutex<Connection>>,
    network: OnceLock<Mutex<Connection>>,
    outbox: OnceLock<Mutex<Connection>>,
    transfers: OnceLock<Mutex<Connection>>,
    mls: OnceLock<Arc<Mutex<Connection>>>,
    /// The private key of every private chat that is open.
    pub sessions: RwLock<HashMap<[u8; 16], Zeroizing<Vec<u8>>>>,
    pub generation: AtomicU64,
}

static STORES: LazyLock<Stores> = LazyLock::new(Stores::open_default);

#[cfg(feature = "test-support")]
thread_local! {
    /// A test's own databases, installed along with its core.
    pub static SCOPED: Cell<Option<&'static Stores>> = const { Cell::new(None) };
}

/// The process's databases.
pub fn stores() -> &'static Stores {
    #[cfg(feature = "test-support")]
    if let Some(stores) = SCOPED.get() {
        return stores;
    }
    &STORES
}

/// Told which tables each commit on a watched database may have changed.
pub static ON_CHANGE: OnceLock<fn(&[String])> = OnceLock::new();

impl Stores {
    /// `PROMTUZ_DATA_DIR` replaces the Android data dir for host runs.
    fn open_default() -> Self {
        match std::env::var("PROMTUZ_DATA_DIR") {
            Ok(dir) => Self::open(dir.clone(), dir),
            // Tests reach storage through `test_support::ScopedCore`; nothing can be created here.
            Err(_) if cfg!(feature = "test-support") => {
                Self::open("/dev/null".into(), "/dev/null".into())
            },
            Err(_) => {
                let dir = android_data_dir();
                Self::open(format!("{dir}/databases"), dir)
            }
        }
    }

    /// Databases in `dir`, large blobs under `<data>/files`.
    pub fn open(dir: String, data: String) -> Self {
        Self::new(Some(dir), format!("{data}/files"))
    }

    pub fn in_memory(data: String) -> Self {
        Self::new(None, format!("{data}/files"))
    }

    fn new(dir: Option<String>, files: String) -> Self {
        Self {
            dir,
            files,
            key: OnceLock::new(),
            identity: OnceLock::new(),
            contacts: OnceLock::new(),
            messages: OnceLock::new(),
            network: OnceLock::new(),
            outbox: OnceLock::new(),
            transfers: OnceLock::new(),
            mls: OnceLock::new(),
            sessions: RwLock::default(),
            generation: AtomicU64::new(0),
        }
    }

    /// Encrypts every database file. Call it before anything opens one; the host must link SQLCipher.
    /// Hosts whose system keeps other programs out of the app's folder don't need it.
    pub fn set_key(&self, key: Zeroizing<[u8; 32]>) {
        assert!(self.key.set(Some(key)).is_ok(), "database key set twice or too late");
    }

    /// The key ordinary attachments are sealed with, when the databases have one.
    pub fn file_key(&self) -> Option<Zeroizing<[u8; 32]>> {
        let key = self.key.get()?.as_ref()?;
        Some(blake3::derive_key("promtuz attachments 2026-12", &**key).into())
    }

    pub fn identity(&self) -> &Mutex<Connection> {
        self.identity.get_or_init(|| self.connect("identity", identity::migrate, &[]))
    }

    pub fn contacts(&self) -> &Mutex<Connection> {
        self.contacts.get_or_init(|| self.connect("contacts", peers::migrate, &["contacts"]))
    }

    pub fn messages(&self) -> &Mutex<Connection> {
        self.messages.get_or_init(|| self.connect("messages", messages::migrate, messages::WATCHED))
    }

    pub fn network(&self) -> &Mutex<Connection> {
        self.network.get_or_init(|| self.connect("network", network::migrate, &[]))
    }

    pub fn outbox(&self) -> &Mutex<Connection> {
        self.outbox.get_or_init(|| self.connect("outbox", outbox::migrate, &[]))
    }

    pub fn transfers(&self) -> &Mutex<Connection> {
        self.transfers
            .get_or_init(|| self.connect("transfers", transfers::migrate, &["partials"]))
    }

    /// The one MLS connection. Its mutex serializes every MLS read and write, and an open storage
    /// `Operation` holds it for a whole OpenMLS operation.
    pub fn mls(&self) -> Arc<Mutex<Connection>> {
        self.mls.get_or_init(|| Arc::new(self.connect("mls", mls::migrate, &[]))).clone()
    }

    /// Standalone providers used by tooling/tests must not consult an unrelated app's privacy
    /// registry. Check identity without opening any database as a side effect.
    pub fn owns_mls_connection(&self, connection: &Arc<Mutex<Connection>>) -> bool {
        self.mls.get().is_some_and(|own| Arc::ptr_eq(own, connection))
    }

    fn connect(
        &self, name: &str, migrate: fn(&mut Connection), watched: &[&str],
    ) -> Mutex<Connection> {
        let mut conn = match &self.dir {
            Some(dir) => Connection::open(db_path(dir, name)),
            None => Connection::open_in_memory(),
        }
        .expect("db open failed");
        // One in memory has no file to encrypt.
        if let Some(key) = self.key.get_or_init(|| None).as_ref().filter(|_| self.dir.is_some()) {
            unlock(&conn, key).expect("db unlock failed");
        }
        migrate(&mut conn);
        if !watched.is_empty() {
            register_change_hook(&mut conn, watched);
        }
        Mutex::new(conn)
    }

    /// `files/<sub>` for large blobs, created on demand.
    pub fn files_dir(&self, sub: &str) -> String {
        let dir = format!("{}/{sub}", self.files);
        if !Path::new(&dir).is_dir() && fs::create_dir_all(&dir).is_err() {
            fatal("Failed to create files directory!");
        }
        dir
    }
}

fn unlock(conn: &Connection, key: &[u8; 32]) -> rusqlite::Result<()> {
    let raw = Zeroizing::new(format!("x'{}'", *Zeroizing::new(hex::encode(key))));
    conn.pragma_update(None, "key", raw.as_str())?;
    // Plain SQLite ignores an unknown pragma and would go on to write a readable file.
    conn.pragma_query_value(None, "cipher_version", |r| r.get::<_, String>(0))?;
    Ok(())
}

fn db_path(dir: &str, file_name: &str) -> String {
    if !Path::new(dir).is_dir() && fs::create_dir_all(dir).is_err() {
        fatal("Failed to create database directory!");
    }
    format!("{dir}/{file_name}.db")
}

#[cfg(target_os = "android")]
fn android_data_dir() -> String {
    // Secondary and work-profile users put the app under /data/user/<id>.
    let user = unsafe { libc::getuid() } / 100_000;
    format!("/data/user/{user}/{PACKAGE_NAME}")
}

#[cfg(not(target_os = "android"))]
fn android_data_dir() -> String {
    format!("/data/data/{PACKAGE_NAME}")
}

/// The app cannot run without its data directory. A test panics instead, naming the cause.
fn fatal(what: &str) -> ! {
    log::error!("{what}");
    if cfg!(any(test, feature = "test-support")) {
        panic!("{what} A test reaches storage through test_support::ScopedCore.");
    }
    process::exit(1)
}

fn prepare(conn: &mut Connection, schema: &str, version: i64, upgrades: &[&str]) {
    versioned(conn, schema, version, upgrades, |conn| {
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.pragma_update(None, "secure_delete", "ON").unwrap();
        conn.pragma_update(None, "temp_store", "MEMORY").unwrap();
        if cfg!(target_os = "android") {
            conn.pragma_update(None, "synchronous", "NORMAL").unwrap();
        }
    });
}

/// Creates `schema` in an empty database, or brings an existing one up to `version`. One older than
/// `upgrades` reach, or newer, is refused before anything is written to it.
fn versioned(
    conn: &mut Connection, schema: &str, version: i64, upgrades: &[&str], pragmas: fn(&Connection),
) {
    let number = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).expect("db version") };
    let found = number("PRAGMA user_version");
    let empty = found == 0 && number("SELECT count(*) FROM sqlite_master") == 0;
    let oldest = version - upgrades.len() as i64;
    if !empty && !(oldest..=version).contains(&found) {
        fatal(&format!("Database is at version {found}, this build reads {oldest} to {version}"));
    }
    pragmas(conn);
    if empty || found < version {
        let steps = if empty { &[schema][..] } else { &upgrades[(found - oldest) as usize..] };
        let tx = conn.transaction().expect("db transaction");
        for sql in steps {
            tx.execute_batch(sql).expect("db schema failed");
        }
        tx.pragma_update(None, "user_version", version).unwrap();
        tx.commit().expect("db schema failed");
    }
}

/// Reports `tables` to `ON_CHANGE` after every commit on `conn`. The hook runs with the connection
/// locked, so the client may only wake a flow, never block or call into core.
fn register_change_hook(conn: &mut rusqlite::Connection, tables: &[&str]) {
    let tables: Vec<String> = tables.iter().map(|s| (*s).to_string()).collect();
    conn.commit_hook(Some(move || {
        if let Some(changed) = ON_CHANGE.get() {
            changed(&tables);
        }
        false // observe only, never roll back the commit
    })).expect("commit hook");
}

/// Every row of `sql`, through the connection's statement cache. A row that fails to map fails the
/// whole call.
pub fn all<T>(
    conn: &Connection, sql: &str, params: impl Params,
    f: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare_cached(sql)?.query_map(params, f)?.collect()
}

pub fn one<T>(
    conn: &Connection, sql: &str, params: impl Params,
    f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Option<T>> {
    conn.prepare_cached(sql)?.query_row(params, f).optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_schema_creates_reopens_unchanged_and_refuses_other_versions() {
        let dir = tempfile::tempdir().unwrap();
        for (name, migrate, version) in [
            ("identity", identity::migrate as fn(&mut Connection), identity::VERSION),
            ("contacts", peers::migrate, peers::VERSION),
            ("messages", messages::migrate, messages::VERSION),
            ("network", network::migrate, network::VERSION),
            ("outbox", outbox::migrate, outbox::VERSION),
            ("mls", mls::migrate, mls::VERSION),
            ("transfers", transfers::migrate, transfers::VERSION),
        ] {
            let path = dir.path().join(name);
            let open = || Connection::open(&path).unwrap();
            let schema = |c: &Connection| -> (i64, i64) {
                let number = |sql: &str| c.query_row(sql, [], |r| r.get(0)).unwrap();
                (number("PRAGMA user_version"), number("PRAGMA schema_version"))
            };
            let mut conn = open();
            migrate(&mut conn);
            // A parent key that is not a primary or unique key fails here even with no rows.
            let broken: Vec<String> =
                all(&conn, "PRAGMA foreign_key_check", [], |r| r.get(0)).unwrap();
            assert!(broken.is_empty(), "{name}: {broken:?}");
            let created = schema(&conn);
            assert_eq!(created.0, version, "{name}");
            drop(conn);
            migrate(&mut open());
            assert_eq!(schema(&open()), created, "{name}");

            // Another version, then tables that no version was written for.
            for other in [1, version + 1, 0] {
                open().pragma_update(None, "user_version", other).unwrap();
                let before = std::fs::read(&path).unwrap();
                assert!(std::panic::catch_unwind(|| migrate(&mut open())).is_err(), "{name} {other}");
                assert_eq!(std::fs::read(&path).unwrap(), before, "{name} {other}");
            }
        }
    }
    #[test]
    fn databases_from_0_7_0_reach_the_current_schema() {
        for (migrate, version, undo) in [
            (identity::migrate as fn(&mut Connection), identity::VERSION,
                &["ALTER TABLE identity DROP COLUMN enc_channel", "DROP TABLE own_device_status"][..]),
            (messages::migrate, messages::VERSION,
                &["ALTER TABLE private_conversations DROP COLUMN wrap_aad;
                   ALTER TABLE private_conversations DROP COLUMN sync_key", "DROP TABLE voices_unplayed",
                    "DROP TRIGGER link_preview_tombstone; DROP TRIGGER link_preview_gone; DROP TRIGGER link_preview_deletion; DROP TABLE link_previews", "DROP TABLE sticker_labels"]),
            (mls::migrate, mls::VERSION, &["DROP TABLE mls_early_inbox"]),
            (transfers::migrate, transfers::VERSION, &["ALTER TABLE partials DROP COLUMN origin"]),
        ] {
            let columns = |c: &Connection| -> Vec<(String, String, String, bool, Option<String>)> {
                all(c, "SELECT m.name,c.name,c.type,c.\"notnull\",c.dflt_value FROM sqlite_master m,
                    pragma_table_info(m.name) c ORDER BY 1,2", [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap()
            };
            let mut fresh = Connection::open_in_memory().unwrap();
            migrate(&mut fresh);
            for back in 1..=undo.len() {
                let mut old = Connection::open_in_memory().unwrap();
                migrate(&mut old);
                old.execute_batch(&undo[undo.len() - back..].join(";")).unwrap();
                old.pragma_update(None, "user_version", version - back as i64).unwrap();
                migrate(&mut old);
                assert_eq!(columns(&old), columns(&fresh));
                assert_eq!(old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), version);
            }
        }
    }
}
