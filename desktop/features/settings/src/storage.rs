//! What the chats keep on this computer, and clearing it.

use gpui::AnyElement;
use gpui::App;
use gpui::Context;
use gpui::PathPromptOptions;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::Session;
use session::kept::SaveTo;
use session::settings::CoreError;
use session::settings::DownloadPolicy;
use session::settings::StorageTarget;
use session::settings::StoredItem;
use session::settings::StoredKind;
use session::settings::Stored;
use session::settings::clear_sticker_cache;
use session::settings::remove_stored_media;
use session::settings::set_download_policy;
use session::settings::set_sent_file_retention_days;
use ui::Choice;
use ui::Motion;
use ui::Theme;
use ui::amount;
use ui::avatar;
use ui::clear;
use ui::focused;
use ui::icon;
use ui::mix;
use ui::saved_avatar;
use ui::surface;

use crate::Settings;
use ui::focus;
use ui::glide;
use crate::kit::row;
use crate::kit::section;
use ui::segments;
use crate::kit::small;
use crate::kit::switch;
use crate::kit::symbol;
use crate::kit::tool;
use crate::kit::way;

const KINDS: [&str; 4] = ["Photos and videos", "Files", "Voice messages", "Sticker cache"];
/// More chats than this aren't listed.
const MOST: usize = 50;
/// How many of a chat's files are listed at a time.
const FILES: usize = 20;

pub fn total(all: &[Stored]) -> u64 {
    all.iter().flat_map(|chat| chat.bytes).sum()
}

fn item_name(item: &StoredItem) -> String {
    match item.kind {
        StoredKind::File if !item.name.is_empty() => item.name.clone(),
        kind => kind.label().into(),
    }
}

fn remove(targets: Vec<StorageTarget>) -> Result<(), CoreError> {
    match remove_stored_media(targets)? {
        0 => Err(CoreError::Refused { msg: "Nothing was deleted. It may still be in use.".into() }),
        _ => Ok(()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Settings {
    pub(crate) fn storage(&self, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut parts = match &self.stored {
            None => {
                let text = if self.storage_failed { "Couldn't read storage. Reopen Storage to try again." } else { "Checking files…" };
                vec![row(text, "", theme).into_any_element()]
            },
            Some(all) if total(all) + self.stickers.unwrap_or(0) == 0 => {
                let text = "Photos, files and voice messages from your chats will be listed here.";
                vec![section("", vec![row("No chat media is stored yet", text, theme).into_any_element()], "", theme).into_any_element()]
            },
            Some(all) => self.stored_parts(all, self.stickers.unwrap_or(0), theme, window, cx),
        };
        if self.stickers_failed {
            parts.push(section("", vec![row("Couldn't check the sticker cache", "Reopen Storage to try again.", theme).into_any_element()], "", theme).into_any_element());
        } else if let Some(bytes) = self.stickers.filter(|bytes| *bytes > 0) {
            let clear = small("Clear sticker cache", "Clear", true, theme, window, cx)
                .on_click(cx.listener(|this, _, window, cx| this.ask_to_clear_stickers(window, cx)));
            let size = div().flex_none().text_color(theme.muted).child(amount(bytes));
            let line = row("Clear cached stickers", "They download again when you open them.", theme).child(size).child(clear);
            parts.push(section("", vec![line.into_any_element()], "", theme).into_any_element());
        }
        let mut settings_parts = self.download_parts(wide, theme, window, cx);
        settings_parts.push(self.saving_part(theme, window, cx));
        settings_parts.extend(self.sent_parts(wide, theme, window, cx));
        for (at, part) in settings_parts.into_iter().enumerate() {
            let at = (at + 1).min(parts.len());
            parts.insert(at, part);
        }
        parts
    }

    fn saving_part(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let to = way("Save files to", "When you save something from a chat.", SaveTo::get().name(), theme, window, cx);
        let to = to.on_click(cx.listener(|this, event, window, cx| {
            let weak = cx.weak_entity();
            let other = Choice::new("Another folder…", move |window, cx| {
                weak.update(cx, |this, cx| this.pick_folder(window, cx)).ok();
            });
            let keep = |place: SaveTo| move |_: &mut Window, cx: &mut App| {
                place.keep();
                Session::changed(cx);
            };
            let choices = vec![Choice::new("Downloads", keep(SaveTo::Downloads)), other, Choice::new("Ask each time", keep(SaveTo::Ask))];
            this.menu(event, choices, window, cx);
        }));
        section("Saving", vec![to.into_any_element()], "", theme).into_any_element()
    }

    fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut folders))) = asked.await else { return };
            let Some(folder) = folders.pop() else { return };
            this.update_in(cx, |this, window, cx| {
                if SaveTo::Folder(folder).keep() {
                    Session::changed(cx);
                } else {
                    this.dialog("This folder can't be used", "Its name has characters that can't be kept.", vec![Choice::new("OK", |_, _| ())], window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sent_parts(&self, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(days) = self.facts.as_ref().map(|facts| facts.keep_sent_days) else { return vec![] };
        let at = if days == 30 { 1 } else { 0 };
        let this = cx.weak_entity();
        let choice = segments("Keep sent files available", &["7 days", "30 days"], at, 78., window, cx, move |at, window, cx| {
            let Some(current) = this.update(cx, |this, _| this.facts.as_ref().map(|facts| facts.keep_sent_days)).ok().flatten() else { return };
            let next = [7u32, 30][at.min(1)];
            if next == current { return; }
            this.update(cx, |this, cx| {
                this.change(|facts| facts.keep_sent_days = next, async move { set_sent_file_retention_days(next) }, window, cx);
            }).ok();
        });
        let note = "How long recipients can download a new file after you send it.";
        let line = match wide < 560. {
            true => div().py(px(10.)).child(row("Keep sent files available", note, theme)).child(choice).into_any_element(),
            false => row("Keep sent files available", note, theme).child(choice).into_any_element(),
        };
        vec![section("Sent files", vec![line], "Files you already sent keep the time they had.", theme).into_any_element()]
    }

    fn download_parts(&self, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !platform::watches_network() {
            return vec![];
        }
        let Some(policy) = self.facts.as_ref().map(|facts| facts.downloads) else { return vec![] };
        let mut rows = vec![];
        let auto = switch(
            "Download files automatically",
            "From contacts, but not on a hotspot or in Low Data Mode.",
            policy.auto,
            theme,
            window,
            cx,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            let Some(current) = this.facts.as_ref().map(|facts| facts.downloads) else { return };
            let next = DownloadPolicy { auto: !current.auto, ..current };
            this.change(|facts| facts.downloads = next, async move { set_download_policy(next) }, window, cx);
        }));
        rows.push(auto.into_any_element());
        if policy.auto {
            let at = match policy.max_mb { 5 => 0, 50 => 1, _ => 2 };
            let this = cx.weak_entity();
            let limit = segments("Largest automatic download", &["5 MB", "50 MB", "No limit"], at, 78., window, cx, move |at, window, cx| {
                let Some(current) = this.update(cx, |this, _| this.facts.as_ref().map(|facts| facts.downloads)).ok().flatten() else { return };
                let next = DownloadPolicy { max_mb: [5, 50, 0][at.min(2)], ..current };
                this.update(cx, |this, cx| this.change(|facts| facts.downloads = next, async move { set_download_policy(next) }, window, cx)).ok();
            });
            let note = "Bigger files wait for you to click them.";
            let line = match wide < 560. {
                true => div().py(px(10.)).child(row("Largest automatic download", note, theme)).child(limit).into_any_element(),
                false => row("Largest automatic download", note, theme).child(limit).into_any_element(),
            };
            rows.push(line);
        }
        let saved = switch(
            "Download Saved Messages automatically",
            "What you send yourself from your other devices.",
            policy.saved,
            theme,
            window,
            cx,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            let Some(current) = this.facts.as_ref().map(|facts| facts.downloads) else { return };
            let next = DownloadPolicy { saved: !current.saved, ..current };
            this.change(|facts| facts.downloads = next, async move { set_download_policy(next) }, window, cx);
        }));
        rows.push(saved.into_any_element());
        vec![section("Downloads", rows, "", theme).into_any_element()]
    }

    fn stored_parts(&self, all: &[Stored], stickers: u64, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sum = total(all) + stickers;
        let colors = [theme.accent_fill, mix(theme.accent_fill, theme.text, 0.55), mix(theme.accent_fill, theme.card, 0.55), mix(theme.accent_fill, theme.card, 0.78)];
        let mut kinds: Vec<_> = (0..3).map(|i| (KINDS[i], all.iter().map(|chat| chat.bytes[i]).sum::<u64>(), colors[i])).collect();
        if stickers > 0 {
            kinds.push((KINDS[3], stickers, colors[3]));
        }
        let bar = kinds.iter().map(|&(name, bytes, color)| {
            let part = glide(&format!("{name} part"), bytes as f32 / sum as f32, Motion::smooth, 0.5, window, cx);
            div().h_full().flex_none().w(gpui::relative(part.max(0.))).bg(color)
        });
        let bar = div().w_full().h(px(10.)).rounded(px(5.)).overflow_hidden().flex().children(bar.collect::<Vec<_>>());
        let head = div().py(px(14.)).child(div().mb(px(12.)).text_size(px(22.)).line_height(px(28.)).text_color(theme.text).child(amount(sum)));
        let mut rows = vec![head.child(bar).into_any_element()];
        rows.extend(kinds.into_iter().filter(|(_, bytes, _)| *bytes > 0).map(|(name, bytes, color)| {
            let line = div().h(px(44.)).flex().items_center().gap(px(12.));
            let dot = div().relative().size(px(12.)).flex_none().child(surface(4., move |_, _| (color, color)));
            let size = div().text_color(theme.muted).child(amount(bytes));
            line.child(dot).child(div().flex_1().text_color(theme.text).child(name)).child(size).into_any_element()
        }));
        let mut chats = vec![];
        for chat in all.iter().filter(|chat| chat.bytes != [0; 3]).take(MOST) {
            let picture = if chat.saved { saved_avatar(px(32.)) } else { avatar(&chat.name, &chat.key, px(32.)) };
            let shown = self.open_files.as_ref().filter(|(open, _)| *open == chat.chat).map(|(_, shown)| *shown);
            let (id, name) = (chat.chat.clone(), chat.name.clone());
            let more = tool(format!("More for {} {}", chat.name, hex(&chat.chat)), icon::actions::outlined::MORE, theme, window, cx)
                .aria_label(format!("More for {}", chat.name))
                .on_click(cx.listener(move |this, event, window, cx| {
                    cx.stop_propagation();
                    let (this_chat, id, name) = (cx.weak_entity(), id.clone(), name.clone());
                    let clear = Choice::new("Clear", move |window, cx| {
                        this_chat.update(cx, |this, cx| this.ask_to_clear(id, &name, window, cx)).ok();
                    });
                    this.menu(event, vec![clear.icon(icon::actions::outlined::TRASH).danger()], window, cx);
                }));
            let key = format!("files of {}", hex(&chat.chat));
            let ring = focus(&key, window, cx);
            let (edge, accent) = (ring.clone(), theme.accent);
            let id = chat.chat.clone();
            chats.push(
                div()
                    .id(SharedString::from(key))
                    .role(Role::Button)
                    .aria_label(format!("Files from {}", chat.name))
                    .aria_expanded(shown.is_some())
                    .track_focus(&ring)
                    .relative()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_files = if shown.is_some() { None } else { Some((id.clone(), FILES)) };
                        cx.notify();
                    }))
                    .child(surface(11., move |_, window| (clear(accent), mix(clear(accent), accent, focused(&edge, window)))))
                    .min_h(px(54.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(picture)
                    .child(div().flex_1().min_w_0().truncate().text_color(theme.text).child(chat.name.clone()))
                    .child(div().flex_none().text_color(theme.muted).child(amount(chat.bytes.iter().sum())))
                    .child(symbol(if shown.is_some() { icon::morph::outlined::CHEVRON_UP } else { icon::morph::outlined::CHEVRON_DOWN }, 16., theme.muted))
                    .child(more)
                    .into_any_element(),
            );
            let Some(shown) = shown else { continue };
            for item in chat.items.iter().take(shown) {
                let (what, date) = (item_name(item), session::when(item.at));
                let note = if date.is_empty() { amount(item.bytes) } else { format!("{date} · {}", amount(item.bytes)) };
                let (chat_id, dispatch) = (chat.chat.clone(), item.dispatch.clone());
                let title = format!("Delete {what} from {}?", chat.name);
                let delete = tool(format!("delete {}", hex(&item.dispatch)), icon::actions::outlined::TRASH, theme, window, cx)
                    .aria_label(format!("Delete {what} from {}, {note}", chat.name))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_to_delete_item(chat_id.clone(), dispatch.clone(), title.clone(), window, cx);
                    }));
                chats.push(
                    div().min_h(px(44.)).py(px(7.)).pl(px(44.)).flex().items_center().gap(px(12.))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(theme.text).child(what))
                        .child(div().flex_none().text_size(px(12.)).text_color(theme.muted).child(note))
                        .child(delete)
                        .into_any_element(),
                );
            }
            if chat.items.len() > shown {
                let more = small("Show more files", "Show more", false, theme, window, cx).on_click(cx.listener(|this, _, _, cx| {
                    if let Some((_, shown)) = &mut this.open_files {
                        *shown += FILES;
                    }
                    cx.notify();
                }));
                chats.push(div().min_h(px(48.)).pl(px(44.)).flex().items_center().child(more).into_any_element());
            }
        }
        let mut parts = vec![section("", rows, "", theme).into_any_element()];
        if !chats.is_empty() {
            let note = match all.len() > MOST {
                true => "Only the largest are listed. Locked chats aren't counted.",
                false => "Locked chats aren't counted or listed.",
            };
            parts.push(section("By chat", chats, note, theme).into_any_element());
        }
        parts
    }

    fn ask_to_delete_item(
        &mut self, chat: Vec<u8>, dispatch: Vec<u8>, title: String, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let delete = Choice::new("Delete", move |window, cx| {
            let targets = vec![StorageTarget { conversation_id: chat.clone(), dispatch_id: dispatch.clone() }];
            this.update(cx, |this, cx| {
                this.change(|_| (), async move { remove(targets) }, window, cx);
            }).ok();
        });
        let text = "The message it came in goes with it, on this computer only. This can't be undone.";
        self.dialog(title, text, vec![Choice::new("Cancel", |_, _| ()), delete.danger()], window, cx);
    }

    fn ask_to_clear_stickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let clear = Choice::new("Clear", move |window, cx| {
            this.update(cx, |this, cx| this.change(|_| (), async { clear_sticker_cache().await }, window, cx)).ok();
        });
        let text = "Stickers stored on this computer will download again when you open them. Your sticker packs stay installed.";
        self.dialog("Clear sticker cache?", text, vec![Choice::new("Cancel", |_, _| ()), clear.danger()], window, cx);
    }

    fn ask_to_clear(&mut self, chat: Vec<u8>, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let clear = Choice::new("Clear", move |window, cx| {
            this.update(cx, |this, cx| this.clear(chat, window, cx)).ok();
        });
        let text = "Deletes this chat's photos, videos, files and voice messages from this computer, with the messages they came in. Files shared by other chats stay. This can't be undone.";
        self.dialog(format!("Clear {name}?"), text, vec![Choice::new("Cancel", |_, _| ()), clear.danger()], window, cx);
    }

    fn clear(&mut self, chat: Vec<u8>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stored) = self.stored.as_ref().and_then(|all| all.iter().find(|stored| stored.chat == chat)) else { return };
        let target = |item: &Vec<u8>| StorageTarget { conversation_id: chat.clone(), dispatch_id: item.clone() };
        let targets: Vec<_> = stored.items.iter().map(|item| target(&item.dispatch)).collect();
        self.change(|_| (), async move { remove(targets) }, window, cx);
    }
}
