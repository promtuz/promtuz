//! What was written in a chat and not sent. It stays on this device, and a locked chat has none.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::Connection;
use serde::Deserialize;
use serde::Serialize;

use crate::data::app_prefs;
use crate::state::core;

/// Backups leave out what starts with `desktop_`.
const PREFIX: &str = "desktop_draft:";

#[derive(Default, Serialize, Deserialize)]
pub struct Draft {
    pub text:  String,
    pub reply: Option<Reply>,
    pub voice: Option<Voice>,
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub id:       String,
    pub dispatch: Vec<u8>,
    pub name:     String,
    pub text:     String,
}

#[derive(Serialize, Deserialize)]
pub struct Voice {
    pub data: Vec<u8>,
    pub ms:   u32,
    pub loud: Vec<f32>,
}

fn key(conversation: &[u8]) -> String {
    format!("{PREFIX}{}", hex::encode(conversation))
}

pub fn set(conversation: &[u8; 16], draft: Option<&Draft>) -> Result<()> {
    let conn = core().db.messages().lock();
    match draft {
        Some(draft) if exists(&conn, conversation)? && !crate::privacy::is_private_tx(&conn, conversation)? => {
            app_prefs::set_tx(&conn, &key(conversation), &hex::encode(postcard::to_allocvec(draft)?))
        },
        _ => remove_tx(&conn, conversation),
    }
}

/// One that is written as its chat is deleted would stay for good.
fn exists(conn: &Connection, conversation: &[u8; 16]) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM conversations WHERE id = ?1)", [conversation], |r| r.get(0))?)
}

pub fn remove_tx(conn: &Connection, conversation: &[u8; 16]) -> Result<()> {
    app_prefs::remove_tx(conn, &key(conversation))
}

pub fn all() -> HashMap<Vec<u8>, Draft> {
    let read = |(key, value): (String, String)| {
        let id = hex::decode(key.strip_prefix(PREFIX)?).ok()?;
        Some((id, postcard::from_bytes(&hex::decode(value).ok()?).ok()?))
    };
    app_prefs::with_prefix(PREFIX).into_iter().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn locking_or_deleting_a_chat_takes_its_draft_and_a_locked_one_gets_none() {
        let scope = crate::test_support::ScopedCore::new();
        let (locked, gone) = ([1; 16], [2; 16]);
        let draft = Draft { text: "not yet".into(), ..Default::default() };
        for id in [locked, gone] {
            scope.core.db.messages().lock().execute("INSERT INTO conversations(id) VALUES(?1)", [id]).unwrap();
            set(&id, Some(&draft)).unwrap();
        }
        assert_eq!(all()[&locked.to_vec()].text, "not yet");
        crate::privacy::lock(&locked, "a code").unwrap();
        set(&locked, Some(&draft)).unwrap();
        crate::data::conversation::Conversation::delete(&gone).unwrap();
        set(&gone, Some(&draft)).unwrap();
        assert!(all().is_empty());
    }
}
