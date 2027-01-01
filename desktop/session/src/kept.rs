//! Choices that stay on this computer: one `name value` a line in a file beside the account.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::Mutex;

use crate::folder::data_dir;

static ALL: LazyLock<Mutex<BTreeMap<String, String>>> = LazyLock::new(|| {
    let kept = data_dir().ok().and_then(|dir| std::fs::read_to_string(dir.join(FILE)).ok()).unwrap_or_default();
    Mutex::new(read(&kept))
});

const FILE: &str = "choices";

/// Its name, and which it is until another is picked.
#[derive(Clone, Copy)]
pub struct Setting(&'static str, usize);

/// 1 is with Cmd or Ctrl.
pub const SEND_WITH: Setting = Setting("send-with", 0);
pub const SUGGEST_EMOJI: Setting = Setting("suggest-emoji", 1);
pub const FACES: Setting = Setting("faces-to-emoji", 0);
/// Nothing, reply, react.
pub const DOUBLE_CLICK: Setting = Setting("double-click", 1);
/// With previews on, still only who wrote.
pub const NAME_ONLY: Setting = Setting("notice-name-only", 0);
pub const SOUND: Setting = Setting("notice-sound", 1);
pub const SOUND_OPEN: Setting = Setting("notice-sound-open", 0);
/// Nothing, messages, chats.
pub const BADGE: Setting = Setting("badge", 1);
pub const BADGE_MUTED: Setting = Setting("badge-muted", 0);
pub const NOTICES: [Setting; 5] = [NAME_ONLY, SOUND, SOUND_OPEN, BADGE, BADGE_MUTED];
/// The system's, 12 hours, 24 hours.
pub const CLOCK: Setting = Setting("clock", 0);
pub const LESS_MOTION: Setting = Setting("less-motion", 0);
pub const START_HIDDEN: Setting = Setting("start-hidden", 1);
/// Keeps running, quits.
pub const WHEN_CLOSED: Setting = Setting("when-closed", 0);
pub const MENU_BAR: Setting = Setting("menu-bar", 0);
pub const RECENT_PACKS: Setting = Setting("recent-packs-first", 0);
pub const DEVELOPER: Setting = Setting("developer", 0);
/// Only while developer mode is on.
pub const SHOW_IDS: Setting = Setting("show-ids", 0);

const SAVE_TO: &str = "save-to";

/// Where files go that are saved without saying where.
pub enum SaveTo {
    Downloads,
    Folder(PathBuf),
    Ask,
}

impl SaveTo {
    pub fn get() -> Self {
        match get(SAVE_TO).as_deref() {
            None | Some("") => Self::Downloads,
            Some("ask") => Self::Ask,
            Some(folder) => Self::Folder(folder.into()),
        }
    }

    /// `false` where the folder has a name that can't be kept.
    pub fn keep(&self) -> bool {
        let value = match self {
            Self::Downloads => "",
            Self::Ask => "ask",
            Self::Folder(path) => match path.to_str().filter(|path| !path.contains(['\n', '\r'])) {
                Some(path) => path,
                None => return false,
            },
        };
        set(SAVE_TO, value);
        true
    }

    pub fn name(&self) -> String {
        match self {
            Self::Downloads => "Downloads".into(),
            Self::Folder(path) => path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
            Self::Ask => "Ask each time".into(),
        }
    }
}

const QUICK: &str = "quick-reactions";
const USUAL: [&str; 6] = ["❤️", "👍", "👎", "😂", "🔥", "😢"];

impl Setting {
    pub fn get(self) -> usize {
        get(self.0).and_then(|it| it.parse().ok()).unwrap_or(self.1)
    }

    pub fn is_on(self) -> bool {
        self.get() > 0
    }

    pub fn set(self, to: usize) {
        set(self.0, &to.to_string());
    }

    pub fn reset(self) {
        self.set(self.1);
    }
}

/// The reactions that are shown first.
pub fn quick_reactions() -> [String; 6] {
    let kept = get(QUICK).unwrap_or_default();
    let kept: Vec<_> = kept.split(' ').filter(|it| !it.is_empty()).map(String::from).collect();
    kept.try_into().unwrap_or_else(|_| USUAL.map(String::from))
}

/// One that is there already changes places with what was at `at`.
pub fn set_quick_reaction(at: usize, emoji: &str) {
    let mut all = quick_reactions();
    match all.iter().position(|it| it == emoji) {
        Some(other) => all.swap(at, other),
        None => all[at] = emoji.into(),
    }
    set(QUICK, &all.join(" "));
}

fn read(kept: &str) -> BTreeMap<String, String> {
    kept.lines().filter_map(|line| line.split_once(' ')).map(|(name, value)| (name.into(), value.into())).collect()
}

/// All of them are what they were at first, but for what someone else could see and where files are.
pub fn reset_all() {
    ALL.lock().unwrap().retain(|name, _| [NAME_ONLY.0, SAVE_TO].contains(&name.as_str()));
    // Writes the rest.
    DEVELOPER.reset();
}

pub(crate) fn get(name: &str) -> Option<String> {
    ALL.lock().unwrap().get(name).cloned()
}

pub(crate) fn set(name: &str, value: &str) {
    let mut all = ALL.lock().unwrap();
    all.insert(name.into(), value.into());
    let text: String = all.iter().map(|(name, value)| format!("{name} {value}\n")).collect();
    let write = || {
        let file = data_dir()?.join(FILE);
        let new = file.with_extension("new");
        std::fs::write(&new, text)?;
        anyhow::Ok(std::fs::rename(new, file)?)
    };
    if write().is_err() {
        crate::logs::note("a choice wasn't kept");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_may_have_spaces_and_a_broken_line_is_left_out() {
        let all = read("save-to /Users/a b/c\nbroken\nsend-with 1\n");
        assert_eq!(all.len(), 2);
        assert_eq!((&*all["save-to"], &*all["send-with"]), ("/Users/a b/c", "1"));
    }
}
