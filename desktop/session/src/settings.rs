//! What Settings shows of core, and how it changes it.

use std::collections::HashMap;

use gpui::SharedString;
pub use pz::transfer::downloads::DownloadPolicy;
pub use pz::transfer::downloads::download_policy;
pub use pz::transfer::downloads::set_download_policy;
pub use pz::chats::retention::sent_file_retention_days;
pub use pz::chats::retention::set_sent_file_retention_days;
pub use pz::chats::preview::set_enabled as set_link_previews;
pub use pz::people::disclosure::presence_visible;
pub use pz::people::disclosure::read_receipts;
pub use pz::people::disclosure::set_presence_visible;
pub use pz::people::disclosure::set_read_receipts;
pub use pz::people::disclosure::set_typing_visible;
pub use pz::people::disclosure::typing_visible;
pub use pz::api::link::own_devices;
pub use pz::api::link::remove_other_devices;
pub use pz::api::link::device_removal;
pub use pz::api::link::leave_account;
pub use pz::api::link::remove_device;
pub use pz::api::link::rename_device;
use pz::api::messaging;
use pz::api::profile;
pub use pz::api::profile::ProfileField;
pub use pz::api::profile::ProfileSharing;
pub use pz::api::profile::clear_profile_picture;
pub use pz::api::profile::set_contact_checked;
pub use pz::api::profile::set_profile_details;
pub use pz::api::profile::update_profile_sharing;
use pz::api::relays;
pub use pz::api::relays::RelayCircuit;
pub use pz::api::relays::RelayStat;
pub use pz::api::relays::connect_relay;
pub use pz::api::relays::forget_relay;
pub use pz::api::relays::retry_relay;
pub use pz::api::stickers::clear_sticker_cache;
pub use pz::api::stickers::forget_recent_stickers;
pub use pz::api::stickers::sticker_cache_bytes;
pub use pz::api::relays::prefer_relay;
pub use pz::api::messaging::set_conversation_muted;
pub use pz::api::relays::set_relay_only;
use pz::api::storage;
pub use pz::api::storage::StorageTarget;
pub use pz::api::storage::remove_stored_media;
use pz::sync::app_prefs;
use pz::people::contact::PAIR_STATUS_PAIRED;
use pz::chats::conversation::KIND_SELF;
use pz::devices;
pub use pz::devices::link::OwnDevice;
pub use pz::platform::CoreError;
use pz::people::requests;
pub use pz::people::requests::BlockedPerson;
pub use pz::people::requests::block_message_request;
pub use pz::people::requests::set_message_requests_enabled;
pub use pz::people::requests::unblock;

use crate::outbox::Quality;

/// What notifications there are, and last whether they say from whom and what.
pub const NOTICES: [&str; 5] = ["notif_enabled", "notif_chats", "notif_groups", "notif_requests", "notif_preview"];

pub struct Facts {
    pub name:       SharedString,
    pub about:      SharedString,
    pub key:        Vec<u8>,
    pub photo:      bool,
    pub main:       bool,
    pub devices:    Vec<OwnDevice>,
    /// The one in use first, then by how fast they answer.
    pub relays:     Vec<RelayStat>,
    /// The one to try first, by its id.
    pub preferred:  Option<String>,
    pub relay_only: bool,
    /// Whether people we haven't added can write.
    pub strangers:  bool,
    pub blocked:    Vec<BlockedPerson>,
    /// Of the name, the picture and what we say about ourselves.
    pub sharing:    [ProfileSharing; 3],
    pub contacts:   Vec<Person>,
    /// Not those whose chat is locked or hidden: blocking deletes it, and this page asks for no code.
    pub blockable:  Vec<Person>,
    /// Those whose keys we compared.
    pub compared:   Vec<Person>,
    pub notices:    [bool; 5],
    /// The chats that stay quiet, by their ids.
    pub muted:      Vec<Person>,
    pub auto_backup: bool,
    pub last_seen:   bool,
    pub typing:      bool,
    pub receipts:    bool,
    /// Whether the links we send are looked up.
    pub previews:    bool,
    pub downloads:   DownloadPolicy,
    pub keep_sent_days: u32,
    pub quality:     Quality,
}

#[derive(Clone)]
pub struct Person {
    pub key:  Vec<u8>,
    pub name: SharedString,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StoredKind {
    Photo,
    Video,
    File,
    Voice,
}

impl StoredKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Photo => "Photo",
            Self::Video => "Video",
            Self::File => "File",
            Self::Voice => "Voice message",
        }
    }

    pub fn slot(self) -> usize {
        match self {
            Self::Photo | Self::Video => 0,
            Self::File => 1,
            Self::Voice => 2,
        }
    }
}

#[derive(Clone)]
pub struct StoredItem {
    pub dispatch: Vec<u8>,
    pub name:     String,
    pub kind:     StoredKind,
    pub bytes:    u64,
    pub at:       u64,
}

/// What a chat keeps on this computer.
pub struct Stored {
    pub name:  SharedString,
    pub key:   Vec<u8>,
    pub saved: bool,
    /// Bytes of photos and videos, of files, and of voice messages.
    pub bytes: [u64; 3],
    pub items: Vec<StoredItem>,
    pub chat:  Vec<u8>,
}

impl Facts {
    /// Blocks.
    pub fn load() -> Self {
        let mut relays = relays::get_relays().unwrap_or_default();
        relays.sort_by_key(|relay| (!relay.is_connected, relay.last_latency.unwrap_or(u64::MAX)));
        let mut contacts: Vec<_> = messaging::get_contacts()
            .into_iter()
            .filter(|contact| contact.status == PAIR_STATUS_PAIRED)
            .map(|contact| Person { key: contact.ipk, name: contact.name.into() })
            .collect();
        contacts.sort_by_key(|person| person.name.to_lowercase());
        let checked = app_prefs::with_prefix("checked:");
        let compared = contacts.iter().filter(|person| checked.iter().any(|(key, _)| key[8..] == person.key.iter().map(|byte| format!("{byte:02x}")).collect::<String>()));
        let chats = messaging::list_conversations();
        let open = |person: &&Person| {
            let locked = chats.iter().any(|chat| chat.locked && chat.peer.as_ref() == Some(&person.key));
            !locked && !requests::has_hidden_chat(&person.key)
        };
        let sharing = [ProfileField::Name, ProfileField::Avatar, ProfileField::Bio];
        Self {
            name: profile::profile_name().into(),
            about: profile::profile_bio().into(),
            key: profile::profile_identity(),
            photo: profile::profile_picture().is_some(),
            main: devices::is_main(),
            devices: own_devices(),
            relays,
            preferred: relays::preferred_relay(),
            relay_only: relays::relay_only(),
            strangers: requests::message_requests_enabled(),
            blocked: requests::blocked_people(),
            sharing: sharing.map(|field| profile::profile_sharing(field).unwrap_or(ProfileSharing { accepted_contacts: true, excluded: vec![] })),
            blockable: contacts.iter().filter(open).cloned().collect(),
            compared: compared.cloned().collect(),
            contacts,
            notices: NOTICES.map(|key| app_prefs::get(key).is_none_or(|value| value != "false")),
            muted: chats
                .into_iter()
                .filter(|chat| chat.muted && !(chat.locked || chat.hidden || chat.request))
                .map(|chat| Person { key: chat.id, name: chat.display_name.into() })
                .collect(),
            auto_backup: automatic_backup(),
            last_seen: presence_visible(),
            typing: typing_visible(),
            receipts: read_receipts(),
            previews: pz::chats::preview::enabled(),
            downloads: download_policy(),
            keep_sent_days: sent_file_retention_days(),
            quality: Quality::preferred(),
        }
    }
}

pub fn set_notice(which: usize, on: bool) -> Result<(), CoreError> {
    Ok(app_prefs::set(NOTICES[which], if on { "true" } else { "false" })?)
}

pub fn automatic_backup() -> bool {
    app_prefs::get("backup_automatic").is_none_or(|value| value != "false")
}

pub fn set_automatic_backup(on: bool) -> Result<(), CoreError> {
    Ok(app_prefs::set("backup_automatic", if on { "true" } else { "false" })?)
}

/// What the chats keep here, the largest first. Blocks, and looks at every file. Locked chats aren't in it.
pub fn stored() -> Result<Vec<Stored>, CoreError> {
    let mut chats: HashMap<Vec<u8>, Stored> = HashMap::new();
    let names = messaging::list_conversations().into_iter().map(|chat| (chat.id.clone(), chat));
    let mut names: HashMap<_, _> = names.collect();
    for item in storage::storage_media()? {
        let kind = match item.kind {
            4 => continue,
            1 => StoredKind::Photo,
            3 => StoredKind::Voice,
            _ if item.mime.starts_with("image/") => StoredKind::Photo,
            _ if item.mime.starts_with("video/") => StoredKind::Video,
            _ => StoredKind::File,
        };
        let conversation_id = item.conversation_id;
        let dispatch_id = item.dispatch_id;
        let name = item.name;
        let timestamp = item.timestamp;
        let local_bytes = item.local_bytes;
        let stored = chats.entry(conversation_id.clone()).or_insert_with(|| {
            let chat = names.remove(&conversation_id);
            Stored {
                name: chat.as_ref().map_or("Another chat".into(), |chat| chat.display_name.clone().into()),
                saved: chat.as_ref().is_some_and(|chat| chat.kind == KIND_SELF),
                key: chat.and_then(|chat| chat.peer).unwrap_or_else(|| conversation_id.clone()),
                bytes: [0; 3],
                items: vec![],
                chat: conversation_id,
            }
        });
        stored.bytes[kind.slot()] += local_bytes;
        stored.items.push(StoredItem { dispatch: dispatch_id, name, kind, bytes: local_bytes, at: timestamp });
    }
    let mut chats: Vec<_> = chats.into_values().collect();
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.bytes.iter().sum::<u64>()));
    Ok(chats)
}
