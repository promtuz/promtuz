use rusqlite::Connection;

pub(super) const VERSION: i64 = 7;
const SCHEMA: &str = r#"--sql
CREATE TABLE retention (
    file_id BLOB PRIMARY KEY CHECK(length(file_id) = 32),
    path TEXT NOT NULL,
    size INTEGER NOT NULL,
    chunk_size INTEGER NOT NULL,
    manifest BLOB NOT NULL,
    expires_at INTEGER NOT NULL -- u64 stored bitwise; u64::MAX = never
);
CREATE TABLE partials (
    file_id BLOB PRIMARY KEY CHECK(length(file_id) = 32),
    source_ipk BLOB NOT NULL CHECK(length(source_ipk) = 32),
    total INTEGER NOT NULL,
    chunk_size INTEGER NOT NULL,
    manifest BLOB,
    have INTEGER NOT NULL DEFAULT 0,
    state INTEGER NOT NULL DEFAULT 0,
    path TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    last_wake_at INTEGER NOT NULL DEFAULT 0,
    retry_after INTEGER NOT NULL DEFAULT 0,
    wake_pending INTEGER NOT NULL DEFAULT 0,
    verified BLOB,
    origin INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE served (
    file_id BLOB NOT NULL CHECK(length(file_id) = 32),
    peer BLOB NOT NULL CHECK(length(peer) = 32),
    total INTEGER NOT NULL,
    chunk_size INTEGER NOT NULL,
    sent BLOB NOT NULL CHECK(length(sent) <= 32768),
    PRIMARY KEY(file_id, peer)
) WITHOUT ROWID;
CREATE TABLE stream_follows (
    key BLOB PRIMARY KEY CHECK(length(key) = 32),
    conversation_id BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    peer BLOB NOT NULL CHECK(length(peer) = 32),
    path TEXT NOT NULL,
    have INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);
"#;

/// From 0.7.0 on, one per version up to [`VERSION`].
const UPGRADES: &[&str] = &["ALTER TABLE partials ADD COLUMN origin INTEGER NOT NULL DEFAULT 0;"];

pub fn migrate(conn: &mut Connection) {
    super::versioned(conn, SCHEMA, VERSION, UPGRADES, |conn| {
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    });
}
