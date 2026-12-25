//! The page that brings an account back from its recovery phrase. The blocks count the words.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::path::PathBuf;

use gpui::DismissEvent;
use gpui::PathPromptOptions;
use platform::DateStyle;
use pz::data::backup::Look;
use pz::data::backup::UNNUMBERED;
use pz::data::backup::VERSION;
use pz::data::recovery;
use ui::Choice;

use super::*;
use crate::linking::Back;

pub const TITLE: &str = "Restore your account";
pub const LINE: &str = "Type or paste your recovery phrase.";
const OPENING: &str = "Waiting for your backup file…";
const BRINGING: &str = "Bringing back your chats…";
pub const BACK: &str = "Other devices sign out once you're online.";
pub const LOST: &str = "Your account is back, but your chats aren't yet. Promtuz tries again the next time you open it.";
#[cfg(target_os = "macos")]
const ASK: &str = "This Mac becomes your main device. Your other devices are signed out and need linking again.";
#[cfg(not(target_os = "macos"))]
const ASK: &str = "This computer becomes your main device. Your other devices are signed out and need linking again.";
pub const WORDS: usize = 24;
/// Room for numbers and line breaks between the words.
const CHARS: usize = 400;
/// What a backup file starts with.
const MARK: &[u8] = b"PZBK";
const MOST: u64 = 1 << 30;

/// Keeps the window out of screenshots while it exists.
pub struct Unseen;

impl Unseen {
    fn new() -> Self {
        platform::hide_from_capture(true);
        Self
    }
}

impl Drop for Unseen {
    fn drop(&mut self) {
        platform::hide_from_capture(false);
    }
}

pub fn field(window: &mut Window, cx: &mut Context<LinkScreen>) -> Entity<TextField> {
    let field = cx.new(|cx| TextField::new("Recovery phrase", CHARS, window, cx).rows(4));
    cx.observe(&field, |this, _, cx| this.read_phrase(cx)).detach();
    cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
        // The name comes next, and nobody forgot it yet.
        FieldEvent::Submit if this.create.whole && this.create.name.read(cx).text().trim().is_empty() => {
            this.create.name.focus_handle(cx).focus(window, cx);
        },
        FieldEvent::Submit => this.create(window, cx),
        FieldEvent::Cancel => this.back_to_new(window, cx),
        FieldEvent::Paste(_) => {},
    })
    .detach();
    field
}

/// Also from a list with numbers, commas or a word on each line.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic()).filter(|word| !word.is_empty()).map(str::to_lowercase).collect()
}

fn read_backup(path: &Path, words: &[String]) -> Result<(Vec<u8>, Look), &'static str> {
    let read = || {
        let (mut file, mut blob) = (File::open(path)?, vec![]);
        file.by_ref().take(MARK.len() as u64).read_to_end(&mut blob)?;
        // Anything can be chosen, however big.
        if blob == MARK {
            file.take(MOST).read_to_end(&mut blob)?;
        }
        std::io::Result::Ok(blob)
    };
    let blob = read().map_err(|error| {
        eprintln!("the backup can't be read: {error}");
        "That file couldn't be read."
    })?;
    if !blob.starts_with(MARK) {
        return Err("That isn't a Promtuz backup.");
    }
    match blob.get(MARK.len()) {
        Some(version) if *version > VERSION => return Err("That backup needs a newer Promtuz."),
        Some(version) if *version < UNNUMBERED => return Err("That backup is too old to open."),
        _ => {},
    }
    let look = recovery::look(words, &blob).map_err(|error| {
        eprintln!("the backup doesn't open: {error:#}");
        "That backup doesn't open with this phrase."
    })?;
    Ok((blob, look))
}

fn brings(look: &Look) -> String {
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let back = format!("{} and {} come back", count(look.chats, "chat"), count(look.messages, "message"));
    match look.newest {
        0 => "Your contacts come back.".into(),
        at => format!("{back}, up to {}.", platform::format_time(at as i64, DateStyle::Full)),
    }
}

impl create::Create {
    pub fn forget(&mut self, cx: &mut Context<LinkScreen>) {
        self.unseen = None;
        self.dropped = None;
        self.opening = None;
        // Not left to the observer: it hears nothing of a change made while drawing.
        (self.read, self.wrong, self.known, self.whole) = Default::default();
        if !self.phrase.read(cx).text().is_empty() {
            self.phrase.update(cx, |field, cx| field.set_text("".into(), cx));
        }
    }
}

impl LinkScreen {
    /// The sentence under the title when nothing is wrong.
    pub(crate) fn restoring_line(&self, linking: &Linking) -> &'static str {
        match () {
            _ if linking.bringing => BRINGING,
            _ if self.create.opening.is_some() => OPENING,
            _ => LINE,
        }
    }

    pub(crate) fn start_restoring(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.read(cx).stage != Stage::Naming {
            return;
        }
        (self.create.restoring, self.create.empty) = (true, false);
        self.linking.update(cx, |linking, _| linking.failed = false);
        self.create.unseen = Some(Unseen::new());
        self.create.phrase.focus_handle(cx).focus(window, cx);
        self.spell(cx);
        cx.notify();
    }

    pub(crate) fn back_to_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.read(cx).stage != Stage::Naming {
            return;
        }
        (self.create.restoring, self.create.empty) = (false, false);
        self.linking.update(cx, |linking, _| linking.failed = false);
        self.create.forget(cx);
        self.create.restore.focus(window, cx);
        self.spell(cx);
        cx.notify();
    }

    fn read_phrase(&mut self, cx: &mut Context<Self>) {
        let text = self.create.phrase.read(cx).text().clone();
        // The field also changes when its caret blinks.
        if self.create.read == text {
            return;
        }
        let words = words(&text);
        let known = |word: &String| recovery::is_word(word);
        // The last one may still be on its way.
        let done = words.len() - text.ends_with(char::is_alphabetic) as usize;
        let wrong = words[..done].iter().position(|word| !known(word));
        self.create.known = words.iter().filter(|word| known(word)).count();
        self.create.whole = recovery::is_phrase(&words);
        self.create.wrong = match wrong {
            Some(at) => format!("“{}” isn't a recovery word.", words[at].chars().take(16).collect::<String>()).into(),
            None if words.len() > WORDS => "That's more than 24 words.".into(),
            None if self.create.known == WORDS && !self.create.whole => "A word is wrong or out of place.".into(),
            None => SharedString::default(),
        };
        self.create.read = text;
        self.create.opening = None;
        self.spell(cx);
        cx.notify();
    }

    /// Whether the phrase can be used. Says why not.
    pub(crate) fn is_whole(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.create.whole {
            if self.create.wrong.is_empty() {
                self.create.wrong = match words(&self.create.read) {
                    words if words.is_empty() => "Enter your recovery phrase first.".into(),
                    words if words.len() == WORDS => "The last word isn't a recovery word.".into(),
                    words => format!("That's {} of 24 words.", words.len()).into(),
                };
            }
            self.create.phrase.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
        self.create.whole
    }

    /// The phrase brings back only the account, so this asks for the rest.
    pub(crate) fn ask_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.create.dropped.take() {
            return self.open_backup(Some(path), window, cx);
        }
        let this = cx.weak_entity();
        let no = Choice::new("No", move |window, cx| {
            this.update(cx, |this, cx| this.ask(None, window, cx)).ok();
        });
        let this = cx.weak_entity();
        let choose = Choice::new("Choose file", move |window, cx| {
            this.update(cx, |this, cx| this.open_backup(None, window, cx)).ok();
        });
        let choices = vec![Choice::new("Cancel", |_, _| {}), no, choose];
        self.open("Do you have a backup file?", "It brings back your chats and contacts. The phrase alone doesn't.", choices, window, cx);
    }

    pub(crate) fn drop_backup(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let ready = self.create.popup.is_none() && self.create.opening.is_none();
        if self.create.restoring && ready && self.linking.read(cx).stage == Stage::Naming {
            self.create.dropped = paths.first().cloned();
            self.create(window, cx);
        }
    }

    /// Before anything is restored, so that a wrong file costs nothing. Asks for a file without one.
    fn open_backup(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let words = words(&self.create.read);
        let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) };
        let chosen = path.is_none().then(|| cx.prompt_for_paths(options));
        self.create.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let path = match chosen {
                Some(chosen) => match chosen.await {
                    Ok(Err(error)) => {
                        eprintln!("no file to choose: {error:#}");
                        Err("Your files couldn't be opened.")
                    },
                    chosen => Ok(chosen.ok().and_then(Result::ok).flatten().and_then(|paths| paths.into_iter().next())),
                },
                None => Ok(path),
            };
            let read = match path {
                Ok(Some(path)) => cx.background_spawn(async move { read_backup(&path, &words) }).await.map(Some),
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            this.update_in(cx, |this, window, cx| {
                this.create.opening = None;
                match read {
                    Ok(Some(backup)) => this.ask(Some(backup), window, cx),
                    Ok(None) => {},
                    Err(error) => this.create.wrong = error.into(),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn ask(&mut self, backup: Option<(Vec<u8>, Look)>, window: &mut Window, cx: &mut Context<Self>) {
        // It can have changed while a file was being chosen.
        let Some(name) = self.typed_name(window, cx) else { return };
        let chats = match &backup {
            Some((_, look)) => brings(look),
            None => "Your chats and contacts don't come back.".into(),
        };
        let this = cx.weak_entity();
        let restore = Choice::new("Restore", move |window, cx| {
            this.update(cx, |this, cx| {
                window.blur(cx);
                let back = Back { words: words(&this.create.read), backup: backup.map(|(blob, _)| blob) };
                this.linking.update(cx, |linking, cx| linking.create(name, Some(back), cx));
            })
            .ok();
        });
        let choices = vec![Choice::new("Cancel", |_, _| {}), restore];
        self.open("Restore your account here?", &format!("{ASK} {chats}"), choices, window, cx);
    }

    fn open(&mut self, title: &'static str, text: &str, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>) {
        if self.create.popup.as_ref().is_some_and(|popup| !popup.read(cx).closing) {
            return;
        }
        let popup = cx.new(|cx| Popup::dialog(title, text.to_string(), choices, window, cx));
        cx.subscribe(&popup, |this, _, _: &DismissEvent, cx| {
            this.create.popup = None;
            cx.notify();
        })
        .detach();
        self.create.popup = Some(popup);
        cx.notify();
    }

    pub(crate) fn phrase(&self, theme: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let field = self.create.phrase.clone();
        let focus = field.focus_handle(cx);
        let hint = field.read(cx).text().is_empty().then(|| div().absolute().text_color(theme.muted).child("24 words, in order"));
        div()
            .id("your-phrase")
            .relative()
            .h(px(100.))
            .px(px(15.))
            .py(px(10.))
            .child(surface(16., move |_, window| {
                let edge = if focus.is_focused(window) { theme.accent } else { theme.divider };
                (theme.card, edge)
            }))
            .child(div().relative().size_full().text_size(px(14.)).line_height(px(20.)).children(hint).child(field.clone()))
            .on_click(move |_, window, cx| field.focus_handle(cx).focus(window, cx))
    }
}
