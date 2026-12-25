//! The page that brings an account back from its recovery phrase. The blocks count the words.

use gpui::DismissEvent;
use pz::data::recovery;
use ui::Choice;

use super::*;

pub const TITLE: &str = "Restore your account";
pub const LINE: &str = "Type or paste your recovery phrase.";
pub const BACK: &str = "Other devices sign out once you're online.";
#[cfg(target_os = "macos")]
const ASK: &str = "This Mac becomes your main device. Your other devices are signed out and need linking again. \
                   The phrase doesn't bring back chats or contacts.";
#[cfg(not(target_os = "macos"))]
const ASK: &str = "This computer becomes your main device. Your other devices are signed out and need linking again. \
                   The phrase doesn't bring back chats or contacts.";
pub const WORDS: usize = 24;
/// Room for numbers and line breaks between the words.
const CHARS: usize = 400;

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

impl create::Create {
    pub fn forget(&mut self, cx: &mut Context<LinkScreen>) {
        self.unseen = None;
        // Not left to the observer: it hears nothing of a change made while drawing.
        (self.read, self.wrong, self.known, self.whole) = Default::default();
        if !self.phrase.read(cx).text().is_empty() {
            self.phrase.update(cx, |field, cx| field.set_text("".into(), cx));
        }
    }
}

impl LinkScreen {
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

    pub(crate) fn ask(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.create.popup.is_some() {
            return;
        }
        let this = cx.weak_entity();
        let restore = Choice::new("Restore", move |window, cx| {
            this.update(cx, |this, cx| {
                window.blur(cx);
                let words = words(&this.create.read);
                this.linking.update(cx, |linking, cx| linking.create(name, Some(words), cx));
            })
            .ok();
        });
        let choices = vec![Choice::new("Cancel", |_, _| {}), restore];
        let popup = cx.new(|cx| Popup::dialog("Restore your account here?", ASK, choices, window, cx));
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
