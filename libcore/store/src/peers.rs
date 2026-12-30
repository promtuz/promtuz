use rusqlite::Connection;

use crate::from_row;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ContactRow {
    pub ipk:           [u8; 32],
    pub name:          String,
    pub added_at:      u64,
    /// The 1:1 MLS group, `None` until the first send creates it.
    pub mls_group_id:  Option<[u8; 32]>,
    /// 0 = pending (Welcome sent, unconfirmed), 1 = paired (proven by an inbound MLS message),
    /// 2 = rejected, 3 = an unaccepted message request.
    pub status:        u8,
    /// Why the pair was rejected (a `DECLINE_*` reason), when `status = 2`.
    pub reject_reason: Option<u8>,
}

from_row!(ContactRow { ipk, name, added_at, mls_group_id, status, reject_reason });

pub(super) const VERSION: i64 = 5;
const SCHEMA: &str = r#"--sql
CREATE TABLE contacts (
    ipk BLOB PRIMARY KEY CHECK(length(ipk) = 32),
    name TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    mls_group_id BLOB CHECK(mls_group_id IS NULL OR length(mls_group_id) = 32),
    status INTEGER NOT NULL DEFAULT 1,
    reject_reason INTEGER
);
"#;

pub fn migrate(conn: &mut Connection) {
    super::prepare(conn, SCHEMA, VERSION, &[]);
}
