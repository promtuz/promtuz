use rusqlite::Connection;

use crate::from_row;

#[derive(Debug)]
pub struct IdentityRow {
    pub id: u8,
    pub ipk: [u8; 32],
    pub enc_isk: Vec<u8>,
    /// Unix timestamp in milliseconds
    pub created_at: u64,
    pub name: String,
    /// Our profile picture as AVIF, as last set. `None` when we have none.
    pub avatar: Option<Vec<u8>>,
    pub bio: String,
}

from_row!(IdentityRow { id, ipk, enc_isk, created_at, name, avatar, bio });

pub(super) const VERSION: i64 = 11;
const SCHEMA: &str = r#"--sql
CREATE TABLE identity (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    ipk BLOB NOT NULL CHECK(length(ipk) = 32),
    enc_isk BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    name TEXT NOT NULL,
    avatar BLOB,
    bio TEXT NOT NULL DEFAULT '',
    device_auth BLOB,
    enc_dsk BLOB,
    device_list BLOB,
    enc_secrets BLOB,
    removed_at INTEGER,
    removed_by TEXT,
    restored INTEGER NOT NULL DEFAULT 0,
    enc_channel BLOB
);
CREATE TABLE spent_invite (
    id BLOB PRIMARY KEY CHECK(length(id) = 16),
    unusable_at_ms INTEGER NOT NULL
);
CREATE TABLE peer_device_list (
    ipk BLOB PRIMARY KEY CHECK(length(ipk) = 32),
    list BLOB NOT NULL,
    fetched_at INTEGER NOT NULL
);
CREATE TABLE own_device_status (
    device_id INTEGER PRIMARY KEY,
    seen_ms INTEGER NOT NULL DEFAULT 0,
    platform TEXT NOT NULL DEFAULT '',
    app TEXT NOT NULL DEFAULT '',
    system TEXT NOT NULL DEFAULT '',
    open INTEGER NOT NULL DEFAULT 0
);
"#;

/// From 0.7.0 on, one per version up to [`VERSION`].
const UPGRADES: &[&str] = &[
    "ALTER TABLE identity ADD COLUMN enc_channel BLOB;",
    "CREATE TABLE own_device_status (
        device_id INTEGER PRIMARY KEY,
        seen_ms INTEGER NOT NULL DEFAULT 0,
        platform TEXT NOT NULL DEFAULT '',
        app TEXT NOT NULL DEFAULT '',
        system TEXT NOT NULL DEFAULT '',
        open INTEGER NOT NULL DEFAULT 0
    );",
];

pub fn migrate(conn: &mut Connection) {
    super::prepare(conn, SCHEMA, VERSION, UPGRADES);
}
