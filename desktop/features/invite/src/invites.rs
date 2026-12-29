//! What core knows about invites. Everything here blocks but `add`.

use std::time::Duration;
use std::time::UNIX_EPOCH;

use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::SharedString;
use pz::api::identity;
use pz::api::messaging;
use pz::api::portable;
use pz::api::profile;
use pz::people::contact::PAIR_STATUS_PAIRED;

/// Core saves someone once they could be reached. A try can still make it after this.
const PATIENCE: Duration = Duration::from_secs(12);

#[derive(Clone, PartialEq)]
pub struct Invite {
    pub name:  SharedString,
    pub key:   Vec<u8>,
    pub known: bool,
    ends:      u64,
    bytes:     Vec<u8>,
}

impl Invite {
    pub fn is_over(&self) -> bool {
        self.ends < UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64
    }
}

/// Whether someone with our code could reach us.
pub fn ready() -> bool {
    identity::kp_publish_ready()
}

pub fn ours() -> Option<Vec<u8>> {
    identity::make_invite_qr().inspect_err(|error| eprintln!("no invite: {error}")).ok()
}

pub fn link(invite: Vec<u8>) -> String {
    portable::invite_link(invite)
}

pub fn read(link: String) -> Result<Invite, &'static str> {
    const NOT_ONE: &str = "That isn't a Promtuz invite.";
    let bytes = portable::invite_from_link(link).ok_or(NOT_ONE)?;
    let invite = identity::preview_invite(bytes.clone()).map_err(|_| NOT_ONE)?;
    if invite.ipk == profile::profile_identity() {
        return Err("That's your own invite.");
    }
    let known = people().contains(&invite.ipk);
    Ok(Invite { name: tidy(&invite.name).into(), key: invite.ipk, known, ends: invite.expiry_ms, bytes })
}

pub fn people() -> Vec<Vec<u8>> {
    messaging::get_contacts().into_iter().map(|person| person.ipk).collect()
}

/// Someone who used our code is connected at once. Who we add has to answer first.
pub fn newcomer(known: &[Vec<u8>]) -> Option<(Vec<u8>, String)> {
    let mut people = messaging::get_contacts().into_iter();
    let new = people.find(|person| person.status == PAIR_STATUS_PAIRED && !known.contains(&person.ipk))?;
    Some((new.ipk, tidy(&new.name)))
}

/// Others choose their names: one line, and nothing that turns the text around it.
fn tidy(name: &str) -> String {
    let turns = |c: &char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let name: String = name.chars().filter(|c| !turns(c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() { "Someone".into() } else { name }
}

/// Whether they were reached.
pub async fn add(invite: &Invite, cx: &mut AsyncApp) -> bool {
    let has = |key: Vec<u8>| cx.background_spawn(async move { people().contains(&key) });
    // An earlier try may have made it.
    if has(invite.key.clone()).await {
        return true;
    }
    let bytes = invite.bytes.clone();
    if let Err(error) = cx.background_spawn(async { identity::pair_from_qr(bytes) }).await {
        eprintln!("couldn't add someone: {error}");
        return false;
    }
    let work = cx.background_executor().clone();
    let start = work.now();
    while work.now() - start < PATIENCE {
        if has(invite.key.clone()).await {
            return true;
        }
        work.timer(Duration::from_millis(300)).await;
    }
    false
}
