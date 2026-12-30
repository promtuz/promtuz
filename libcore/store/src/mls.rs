//! The MLS database: openmls storage (see `mls::storage`) and promtuz's MLS bookkeeping.

use rusqlite::Connection;

pub(super) const VERSION: i64 = 14;
const SCHEMA: &str = r#"--sql
CREATE TABLE mls_storage (
    group_id BLOB NOT NULL,
    key_tag INTEGER NOT NULL,
    sub_key BLOB NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (group_id, key_tag, sub_key)
);
CREATE INDEX idx_mls_storage_group ON mls_storage(group_id);
-- Messages ahead of the group's epoch.
CREATE TABLE mls_epoch_ahead (
    group_id BLOB NOT NULL,
    epoch INTEGER NOT NULL,
    dispatch_id BLOB NOT NULL,
    msg_blob BLOB NOT NULL,
    received_at_ms INTEGER NOT NULL,
    accepted_at_ms INTEGER NOT NULL DEFAULT 0,
    original_dispatch_id BLOB CHECK(original_dispatch_id IS NULL OR length(original_dispatch_id) = 16),
    dispatch_sender BLOB CHECK(dispatch_sender IS NULL OR length(dispatch_sender) = 32),
    PRIMARY KEY (group_id, dispatch_id)
);
CREATE INDEX idx_mls_epoch_ahead_group_epoch ON mls_epoch_ahead(group_id, epoch);
CREATE INDEX idx_mls_epoch_ahead_received ON mls_epoch_ahead(group_id, received_at_ms);
-- `consumed` is 0 unused, 1 taken by a Welcome, 2 retired by rotation.
CREATE TABLE mls_keypackage_stash (
    kp_ref BLOB PRIMARY KEY,
    generated_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    consumed INTEGER NOT NULL DEFAULT 0,
    record_blob BLOB
);
CREATE INDEX idx_mls_kp_stash_unconsumed ON mls_keypackage_stash(consumed, expires_at_ms);
-- Per-group byte totals, kept in step by every storage write.
CREATE TABLE mls_group_size (group_id BLOB PRIMARY KEY, total_bytes INTEGER NOT NULL);
CREATE TABLE mls_branches (
    group_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    parent BLOB,
    epoch INTEGER NOT NULL,
    rank INTEGER NOT NULL,
    commit_hash BLOB NOT NULL,
    commit_blob BLOB,
    snapshot BLOB NOT NULL,
    change_blob BLOB,
    proof BLOB,
    archived_at INTEGER,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(group_id, branch)
);
CREATE INDEX mls_branches_parent ON mls_branches(group_id, parent, rank DESC, commit_hash);
CREATE TABLE mls_recovery_roots (group_id BLOB PRIMARY KEY, branch BLOB NOT NULL);
CREATE TABLE mls_join_history (
    group_id BLOB PRIMARY KEY,
    inviter BLOB NOT NULL,
    history BLOB NOT NULL
);
CREATE TABLE mls_recovery_retries (
    group_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    PRIMARY KEY(group_id,branch)
);
CREATE TABLE mls_replay (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    payload BLOB NOT NULL,
    recipients BLOB NOT NULL,
    wake INTEGER NOT NULL,
    kind INTEGER NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(group_id, dispatch_id)
);
CREATE TABLE mls_dispatch_jobs (
    group_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    recipient BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    kind INTEGER NOT NULL,
    frame BLOB NOT NULL,
    PRIMARY KEY(recipient, dispatch_id)
);
CREATE TABLE mls_dispatch_ids (
    group_id BLOB NOT NULL,
    dispatch_id BLOB PRIMARY KEY,
    logical_id BLOB NOT NULL
);
CREATE TABLE mls_branch_inbox (
    group_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    sender BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    accepted_at_ms INTEGER NOT NULL,
    envelope BLOB NOT NULL,
    received_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(group_id, sender, dispatch_id)
);
CREATE TABLE mls_group_received (
    group_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    sender BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    accepted_at_ms INTEGER NOT NULL,
    payload BLOB NOT NULL,
    applied INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(group_id,sender,dispatch_id)
);
CREATE TABLE mls_migration_consents (
    group_id BLOB NOT NULL,
    branch BLOB NOT NULL,
    who BLOB NOT NULL,
    signature BLOB NOT NULL,
    last_sent INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(group_id,who)
);
CREATE TABLE mls_group_migrations (
    group_id BLOB PRIMARY KEY,
    target BLOB NOT NULL UNIQUE,
    conversation BLOB NOT NULL
);
CREATE TABLE mls_private_conversations (
    group_id BLOB PRIMARY KEY CHECK(length(group_id)=32),
    storage_key BLOB NOT NULL UNIQUE,
    conversation_id BLOB NOT NULL CHECK(length(conversation_id)=16),
    public_key BLOB NOT NULL,
    salt BLOB NOT NULL,
    wrapped_key BLOB NOT NULL,
    complete INTEGER NOT NULL DEFAULT 0
);
-- A hidden chat's sender is sealed into the envelope; `sender` then holds a keyed hash.
CREATE TABLE mls_private_inbox (
    group_id BLOB NOT NULL,
    sender BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    accepted_at_ms INTEGER NOT NULL,
    envelope BLOB NOT NULL,
    hidden INTEGER NOT NULL DEFAULT 0,
    UNIQUE(group_id,sender,dispatch_id)
);
-- Messages that arrived before the Welcome of their group (messaging::early).
CREATE TABLE mls_early_inbox (
    group_id BLOB NOT NULL,
    sender BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    accepted_at_ms INTEGER NOT NULL,
    envelope BLOB NOT NULL,
    held_at INTEGER NOT NULL,
    stranger INTEGER NOT NULL DEFAULT 0,
    UNIQUE(group_id, sender, dispatch_id)
);
"#;

/// From 0.7.0 on, one per version up to [`VERSION`].
const UPGRADES: &[&str] = &["CREATE TABLE mls_early_inbox (
    group_id BLOB NOT NULL,
    sender BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    accepted_at_ms INTEGER NOT NULL,
    envelope BLOB NOT NULL,
    held_at INTEGER NOT NULL,
    stranger INTEGER NOT NULL DEFAULT 0,
    UNIQUE(group_id, sender, dispatch_id)
);"];

pub fn migrate(conn: &mut Connection) {
    super::prepare(conn, SCHEMA, VERSION, UPGRADES);
}
