use anyhow::{Result, anyhow};
use hpke_rs::{Hpke, HpkePrivateKey, HpkePublicKey, Mode};
use hpke_rs_crypto::types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
use hpke_rs_rust_crypto::HpkeRustCrypto;
use rusqlite::{Connection, OptionalExtension};

use crate::all;
use crate::stores;

pub const PREFIX: &str = "pz-private-v1:";
const DOMAIN: &[u8] = b"promtuz-private-history-v1";
pub fn is_private_tx(conn: &Connection, conv: &[u8; 16]) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM private_conversations WHERE conversation_id=?1)",
        [conv],
        |r| r.get(0),
    )?)
}
pub fn seal_bytes_tx(conn: &Connection, conv: &[u8; 16], bytes: &[u8]) -> Result<Vec<u8>> {
    let public: Option<Vec<u8>> = conn
        .query_row(
            "SELECT public_key FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| r.get(0),
        )
        .optional()?;
    let Some(public) = public else { return Ok(bytes.to_vec()) };
    seal_with_public(conv, &public, bytes)
}
pub fn seal_with_public(conv: &[u8; 16], public: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let (enc, cipher) = hpke()
        .seal(&HpkePublicKey::new(public.to_vec()), DOMAIN, conv, bytes, None, None, None)
        .map_err(|_| anyhow!("private encryption failed"))?;
    Ok([PREFIX.as_bytes(), &postcard::to_allocvec(&(enc, cipher))?].concat())
}
pub fn open_bytes(conv: &[u8; 16], bytes: &[u8]) -> Result<Vec<u8>> {
    let cipher = bytes
        .strip_prefix(PREFIX.as_bytes())
        .ok_or_else(|| anyhow!("invalid private ciphertext"))?;
    let sessions = stores().sessions.read();
    let key = sessions.get(conv).ok_or_else(|| anyhow!("Chat is locked"))?;
    let (enc, cipher): (Vec<u8>, Vec<u8>) = postcard::from_bytes(cipher)?;
    hpke()
        .open(&enc, &HpkePrivateKey::new(key.to_vec()), DOMAIN, conv, &cipher, None, None, None)
        .map_err(|_| anyhow!("private decryption failed"))
}
pub fn open_if_sealed(conv: &[u8; 16], bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.starts_with(PREFIX.as_bytes()) { open_bytes(conv, bytes) } else { Ok(bytes.to_vec()) }
}
pub fn seal_tx(conn: &Connection, conv: &[u8; 16], content: &str) -> Result<String> {
    if !is_private_tx(conn, conv)? {
        return Ok(content.into());
    }
    Ok(format!("{PREFIX}{}", hex::encode(seal_bytes_tx(conn, conv, content.as_bytes())?)))
}
pub fn open_content(conv: &[u8; 16], content: &str) -> Result<String> {
    let cipher = content
        .strip_prefix(PREFIX)
        .ok_or_else(|| anyhow!("invalid private message ciphertext"))?;
    Ok(String::from_utf8(open_bytes(conv, &hex::decode(cipher)?)?)?)
}
pub fn open_text_if_sealed(conv: &[u8; 16], text: String) -> Result<String> {
    if text.starts_with(PREFIX) { open_content(conv, &text) } else { Ok(text) }
}
pub fn ids_tx(conn: &Connection) -> Result<Vec<[u8; 16]>> {
    Ok(all(conn, "SELECT conversation_id FROM private_conversations", [], |r| r.get(0))?)
}
pub fn hpke() -> Hpke<HpkeRustCrypto> {
    Hpke::new(
        Mode::Base,
        KemAlgorithm::DhKem25519,
        KdfAlgorithm::HkdfSha256,
        AeadAlgorithm::ChaCha20Poly1305,
    )
}
