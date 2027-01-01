//! What is known about a message, chat or device, to read here or to hand to whoever helps.

use std::time::SystemTime;
use std::time::UNIX_EPOCH;

pub use pz::api::developer::*;

use crate::kept::DEVELOPER;
use crate::kept::SHOW_IDS;
use crate::logs;

/// The last moment that is written out. Some waits have no end.
pub const LATEST: u64 = 253_402_300_799_999;

pub fn shows_ids() -> bool {
    DEVELOPER.is_on() && SHOW_IDS.is_on()
}

/// Times are UTC, so that it can be laid beside the logs of others.
pub fn copied(parts: &[Part], text: Option<&str>) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let mut out = format!("{}\nCopied {} UTC\n", logs::about(), logs::stamp(now));
    for (title, facts) in parts {
        out += &format!("\n{title}\n");
        for (name, fact) in facts {
            out += &match fact {
                Fact::Is(it) => format!("  {name}: {it}\n"),
                Fact::At(at) => format!("  {name}: {} UTC\n", logs::stamp((*at).min(LATEST))),
            };
        }
    }
    out.extend(text.map(|it| format!("\nText\n{it}\n")));
    out
}

/// A device of ours as one of those parts, without its name.
pub fn about_device(device: &crate::settings::OwnDevice) -> Part {
    let mut facts = vec![("ID", Fact::Is(device.id.to_string()))];
    let mut is = |name, it: String| if !it.is_empty() { facts.push((name, Fact::Is(it))) };
    let role = if device.main { "Main device" } else { "Linked device" };
    is("Role", if device.this { format!("{role}, this one") } else { role.into() });
    is("App", device.app.clone());
    is("System", if device.system.is_empty() { device.platform.clone() } else { device.system.clone() });
    if let Some(copy) = &device.history {
        is("Chats copied to it", format!("{} of {}", copy.done, copy.total));
    }
    if !device.this {
        is("Connected to it", match device.link { Some(true) => "Directly", Some(false) => "Through a relay", None => "No" }.into());
        if device.last_seen_ms > 0 {
            facts.push(("Last heard from", Fact::At(device.last_seen_ms)));
        }
    }
    if device.added_at_ms > 0 {
        facts.push(("Linked", Fact::At(device.added_at_ms)));
    }
    ("Device".into(), facts)
}
