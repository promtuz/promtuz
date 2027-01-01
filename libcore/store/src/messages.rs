use rusqlite::Connection;
use serde::Deserialize;
use serde::Serialize;

use crate::from_row;
use crate::stores;
use crate::ulid::ULID;
use crate::vault::open_content;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageRow {
    /// ULID string (26 chars, time-sortable)
    pub id: ULID,
    #[serde(with = "serde_bytes")]
    pub conversation_id: [u8; 16],
    /// `None` on our own rows. In a group this is the author named by the MLS leaf credential,
    /// not the envelope sender.
    pub sender_ipk: Option<Vec<u8>>,
    pub content: String,
    /// 1 = sent by us, 0 = received
    pub outgoing: bool,
    pub timestamp: u64,
    /// 0 = pending, 1 = sent, 2 = failed, 3 = delivered, 4 = read, 5 = preparing (not dispatched yet)
    pub status: u8,
    /// Sender-minted 16-byte cross-device dedup key; the ULID `id` stays the row key and sort order.
    pub dispatch_id: Vec<u8>,
    pub edited: bool,
    /// Tombstoned by delete-for-everyone; `content` is cleared.
    pub deleted: bool,
    /// dispatch_id of the message this one quotes (reply). NULL = plain text.
    pub reply_to: Option<Vec<u8>>,
    /// 0 for an ordinary message, else a `SYSTEM_*` code. On a system row `sender_ipk` is who acted
    /// and `content` names the target: a hex IPK for membership events, the new title for a rename.
    pub system: u8,
}

pub const SYSTEM_NONE: u8 = 0;
pub const SYSTEM_ADDED: u8 = 1;
pub const SYSTEM_LEFT: u8 = 2;
pub const SYSTEM_REMOVED: u8 = 3;
pub const SYSTEM_TITLED: u8 = 4;
/// `sender_ipk` called; `content` is `answered:<seconds>`, `missed`, `declined`, `busy`,
/// `unanswered`, `cancelled` or `failed`. `dispatch_id` is the call id, the same on both phones,
/// so each records the call once.
pub const SYSTEM_CALL: u8 = 5;
/// `sender_ipk` changed a member's role; `content` is `<member hex>:<role>`.
pub const SYSTEM_ROLE: u8 = 6;
/// `sender_ipk` changed a group rule; `content` is `<rule>:<0|1>`, the rule
/// being `add`, `edit`, `send` or `appoint`.
pub const SYSTEM_RULES: u8 = 7;
/// `sender_ipk` declined our message request.
pub const SYSTEM_DECLINED: u8 = 8;
/// A group photo revision. Content is "set" or "removed", never the image itself.
pub const SYSTEM_PICTURE: u8 = 9;

impl MessageRow {
    pub fn from_row(row: &rusqlite::Row) -> rusqlite::Result<Self> {
        let conversation_id = row.get("conversation_id")?;
        let stored: String = row.get("content")?;
        let encrypted: bool = row.get("content_private")?;
        let deleted: bool = row.get("deleted")?;
        let content = if encrypted && !(deleted && stored.is_empty()) {
            match open_content(&conversation_id, &stored) {
                Ok(content) => content,
                Err(error) if stores().sessions.read().contains_key(&conversation_id) => {
                    return Err(rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,error.into()));
                }
                Err(_) => String::new(),
            }
        } else { stored };
        Ok(Self { id: row.get("id")?, conversation_id, sender_ipk: row.get("sender_ipk")?, content,
            outgoing: row.get("outgoing")?, timestamp: row.get("timestamp")?, status: row.get("status")?,
            dispatch_id: row.get("dispatch_id")?, edited: row.get("edited")?, deleted: row.get("deleted")?,
            reply_to: row.get("reply_to")?, system: row.get("system")? })
    }
}

impl MessageRow {
    /// Outgoing rows store no sender, so they resolve to `me`.
    pub fn sender(&self, me: &[u8; 32]) -> [u8; 32] {
        self.sender_ipk
            .as_ref()
            .and_then(|v| v.as_slice().try_into().ok())
            .unwrap_or(*me)
    }
}

/// `dispatch_id` names the message and `reactor` the IPK that reacted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionRow {
    #[serde(with = "serde_bytes")]
    pub conversation_id: [u8; 16],
    #[serde(with = "serde_bytes")]
    pub dispatch_id: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub reactor: [u8; 32],
    pub emoji: String,
    pub timestamp: u64,
}

from_row!(ReactionRow { conversation_id, dispatch_id, reactor, emoji, timestamp });

/// A chat of any size. History keys on `id`, minted locally and never changed, because the MLS
/// group behind a chat moves: it is re-created, healed after a restore and adopted on a re-pair.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationRow {
    #[serde(with = "serde_bytes")]
    pub id: [u8; 16],
    pub pinned: bool,
    pub muted: bool,
    /// Newest message already alerted for, in unix seconds. Persisted for the wake drain, which
    /// runs in a fresh process.
    pub alerted_at: u64,
    /// 0 = direct (2 members), 1 = group.
    pub kind: u8,
    /// Group name. Empty for a direct chat, which titles itself from the peer.
    pub title: String,
    /// The MLS group behind this chat now; `None` until a first message creates one.
    pub mls_group_id: Option<Vec<u8>>,
    pub created_at: u64,
    /// Who founded the group; `None` for backfilled and direct conversations.
    pub created_by: Option<Vec<u8>>,
}

from_row!(ConversationRow { id, pinned, muted, alerted_at, kind, title, mls_group_id, created_at, created_by });

/// Both parties of a direct chat, us included, get a row, so every roster reads alike.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberRow {
    #[serde(with = "serde_bytes")]
    pub conversation_id: [u8; 16],
    #[serde(with = "serde_bytes")]
    pub member_ipk:      [u8; 32],
    /// 0 = member, 1 = admin, 2 = owner.
    pub role:            u8,
    pub joined_at:       u64,
    /// Cleared on leave/remove; the row stays so past messages still attribute.
    pub active: bool,
}

from_row!(MemberRow { conversation_id, member_ipk, role, joined_at, active });

pub(super) const VERSION: i64 = 55;
const SCHEMA: &str = r#"--sql
CREATE TABLE conversations (
    id BLOB PRIMARY KEY CHECK(length(id) = 16),
    kind INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL DEFAULT '',
    mls_group_id BLOB CHECK(mls_group_id IS NULL OR length(mls_group_id) = 32),
    created_at INTEGER NOT NULL DEFAULT 0,
    created_by BLOB CHECK(created_by IS NULL OR length(created_by) = 32),
    pinned INTEGER NOT NULL DEFAULT 0,
    muted INTEGER NOT NULL DEFAULT 0,
    alerted_at INTEGER NOT NULL DEFAULT 0,
    group_state BLOB
) WITHOUT ROWID;
CREATE UNIQUE INDEX idx_conversations_group
    ON conversations(mls_group_id)
    WHERE mls_group_id IS NOT NULL;
CREATE TABLE conversation_members (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    member_ipk BLOB NOT NULL CHECK(length(member_ipk) = 32),
    role INTEGER NOT NULL DEFAULT 0,
    joined_at INTEGER NOT NULL DEFAULT 0,
    active INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (conversation_id, member_ipk)
) WITHOUT ROWID;
CREATE INDEX idx_conv_members_ipk ON conversation_members(member_ipk);
CREATE TABLE reactions (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    dispatch_id BLOB NOT NULL,
    reactor BLOB NOT NULL CHECK(length(reactor) = 32),
    emoji TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, dispatch_id, reactor, emoji)
) WITHOUT ROWID;
CREATE INDEX idx_reactions_msg ON reactions(conversation_id, dispatch_id);
-- The newest incoming dispatch_id the user has read.
CREATE TABLE read_state (
    conversation_id BLOB PRIMARY KEY CHECK(length(conversation_id) = 16),
    upto_dispatch_id BLOB NOT NULL
) WITHOUT ROWID;
CREATE TABLE member_read_state (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    member_ipk BLOB NOT NULL CHECK(length(member_ipk) = 32),
    upto_dispatch_id BLOB NOT NULL,
    PRIMARY KEY (conversation_id, member_ipk)
) WITHOUT ROWID;
-- Dispatches already decrypted, whose keys the ratchet has spent. Other homes redeliver them.
CREATE TABLE seen_dispatch (
    sender_ipk BLOB NOT NULL CHECK(length(sender_ipk) = 32),
    dispatch_id BLOB NOT NULL,
    seen_at INTEGER NOT NULL,
    PRIMARY KEY (sender_ipk, dispatch_id)
) WITHOUT ROWID;
CREATE TABLE message_media (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    dispatch_id BLOB NOT NULL,
    kind INTEGER NOT NULL,
    group_id BLOB,
    mime TEXT NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    size INTEGER NOT NULL DEFAULT 0,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    blob BLOB,
    thumb BLOB,
    file_id BLOB,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    sticker BLOB,
    PRIMARY KEY (conversation_id, dispatch_id)
);
-- Names peers give themselves, keyed by person. Ranks below `contacts.name`.
CREATE TABLE peer_names (
    ipk BLOB PRIMARY KEY CHECK(length(ipk) = 32),
    name TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE app_prefs (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE sticker_packs (
    pack_id BLOB PRIMARY KEY CHECK(length(pack_id) = 16),
    store_id INTEGER NOT NULL,
    token BLOB NOT NULL CHECK(length(token) = 32),
    creator BLOB NOT NULL CHECK(length(creator) = 32),
    version INTEGER NOT NULL,
    name TEXT NOT NULL,
    added_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE stickers (
    pack_id BLOB NOT NULL,
    sticker_id BLOB NOT NULL CHECK(length(sticker_id) = 32),
    position INTEGER NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    PRIMARY KEY (pack_id, sticker_id)
) WITHOUT ROWID;
CREATE TABLE sticker_labels (
    pack_id BLOB NOT NULL,
    sticker_id BLOB NOT NULL CHECK(length(sticker_id) = 32),
    name TEXT NOT NULL,
    emoji TEXT NOT NULL,
    PRIMARY KEY (pack_id, sticker_id)
) WITHOUT ROWID;
CREATE TABLE sticker_recents (
    pack_id BLOB NOT NULL,
    sticker_id BLOB NOT NULL,
    used_at INTEGER NOT NULL,
    PRIMARY KEY (pack_id, sticker_id)
) WITHOUT ROWID;
CREATE TABLE sticker_uploads (
    pack_id BLOB PRIMARY KEY CHECK(length(pack_id) = 16),
    payload BLOB NOT NULL
) WITHOUT ROWID;
-- A separate table, since a picture must not mint a name row.
CREATE TABLE peer_avatars (
    ipk BLOB PRIMARY KEY CHECK(length(ipk) = 32),
    avif BLOB,
    updated_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE peer_profiles (
    ipk BLOB PRIMARY KEY CHECK(length(ipk) = 32),
    name TEXT NOT NULL,
    bio TEXT NOT NULL,
    card BLOB NOT NULL
) WITHOUT ROWID;
-- The revision stays when the picture is removed, so a delayed upload cannot resurrect it.
CREATE TABLE group_pictures (
    conversation_id BLOB PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    avif BLOB
) WITHOUT ROWID;
-- A delete may arrive before its post. Scoped by author so no member can reserve another's
-- target id; it survives clearing history.
CREATE TABLE message_deletions (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    sender_ipk BLOB NOT NULL CHECK(length(sender_ipk) = 32),
    dispatch_id BLOB NOT NULL CHECK(length(dispatch_id) = 16),
    PRIMARY KEY(conversation_id, sender_ipk, dispatch_id)
) WITHOUT ROWID;
CREATE TABLE attachment_sharing (
    grant_id BLOB PRIMARY KEY CHECK(length(grant_id) = 32),
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    group_id BLOB NOT NULL CHECK(length(group_id) = 32),
    author BLOB NOT NULL CHECK(length(author) = 32),
    message_id BLOB NOT NULL CHECK(length(message_id) = 16),
    file_id BLOB NOT NULL CHECK(length(file_id) = 32),
    size INTEGER NOT NULL CHECK(size >= 0),
    expires_at INTEGER NOT NULL CHECK(expires_at >= 0),
    recipients BLOB NOT NULL,
    control_id BLOB CHECK(control_id IS NULL OR length(control_id) = 16),
    UNIQUE(conversation_id, author, message_id)
) WITHOUT ROWID;
CREATE INDEX attachment_sharing_file ON attachment_sharing(file_id);
CREATE TABLE attachment_sharing_revocations (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    author BLOB NOT NULL CHECK(length(author) = 32),
    message_id BLOB NOT NULL CHECK(length(message_id) = 16),
    PRIMARY KEY(conversation_id, author, message_id)
) WITHOUT ROWID;
-- Consumed by the first send.
CREATE TABLE attachment_sharing_intents (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE message_audiences (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    complete INTEGER NOT NULL DEFAULT 1
) WITHOUT ROWID;
CREATE TABLE message_recipients (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    member BLOB NOT NULL CHECK(length(member)=32),
    send_status INTEGER NOT NULL DEFAULT 0,
    sent_at INTEGER,
    delivered_at INTEGER,
    read_at INTEGER,
    legacy_status INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(message_id,member)
) WITHOUT ROWID;
CREATE TABLE receipt_peers (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id)=16),
    member BLOB NOT NULL CHECK(length(member)=32),
    PRIMARY KEY(conversation_id,member)
) WITHOUT ROWID;
CREATE TABLE incoming_receipts (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    delivered_at INTEGER,
    read_at INTEGER,
    is_read INTEGER NOT NULL DEFAULT 0,
    pending INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE group_events (
    conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    change_id BLOB NOT NULL,
    PRIMARY KEY(conversation_id, change_id)
) WITHOUT ROWID;
CREATE INDEX idx_media_file ON message_media(file_id) WHERE file_id IS NOT NULL;
CREATE INDEX idx_incoming_pending ON incoming_receipts(message_id) WHERE pending=1;
CREATE INDEX idx_incoming_unread ON incoming_receipts(message_id) WHERE is_read=0;
CREATE TABLE profile_fields (
    owner BLOB NOT NULL,
    field INTEGER NOT NULL,
    object BLOB NOT NULL,
    version INTEGER NOT NULL,
    withdrawn INTEGER NOT NULL,
    PRIMARY KEY(owner, field)
);
CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    sender_ipk BLOB CHECK(sender_ipk IS NULL OR length(sender_ipk) = 32),
    content TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    timestamp INTEGER NOT NULL,
    status INTEGER NOT NULL DEFAULT 0,
    dispatch_id BLOB NOT NULL CHECK(length(dispatch_id) = 16),
    edited INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    reply_to BLOB,
    system INTEGER NOT NULL DEFAULT 0,
    notification_seen INTEGER NOT NULL DEFAULT 1,
    group_change BLOB,
    content_private INTEGER NOT NULL DEFAULT 0,
    forwarded_from TEXT,
    accepted_at_ms INTEGER
);
CREATE INDEX idx_messages_conv ON messages(conversation_id, id DESC);
CREATE UNIQUE INDEX idx_messages_dedup ON messages(conversation_id, dispatch_id);
CREATE INDEX idx_messages_notification_pending
    ON messages(conversation_id)
    WHERE notification_seen = 0 AND outgoing = 0 AND deleted = 0;
CREATE INDEX idx_messages_dispatch ON messages(dispatch_id);
CREATE TABLE message_media_renditions (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    dispatch_id BLOB NOT NULL,
    rendition INTEGER NOT NULL CHECK(rendition = 1),
    mime TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    size INTEGER NOT NULL,
    file_id BLOB NOT NULL CHECK(length(file_id) = 32),
    PRIMARY KEY (conversation_id, dispatch_id, rendition),
    FOREIGN KEY (conversation_id, dispatch_id) REFERENCES message_media(conversation_id, dispatch_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX idx_media_rendition_file ON message_media_renditions(file_id);
CREATE TABLE message_media_preparations (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id) = 16),
    dispatch_id BLOB NOT NULL CHECK(length(dispatch_id) = 16),
    details BLOB NOT NULL,
    PRIMARY KEY (conversation_id, dispatch_id),
    FOREIGN KEY (conversation_id, dispatch_id) REFERENCES message_media(conversation_id, dispatch_id) ON DELETE CASCADE
) WITHOUT ROWID;
-- A hidden chat's person lives in `vault` while it is locked; `marker` recognizes them again.
-- `unlock_key` is the code sealed by a biometric Keystore key, opaque here.
CREATE TABLE private_conversations (
    conversation_id BLOB PRIMARY KEY CHECK(length(conversation_id)=16),
    salt BLOB NOT NULL,
    public_key BLOB NOT NULL,
    wrapped_key BLOB NOT NULL,
    pin INTEGER NOT NULL DEFAULT 0,
    owner BLOB,
    hidden INTEGER NOT NULL DEFAULT 0,
    vault BLOB,
    marker BLOB,
    tag TEXT,
    locked_at INTEGER,
    auto_lock INTEGER NOT NULL DEFAULT 0,
    notify INTEGER NOT NULL DEFAULT 0,
    ring INTEGER NOT NULL DEFAULT 0,
    screenshots INTEGER NOT NULL DEFAULT 0,
    reset INTEGER NOT NULL DEFAULT 1,
    reset_auth INTEGER NOT NULL DEFAULT 0,
    unlock_key BLOB,
    sync_key BLOB,
    wrap_aad BLOB
);
CREATE TABLE private_reactions (
    id INTEGER PRIMARY KEY,
    conversation_id BLOB NOT NULL,
    operation BLOB NOT NULL
);
CREATE TRIGGER message_private_insert AFTER INSERT ON messages
BEGIN
    UPDATE messages SET content_private=EXISTS(SELECT 1 FROM private_conversations WHERE conversation_id=NEW.conversation_id) WHERE id=NEW.id;
END;
CREATE TRIGGER message_private_update AFTER UPDATE OF content ON messages
BEGIN
    UPDATE messages SET content_private=EXISTS(SELECT 1 FROM private_conversations WHERE conversation_id=NEW.conversation_id) WHERE id=NEW.id;
END;
CREATE TABLE private_files (
    conversation_id BLOB NOT NULL CHECK(length(conversation_id)=16),
    file_id BLOB NOT NULL CHECK(length(file_id)=32),
    path TEXT NOT NULL UNIQUE,
    details BLOB NOT NULL,
    complete INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(conversation_id,file_id)
) WITHOUT ROWID;
CREATE TABLE private_file_refs (
    conversation_id BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    file_id BLOB NOT NULL,
    PRIMARY KEY(conversation_id,dispatch_id,file_id),
    FOREIGN KEY(conversation_id,dispatch_id) REFERENCES message_media(conversation_id,dispatch_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TRIGGER message_forward_tombstone AFTER UPDATE OF deleted ON messages WHEN NEW.deleted=1 AND NEW.forwarded_from IS NOT NULL
BEGIN
    UPDATE messages SET forwarded_from=NULL WHERE id=NEW.id;
END;
-- Media sent before it is processed: the message row exists and this says how to finish it.
CREATE TABLE send_jobs (
    conversation_id BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    source TEXT NOT NULL,
    mime TEXT NOT NULL,
    name TEXT NOT NULL,
    quality INTEGER NOT NULL,
    announced INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (conversation_id, dispatch_id)
);
-- The canonical copy of what our devices sync (spec 7.2); app tables are written from it.
CREATE TABLE sync_state (
    collection INTEGER NOT NULL,
    key BLOB NOT NULL,
    value BLOB NOT NULL,
    deleted INTEGER NOT NULL,
    hlc INTEGER NOT NULL,
    origin INTEGER NOT NULL,
    PRIMARY KEY (collection, key)
) WITHOUT ROWID;
-- Chats a new device was not seated in at its snapshot, and the newest message then (8.2).
CREATE TABLE snapshot_cuts (
    device_id INTEGER NOT NULL,
    conversation_id BLOB NOT NULL,
    after_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (device_id, conversation_id)
) WITHOUT ROWID;
-- One Saved Messages chat, however many paths race to make it.
CREATE UNIQUE INDEX idx_conversations_saved ON conversations(kind) WHERE kind = 2;
CREATE TABLE voices_unplayed (
    conversation_id BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    PRIMARY KEY (conversation_id, dispatch_id),
    FOREIGN KEY (conversation_id, dispatch_id) REFERENCES messages(conversation_id, dispatch_id) ON DELETE CASCADE
) WITHOUT ROWID;
-- What the links in messages show. The post may still be on its way.
CREATE TABLE link_previews (
    conversation_id BLOB NOT NULL,
    dispatch_id BLOB NOT NULL,
    author BLOB NOT NULL,
    url TEXT NOT NULL,
    video INTEGER NOT NULL,
    title TEXT NOT NULL,
    text TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    secs INTEGER NOT NULL,
    large INTEGER NOT NULL,
    color INTEGER,
    image BLOB NOT NULL,
    PRIMARY KEY (conversation_id, dispatch_id, author)
);
CREATE TRIGGER link_preview_tombstone AFTER UPDATE OF deleted ON messages WHEN NEW.deleted=1
BEGIN
    DELETE FROM link_previews WHERE conversation_id=NEW.conversation_id AND dispatch_id=NEW.dispatch_id;
END;
CREATE TRIGGER link_preview_gone AFTER DELETE ON messages
BEGIN
    DELETE FROM link_previews WHERE conversation_id=OLD.conversation_id AND dispatch_id=OLD.dispatch_id;
END;
CREATE TRIGGER link_preview_deletion AFTER INSERT ON message_deletions
BEGIN
    DELETE FROM link_previews WHERE conversation_id=NEW.conversation_id AND dispatch_id=NEW.dispatch_id AND author=NEW.sender_ipk;
END;
"#;

/// The tables whose commits the client watches.
pub(super) const WATCHED: &[&str] = &[
    "messages",
    "message_recipients",
    "message_audiences",
    "receipt_peers",
    "incoming_receipts",
    "reactions",
    "message_media",
    "message_media_renditions",
    "message_media_preparations",
    "voices_unplayed",
    "link_previews",
    "conversations",
    "conversation_members",
    "peer_names",
    "peer_avatars",
    "peer_profiles",
    "prefs",
    "group_pictures",
    "sticker_packs",
    "stickers",
    "sticker_recents",
    "sticker_labels",
];

/// From 0.7.0 on, one per version up to [`VERSION`].
const UPGRADES: &[&str] = &[
    "ALTER TABLE private_conversations ADD COLUMN sync_key BLOB;
     ALTER TABLE private_conversations ADD COLUMN wrap_aad BLOB;",
    "CREATE TABLE voices_unplayed (
        conversation_id BLOB NOT NULL,
        dispatch_id BLOB NOT NULL,
        PRIMARY KEY (conversation_id, dispatch_id),
        FOREIGN KEY (conversation_id, dispatch_id) REFERENCES messages(conversation_id, dispatch_id) ON DELETE CASCADE
    ) WITHOUT ROWID;",
    "CREATE TABLE link_previews (
        conversation_id BLOB NOT NULL,
        dispatch_id BLOB NOT NULL,
        author BLOB NOT NULL,
        url TEXT NOT NULL,
        video INTEGER NOT NULL,
        title TEXT NOT NULL,
        text TEXT NOT NULL,
        width INTEGER NOT NULL,
        height INTEGER NOT NULL,
        secs INTEGER NOT NULL,
        large INTEGER NOT NULL,
        color INTEGER,
        image BLOB NOT NULL,
        PRIMARY KEY (conversation_id, dispatch_id, author)
    );
    CREATE TRIGGER link_preview_tombstone AFTER UPDATE OF deleted ON messages WHEN NEW.deleted=1
    BEGIN
        DELETE FROM link_previews WHERE conversation_id=NEW.conversation_id AND dispatch_id=NEW.dispatch_id;
    END;
    CREATE TRIGGER link_preview_gone AFTER DELETE ON messages
    BEGIN
        DELETE FROM link_previews WHERE conversation_id=OLD.conversation_id AND dispatch_id=OLD.dispatch_id;
    END;
    CREATE TRIGGER link_preview_deletion AFTER INSERT ON message_deletions
    BEGIN
        DELETE FROM link_previews WHERE conversation_id=NEW.conversation_id AND dispatch_id=NEW.dispatch_id AND author=NEW.sender_ipk;
    END;",
    "CREATE TABLE sticker_labels (
        pack_id BLOB NOT NULL,
        sticker_id BLOB NOT NULL CHECK(length(sticker_id) = 32),
        name TEXT NOT NULL,
        emoji TEXT NOT NULL,
        PRIMARY KEY (pack_id, sticker_id)
    ) WITHOUT ROWID;",
];

pub fn migrate(conn: &mut Connection) {
    super::prepare(conn, SCHEMA, VERSION, UPGRADES);
    // Profile withdrawals and privacy policies must not roll back after power loss.
    conn.pragma_update(None, "synchronous", "FULL").expect("durable message/profile state");
}
