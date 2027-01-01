//! What others see of us, and changing it.

use gpui::AnyElement;

use super::*;
use crate::kit::row;
use crate::kit::section;
use crate::kit::small;
use crate::kit::way;
use session::settings::clear_profile_picture;
use session::settings::set_profile_details;

const PICTURE: f32 = 112.;
/// Characters of a name, and of what is about us.
const NAME: usize = 32;
const BIO: usize = 160;

pub struct Me {
    name:  Entity<TextField>,
    about: Entity<TextField>,
    /// What core was given, which may keep it written differently.
    pub sent: Option<[String; 2]>,
    /// Leaves once that is saved.
    pub leaving: bool,
}

impl Me {
    pub fn new(window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let mut make = |label, most, rows| {
            let field = cx.new(|cx| TextField::new(label, most, window, cx).rows(rows));
            cx.observe(&field, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
                // Losing the keyboard submits too.
                FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.save_me(window, cx),
                FieldEvent::Cancel => this.focus(window, cx),
                FieldEvent::Submit | FieldEvent::Paste(_) => {},
            })
            .detach();
            field
        };
        Self { name: make("Your name", NAME, 1), about: make("About you", BIO, 5), sent: None, leaving: false }
    }

    /// What was changed elsewhere, but not over what is being written here.
    pub fn follow(&mut self, old: Option<&Facts>, new: &Facts, cx: &mut Context<Settings>) {
        let (words, sent) = (self.words(cx), self.sent.take());
        let fields = [(&self.name, old.map(|it| &it.name), &new.name), (&self.about, old.map(|it| &it.about), &new.about)];
        for (i, (field, old, new)) in fields.into_iter().enumerate() {
            let same = old.is_none_or(|old| words[i] == **old) || sent.as_ref().is_some_and(|sent| sent[i] == words[i]);
            if old != Some(new) && same {
                field.update(cx, |field, cx| {
                    field.set_text(new.clone(), cx);
                    field.deselect(cx);
                });
            }
        }
    }

    fn words(&self, cx: &App) -> [String; 2] {
        [&self.name, &self.about].map(|field| field.read(cx).text().trim().to_string())
    }
}

impl Settings {
    /// Whether something was written on the profile page and not saved.
    pub fn unsaved(&self, cx: &App) -> bool {
        let [name, about] = self.me.words(cx);
        self.facts.as_ref().is_some_and(|facts| name != *facts.name || about != *facts.about)
    }

    fn save_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let [name, about] = self.me.words(cx);
        if self.unsaved(cx) && !name.is_empty() {
            self.me.sent = Some([name.clone(), about.clone()]);
            // Shown once core has it: until then it may still be refused, and is still only written here.
            self.change(|_| (), async move { set_profile_details(name, about) }, window, cx);
        }
    }

    fn undo_me(&mut self, cx: &mut Context<Self>) {
        if let Some(facts) = &self.facts {
            for (field, text) in [(&self.me.name, &facts.name), (&self.me.about, &facts.about)] {
                field.update(cx, |field, cx| {
                    field.set_text(text.clone(), cx);
                    field.deselect(cx);
                });
            }
        }
    }

    pub(crate) fn ask_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let act = |act: fn(&mut Self, &mut Window, &mut Context<Self>), cx: &mut Context<Self>| {
            let this = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| drop(this.update(cx, |this, cx| act(this, window, cx)))
        };
        // Enter takes the first one.
        let mut choices = vec![Choice::new("Keep editing", |_, _| ()), Choice::new("Discard", act(|this, window, cx| {
            this.undo_me(cx);
            this.close(window, cx);
        }, cx)).danger()];
        if !self.me.words(cx)[0].is_empty() {
            choices.push(Choice::new("Save", act(|this, window, cx| {
                this.me.leaving = true;
                this.save_me(window, cx);
            }, cx)));
        }
        self.dialog("Save your profile?", "You changed it and didn't save.", choices, window, cx);
    }

    fn ask_no_photo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let remove = Choice::new("Remove", move |window, cx| {
            this.update(cx, |this, cx| this.change(|facts| facts.photo = false, async { clear_profile_picture() }, window, cx)).ok();
        });
        let choices = vec![Choice::new("Cancel", |_, _| ()), remove.danger()];
        self.dialog("Remove your photo?", "People see your initials instead.", choices, window, cx);
    }

    pub(crate) fn me(&self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let [name, about] = self.me.words(cx);
        let ring = focus("Your photo", window, cx);
        let edge = {
            let (accent, ring) = (theme.accent, ring.clone());
            surface(f32::from(ui::avatar_radius(px(PICTURE + 8.))), move |_, window| (clear(accent), mix(clear(accent), accent, focused(&ring, window))))
        };
        let shown = if name.is_empty() { facts.name.clone() } else { name.clone().into() };
        let picture = div()
            .id("Your photo")
            .role(Role::Button)
            .aria_label(if facts.photo { "Change your photo" } else { "Add a photo" })
            .track_focus(&ring)
            .relative()
            .p(px(4.))
            .cursor_pointer()
            .child(edge)
            .child(avatar(&shown, &facts.key, px(PICTURE)))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Photo)));
        let photo = if facts.photo { "Change photo" } else { "Add a photo" };
        let photo = small(photo, photo, false, theme, window, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Photo)));
        let bare = facts.photo.then(|| {
            small("Remove photo", "Remove", true, theme, window, cx).on_click(cx.listener(|this, _, window, cx| this.ask_no_photo(window, cx)))
        });
        let head = div()
            .mt(px(26.))
            .flex()
            .flex_col()
            .items_center()
            .child(picture)
            .child(div().mt(px(10.)).max_w_full().truncate().text_size(px(20.)).line_height(px(26.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child(shown))
            .child(div().max_w(px(360.)).min_h(px(20.)).text_center().text_color(theme.muted).child(SharedString::from(about.clone())))
            .child(div().mt(px(12.)).flex().gap(px(8.)).child(photo).children(bare));

        let room = px(wide - 32.);
        let write = |label: &'static str, field: &Entity<TextField>, most: usize, written: usize| {
            let (rows, handle) = (field.read(cx).rows_in(room, px(14.), window), field.focus_handle(cx));
            // Only once it matters.
            let left = (written * 4 >= most * 3).then(|| div().flex_none().child(format!("{}", most - written.min(most))));
            div()
                .py(px(10.))
                .cursor_text()
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    handle.focus(window, cx);
                    // Or the page takes it.
                    window.prevent_default();
                })
                .child(div().flex().justify_between().text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(label).children(left))
                .child(div().mt(px(2.)).h(px(20. * rows as f32)).text_color(theme.text).child(field.clone()))
                .into_any_element()
        };
        let fields = vec![write("Name", &self.me.name, NAME, name.chars().count()), write("About you", &self.me.about, BIO, about.chars().count())];
        let unsaved = self.unsaved(cx);
        let open = ui::glide("unsaved profile", unsaved as u8 as f32, Motion::smooth, 0.3, window, cx).clamp(0., 1.);
        let bar = (open > 0.01).then(|| {
            let undo = small("Undo changes", "Undo", false, theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
                this.undo_me(cx);
                this.focus(window, cx);
            }));
            let save = small("Save profile", "Save", false, theme, window, cx)
                .when(name.is_empty(), |it| it.opacity(0.5))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.save_me(window, cx);
                    this.focus(window, cx);
                }));
            let words = if name.is_empty() { "You need a name" } else { "Not saved yet" };
            let bar = div().h(px(46.)).px(px(16.)).flex().items_center().gap(px(8.)).text_size(px(13.));
            let bar = bar.child(div().flex_1().text_color(if name.is_empty() { theme.danger } else { theme.muted }).child(words)).child(undo).child(save);
            div().h(px(46. * open)).overflow_hidden().opacity(open).child(bar)
        });

        let open = facts.sharing.iter().all(|it| it.accepted_contacts && it.excluded.is_empty());
        let seen = way("Who can see it", "", if open { "All your contacts" } else { "Not everyone" }, theme, window, cx)
            .on_click(cx.listener(|this, _, window, cx| this.enter(Visible, window, cx)));
        let code = way("Your code", "Someone scans or opens it to write to you.", "", theme, window, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Code)));
        let out = (!facts.main && !facts.devices.is_empty()).then(|| {
            let line = if self.logging_out {
                row("Logging out…", "", theme)
            } else {
                let out = small("Log out", "Log out", true, theme, window, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.ask_to_leave(window, cx)));
                row("Log out", "Deletes the account and its chats from this computer.", theme).child(out)
            };
            section("", vec![line.into_any_element()], "", theme).into_any_element()
        });
        let parts = vec![
            head.into_any_element(),
            section("", fields, "", theme).into_any_element(),
            div().children(bar).into_any_element(),
            section("", vec![seen.into_any_element(), code.into_any_element()], "", theme).into_any_element(),
        ];
        parts.into_iter().chain(out).collect()
    }
}
