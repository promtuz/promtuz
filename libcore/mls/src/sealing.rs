//! Rows of a locked chat are sealed to its key; every other chat passes through unchanged.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub fn metadata(conn: &Connection, key: &[u8], storage: bool) -> Result<Option<([u8; 16], Vec<u8>)>> {
    let sql = if storage {
        "SELECT conversation_id,public_key FROM mls_private_conversations WHERE storage_key=?1"
    } else {
        "SELECT conversation_id,public_key FROM mls_private_conversations WHERE group_id=?1"
    };
    Ok(conn.query_row(sql, [key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}
pub fn seal_storage(conn: &Connection, key: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    seal(conn, key, bytes, true)
}
pub fn open_storage(conn: &Connection, key: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    open(conn, key, bytes, true)
}
pub fn seal_payload(conn: &Connection, gid: &[u8; 32], bytes: &[u8]) -> Result<Vec<u8>> {
    seal(conn, gid, bytes, false)
}
pub fn open_payload(conn: &Connection, gid: &[u8; 32], bytes: &[u8]) -> Result<Vec<u8>> {
    open(conn, gid, bytes, false)
}
fn seal(conn: &Connection, key: &[u8], bytes: &[u8], storage: bool) -> Result<Vec<u8>> {
    let Some((conv, public)) = metadata(conn, key, storage)? else { return Ok(bytes.to_vec()) };
    store::vault::seal_with_public(&conv, &public, bytes)
}
fn open(conn: &Connection, key: &[u8], bytes: &[u8], storage: bool) -> Result<Vec<u8>> {
    let Some((conv, _)) = metadata(conn, key, storage)? else { return Ok(bytes.to_vec()) };
    store::vault::open_bytes(&conv, bytes)
}
pub fn sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(b"pz-private-v1:")
}
