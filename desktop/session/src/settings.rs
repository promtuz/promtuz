//! What Settings shows of core, and how it changes it.

use std::collections::HashMap;

use gpui::SharedString;
pub use pz::api::link::own_devices;
pub use pz::api::link::remove_device;
pub use pz::api::link::rename_device;
use pz::api::messaging;
use pz::api::profile;
pub use pz::api::profile::ProfileField;
pub use pz::api::profile::ProfileSharing;
pub use pz::api::profile::set_profile_details;
pub use pz::api::profile::update_profile_sharing;
use pz::api::relays;
pub use pz::api::relays::RelayCircuit;
pub use pz::api::relays::RelayStat;
pub use pz::api::relays::connect_relay;
pub use pz::api::relays::set_relay_only;
use pz::api::storage;
pub use pz::api::storage::StorageTarget;
pub use pz::api::storage::remove_stored_media;
use pz::data::app_prefs;
use pz::data::contact::PAIR_STATUS_PAIRED;
use pz::data::conversation::KIND_SELF;
use pz::data::device;
pub use pz::link::OwnDevice;
pub use pz::platform::CoreError;
use pz::requests;
pub use pz::requests::BlockedPerson;
pub use pz::requests::set_message_requests_enabled;
pub use pz::requests::unblock;

/// What notifications there are, and last whether they say from whom and what.
pub const NOTICES: [&str; 5] = ["notif_enabled", "notif_chats", "notif_groups", "notif_requests", "notif_preview"];

pub struct Facts {
    pub name:       SharedString,
    pub about:      SharedString,
    pub key:        Vec<u8>,
    pub main:       bool,
    pub devices:    Vec<OwnDevice>,
    /// The one in use first, then by how fast they answer.
    pub relays:     Vec<RelayStat>,
    pub relay_only: bool,
    /// Whether people we haven't added can write.
    pub strangers:  bool,
    pub blocked:    Vec<BlockedPerson>,
    /// Of the name, the picture and what we say about ourselves.
    pub sharing:    [ProfileSharing; 3],
    pub contacts:   Vec<Person>,
    pub notices:    [bool; 5],
}

#[derive(Clone)]
pub struct Person {
    pub key:  Vec<u8>,
    pub name: SharedString,
}

/// What a chat keeps on this computer.
pub struct Stored {
    pub name:  SharedString,
    pub key:   Vec<u8>,
    pub saved: bool,
    /// Bytes of photos and videos, of files, and of voice messages.
    pub bytes: [u64; 3],
    pub items: Vec<Vec<u8>>,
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
        let sharing = [ProfileField::Name, ProfileField::Avatar, ProfileField::Bio];
        Self {
            name: profile::profile_name().into(),
            about: profile::profile_bio().into(),
            key: profile::profile_identity(),
            main: device::is_main(),
            devices: own_devices(),
            relays,
            relay_only: relays::relay_only(),
            strangers: requests::message_requests_enabled(),
            blocked: requests::blocked_people(),
            sharing: sharing.map(|field| profile::profile_sharing(field).unwrap_or(ProfileSharing { accepted_contacts: true, excluded: vec![] })),
            contacts,
            notices: NOTICES.map(|key| app_prefs::get(key).is_none_or(|value| value != "false")),
        }
    }
}

pub fn set_notice(which: usize, on: bool) -> Result<(), CoreError> {
    Ok(app_prefs::set(NOTICES[which], if on { "true" } else { "false" })?)
}

/// What the chats keep here, the largest first. Blocks, and looks at every file. Locked chats aren't in it.
pub fn stored() -> Result<Vec<Stored>, CoreError> {
    let mut chats: HashMap<Vec<u8>, Stored> = HashMap::new();
    let names = messaging::list_conversations().into_iter().map(|chat| (chat.id.clone(), chat));
    let mut names: HashMap<_, _> = names.collect();
    for item in storage::storage_media()? {
        let kind = match item.kind {
            3 => 2,
            2 if !is_picture(&item.name) => 1,
            _ => 0,
        };
        let stored = chats.entry(item.conversation_id.clone()).or_insert_with(|| {
            let chat = names.remove(&item.conversation_id);
            Stored {
                name: chat.as_ref().map_or("Another chat".into(), |chat| chat.display_name.clone().into()),
                saved: chat.as_ref().is_some_and(|chat| chat.kind == KIND_SELF),
                key: chat.and_then(|chat| chat.peer).unwrap_or_else(|| item.conversation_id.clone()),
                bytes: [0; 3],
                items: vec![],
                chat: item.conversation_id,
            }
        });
        stored.bytes[kind] += item.local_bytes;
        stored.items.push(item.dispatch_id);
    }
    let mut chats: Vec<_> = chats.into_values().collect();
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.bytes.iter().sum::<u64>()));
    Ok(chats)
}

fn is_picture(name: &str) -> bool {
    mime_guess::from_path(name).first().is_some_and(|mime| ["image", "video"].contains(&mime.type_().as_str()))
}
