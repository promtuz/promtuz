use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use rusqlite::Connection;
use rusqlite::params;
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub ipk: String,
    pub persona: String,
    pub bio: String,
    pub created_at: i64,
}

pub struct Store {
    conn: Connection,
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .with_context(|| format!("secure {}", dir.display()))?;
        let accounts = dir.join("accounts");
        std::fs::create_dir_all(&accounts)?;
        std::fs::set_permissions(&accounts, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let db_path = dir.join("sim.db");
        let sidecars = [dir.join("sim.db-wal"), dir.join("sim.db-shm")];
        for side in &sidecars {
            if side.exists() {
                std::fs::set_permissions(
                    side,
                    std::os::unix::fs::PermissionsExt::from_mode(0o600),
                )?;
            }
        }
        let conn = Connection::open(&db_path)?;
        std::fs::set_permissions(&db_path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                ipk TEXT NOT NULL UNIQUE,
                persona TEXT NOT NULL,
                bio TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS memories (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id TEXT NOT NULL,
                text TEXT NOT NULL,
                importance INTEGER NOT NULL,
                created_tick INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS ticks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                started_at INTEGER NOT NULL,
                summary TEXT NOT NULL DEFAULT '',
                raw TEXT NOT NULL DEFAULT '',
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                tokens_cached INTEGER NOT NULL DEFAULT 0,
                error TEXT
            );
            CREATE TABLE IF NOT EXISTS actions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tick INTEGER NOT NULL,
                ts INTEGER NOT NULL,
                account_id TEXT,
                action TEXT NOT NULL,
                ok INTEGER NOT NULL,
                result TEXT NOT NULL
            );",
        )?;
        for (table, column, definition) in [
            ("accounts", "bio", "TEXT NOT NULL DEFAULT ''"),
            ("ticks", "tokens_cached", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            let exists: i64 = conn.query_row(
                "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |r| r.get(0),
            )?;
            if exists == 0 {
                conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"), [])?;
            }
        }
        for side in &sidecars {
            if side.exists() {
                std::fs::set_permissions(
                    side,
                    std::os::unix::fs::PermissionsExt::from_mode(0o600),
                )?;
            }
        }
        Ok(Self { conn, dir: dir.to_path_buf() })
    }

    pub fn account_dir(&self, id: &str) -> PathBuf {
        self.dir.join("accounts").join(id)
    }

    pub fn log_path(&self, id: &str) -> PathBuf {
        self.dir.join("logs").join(format!("{id}.log"))
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    pub fn add_account(
        &self, id: &str, name: &str, ipk: &str, persona: &str, bio: &str, created_at: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO accounts (id, name, ipk, persona, bio, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, ipk, persona, bio, created_at],
        )?;
        Ok(())
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, ipk, persona, bio, created_at FROM accounts ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                name: r.get(1)?,
                ipk: r.get(2)?,
                persona: r.get(3)?,
                bio: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn account(&self, id: &str) -> Result<Account> {
        self.conn
            .query_row(
                "SELECT id, name, ipk, persona, bio, created_at FROM accounts WHERE id = ?1",
                params![id],
                |r| {
                    Ok(Account {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        ipk: r.get(2)?,
                        persona: r.get(3)?,
                        bio: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => anyhow!("unknown account {id}"),
                other => other.into(),
            })
    }

    pub fn set_account_name(&self, id: &str, name: &str) -> Result<()> {
        self.conn.execute("UPDATE accounts SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    pub fn set_account_bio(&self, id: &str, bio: &str) -> Result<()> {
        self.conn.execute("UPDATE accounts SET bio = ?2 WHERE id = ?1", params![id, bio])?;
        Ok(())
    }

    pub fn add_memory(
        &self, account_id: &str, text: &str, importance: u8, tick: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO memories (account_id, text, importance, created_tick) VALUES (?1, ?2, ?3, ?4)",
            params![account_id, text, importance.clamp(1, 5), tick],
        )?;
        Ok(())
    }

    pub fn memories_for(
        &self, account_id: &str, current_tick: i64, limit: usize,
    ) -> Result<Vec<String>> {
        let min_tick = current_tick - 140;
        let mut stmt = self.conn.prepare(
            "SELECT text, importance, created_tick FROM memories WHERE account_id = ?1 AND created_tick >= ?2 ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![account_id, min_tick], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })?;
        let mut scored: Vec<(i64, i64, String)> = rows
            .filter_map(|r| r.ok())
            .filter_map(|(text, importance, created_tick)| {
                let age = (current_tick - created_tick).max(0);
                let score = importance as i64 * 100 - age * 3;
                (score >= 80).then_some((score, created_tick, text))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        scored.truncate(limit);
        Ok(scored.into_iter().map(|(_, _, text)| text).collect())
    }

    pub fn start_tick(&self, started_at: i64) -> Result<i64> {
        self.conn.execute("INSERT INTO ticks (started_at) VALUES (?1)", params![started_at])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_tick(
        &self, id: i64, summary: &str, raw: &str, tokens_in: u32, tokens_out: u32,
        tokens_cached: u32, error: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE ticks SET summary = ?2, raw = ?3, tokens_in = ?4, tokens_out = ?5, tokens_cached = ?6, error = ?7 WHERE id = ?1",
            params![
                id,
                truncate(summary, 300),
                truncate(raw, 4000),
                tokens_in,
                tokens_out,
                tokens_cached,
                error
            ],
        )?;
        Ok(())
    }

    pub fn log_action(
        &self, tick: i64, account_id: Option<&str>, action: &Value, ok: bool, result: &str,
    ) -> Result<()> {
        let ts = now_secs();
        self.conn.execute(
            "INSERT INTO actions (tick, ts, account_id, action, ok, result) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                tick,
                ts,
                account_id,
                action.to_string(),
                ok as i64,
                truncate(result, 1000)
            ],
        )?;
        let append = || -> Result<()> {
            let path = self.dir.join("actions.log");
            let mut file = OpenOptions::new().create(true).append(true).mode(0o600).open(&path)?;
            let _ = std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600));
            let line = format!(
                "tick={tick} ts={ts} account={} ok={ok} {} -> {}",
                account_id.unwrap_or("-"),
                describe_action(action),
                result
            );
            writeln!(file, "{}", one_line(&line))?;
            Ok(())
        };
        if let Err(e) = append() {
            eprintln!("sim: append actions.log: {e:#}");
        }
        Ok(())
    }

    pub fn summaries_for_prompt(&self, current_tick: i64, max_chars: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, summary FROM ticks WHERE id < ?1 AND summary != '' AND error IS NULL ORDER BY id DESC LIMIT 24",
        )?;
        let rows =
            stmt.query_map([current_tick], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        let mut used = 0;
        for row in rows {
            let (id, summary) = row?;
            let line = format!("t{id}: {}", truncate(summary.trim(), 240));
            let cost = line.chars().count() + 1;
            if used + cost > max_chars {
                break;
            }
            used += cost;
            out.push(line);
        }
        Ok(out)
    }

    pub fn log_lines(&self, limit: usize) -> Result<Vec<Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, started_at, summary, raw, tokens_in, tokens_out, tokens_cached, error FROM ticks ORDER BY id DESC LIMIT ?1",
        )?;
        let ticks = stmt
            .query_map([limit as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (id, started_at, summary, raw, tin, tout, tcached, error) in ticks {
            let mut stmt = self.conn.prepare(
                "SELECT ts, account_id, action, ok, result FROM actions WHERE tick = ?1 ORDER BY id",
            )?;
            let actions: Vec<Value> = stmt
                .query_map([id], |r| {
                    Ok(serde_json::json!({
                        "ts": r.get::<_, i64>(0)?,
                        "account": r.get::<_, Option<String>>(1)?,
                        "action": serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or(Value::Null),
                        "ok": r.get::<_, i64>(3)? != 0,
                        "result": r.get::<_, String>(4)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out.push(serde_json::json!({
                "tick": id,
                "started_at": started_at,
                "summary": summary,
                "raw": raw,
                "tokens_in": tin,
                "tokens_out": tout,
                "tokens_cached": tcached,
                "error": error,
                "actions": actions,
            }));
        }
        Ok(out)
    }
}

pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn describe_action(action: &Value) -> String {
    let Some(object) = action.as_object() else { return one_line(&action.to_string()) };
    let keys = [
        "who", "do", "at", "chat", "to", "person", "msg", "reply", "emoji", "add", "everyone",
        "title", "members", "name", "bio", "on", "why", "text",
    ];
    let mut parts = Vec::new();
    for key in keys {
        if let Some(value) = object.get(key) {
            parts.push(format!("{key}={}", one_line(&value.to_string())));
        }
    }
    for (key, value) in object {
        if !keys.contains(&key.as_str()) {
            parts.push(format!("{}={}", one_line(key), one_line(&value.to_string())));
        }
    }
    parts.join(" ")
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_importance_memories_fade_before_important_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.add_memory("mira", "maybe lunch", 1, 1).unwrap();
        store.add_memory("mira", "Ben owes me an apology", 5, 1).unwrap();
        assert_eq!(store.memories_for("mira", 1, 10).unwrap().len(), 2);
        let late = store.memories_for("mira", 40, 10).unwrap();
        assert_eq!(late, ["Ben owes me an apology"]);
        assert_eq!(store.memories_for("mira", 141, 10).unwrap(), ["Ben owes me an apology"]);
        assert!(store.memories_for("mira", 142, 10).unwrap().is_empty());
        let early = store.memories_for("mira", 30, 10).unwrap();
        assert_eq!(early.len(), 1);
        assert!(early[0].contains("apology"));
        for i in 0..210 {
            store.add_memory("mira", &format!("noise {i}"), 1, 2).unwrap();
        }
        let mixed = store.memories_for("mira", 3, 10).unwrap();
        assert!(mixed.iter().any(|m| m.contains("apology")));
    }

    #[test]
    fn plaintext_action_log_escapes_newlines_and_survives_append_failure() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let action = serde_json::json!({
            "who": "mira\nok=true",
            "do": "read",
            "bad\nkey\u{1b}": "x"
        });
        store.log_action(3, Some("mira\nforged\u{1b}"), &action, false, "err\nnext").unwrap();
        let path = dir.path().join("actions.log");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(
            text.contains("\\n")
                && text.contains("bad\\nkey\\u001b=")
                && text.contains("forged\\u001b"),
            "{text}"
        );

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        store
            .log_action(4, Some("mira"), &serde_json::json!({ "do": "read" }), true, "read")
            .unwrap();
        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM actions WHERE tick = 4", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }
}
