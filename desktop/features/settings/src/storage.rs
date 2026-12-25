//! What the chats keep on this computer, and clearing it.

use gpui::AnyElement;
use gpui::Context;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::settings::StorageTarget;
use session::settings::Stored;
use session::settings::remove_stored_media;
use ui::Choice;
use ui::Motion;
use ui::Theme;
use ui::amount;
use ui::avatar;
use ui::mix;
use ui::saved_avatar;
use ui::surface;

use crate::Settings;
use crate::kit::glide;
use crate::kit::row;
use crate::kit::section;
use crate::kit::small;

const KINDS: [&str; 3] = ["Photos and videos", "Files", "Voice messages"];
/// More chats than this aren't listed.
const MOST: usize = 50;

pub fn total(all: &[Stored]) -> u64 {
    all.iter().flat_map(|chat| chat.bytes).sum()
}

impl Settings {
    pub(crate) fn storage(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(all) = &self.stored else {
            let text = if self.storage_failed { "Couldn't read storage. Reopen Storage to try again." } else { "Checking files…" };
            return vec![row(text, "", theme).into_any_element()];
        };
        let sum = total(all);
        if sum == 0 {
            let text = "Photos, files and voice messages from your chats will be listed here.";
            return vec![section("", vec![row("Nothing is stored yet", text, theme).into_any_element()], "", theme).into_any_element()];
        }
        let colors = [theme.accent_fill, mix(theme.accent_fill, theme.text, 0.55), mix(theme.accent_fill, theme.card, 0.55)];
        let kinds: Vec<_> = (0..3).map(|i| (KINDS[i], all.iter().map(|chat| chat.bytes[i]).sum::<u64>(), colors[i])).collect();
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
        let chats = all.iter().filter(|chat| chat.bytes != [0; 3]).take(MOST).enumerate().map(|(i, chat)| {
            let picture = if chat.saved { saved_avatar(px(32.)) } else { avatar(&chat.name, &chat.key, px(32.)) };
            let (id, name) = (chat.chat.clone(), chat.name.clone());
            let clear = small(format!("Clear {} {i}", chat.name), "Clear", true, theme, window, cx);
            let clear = clear.on_click(cx.listener(move |this, _, window, cx| this.ask_to_clear(id.clone(), &name, window, cx)));
            let line = div().h(px(54.)).flex().items_center().gap(px(12.)).child(picture);
            line.child(div().flex_1().min_w_0().truncate().text_color(theme.text).child(chat.name.clone()))
                .child(div().flex_none().text_color(theme.muted).child(amount(chat.bytes.iter().sum())))
                .child(clear)
                .into_any_element()
        });
        let chats = chats.collect();
        vec![
            section("", rows, "", theme).into_any_element(),
            section("By chat", chats, "Locked chats aren't counted or listed.", theme).into_any_element(),
        ]
    }

    fn ask_to_clear(&mut self, chat: Vec<u8>, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let clear = Choice::new("Clear", move |window, cx| {
            this.update(cx, |this, cx| this.clear(chat, window, cx)).ok();
        });
        let text = "Deletes this chat's photos, videos, files and voice messages from this computer, with the messages they came in. They can't be downloaded again.";
        self.dialog(format!("Clear {name}?"), text, vec![Choice::new("Cancel", |_, _| ()), clear.danger()], window, cx);
    }

    fn clear(&mut self, chat: Vec<u8>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stored) = self.stored.as_ref().and_then(|all| all.iter().find(|stored| stored.chat == chat)) else { return };
        let target = |item: &Vec<u8>| StorageTarget { conversation_id: chat.clone(), dispatch_id: item.clone() };
        let targets: Vec<_> = stored.items.iter().map(target).collect();
        self.change(|_| (), async move { remove_stored_media(targets).map(drop) }, window, cx);
    }
}
