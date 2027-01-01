//! Choosing an emoji, to write or to react with, or a sticker.

use pz::sync::app_prefs;
use ui::EmojiPicker;
use ui::Picked;

use super::*;
use crate::stickers::panel;
use crate::stickers::were_last;

/// The last ones used, parted by spaces.
pub const RECENT: &str = "emoji_recent";

impl Conversation {
    pub(crate) fn pick_emoji(
        &mut self, at: Point<Pixels>, stickers: bool, window: &mut Frame, cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &'static str, &mut Context<Self>) + 'static,
    ) {
        let recent = cx.background_spawn(async { (app_prefs::get(RECENT).unwrap_or_default(), were_last()) });
        cx.spawn_in(window, async move |this, cx| {
            let (mut recent, last) = recent.await;
            this.update_in(cx, |this, window, cx| {
                if this.left {
                    return;
                }
                let picker = cx.new(|cx| EmojiPicker::new(recent.split(' '), window, cx));
                cx.subscribe_in(&picker, window, move |this, picker, picked, window, cx| {
                    // It takes clicks until it has faded out.
                    if this.left || this.closed.is_some() {
                        return;
                    }
                    let Picked(emoji) = *picked;
                    then(this, emoji, cx);
                    let old = recent.split(' ').filter(|it| *it != emoji && !it.is_empty());
                    recent = std::iter::once(emoji).chain(old).take(ui::RECENT).collect::<Vec<_>>().join(" ");
                    let recent = recent.clone();
                    cx.background_spawn(async move { app_prefs::set(RECENT, &recent) }).detach();
                    // Writing took the keyboard.
                    if window.modifiers().shift {
                        let picker = picker.focus_handle(cx);
                        window.defer(cx, move |window, cx| picker.focus(window, cx));
                    }
                })
                .detach();
                let popup = if stickers {
                    let panel = panel(picker, last, window, cx);
                    cx.new(|cx| Popup::view(Some(at), panel, window, cx))
                } else {
                    cx.new(|cx| Popup::view(Some(at), picker, window, cx))
                };
                cx.emit(Event::Open(popup));
            })
            .ok();
        })
        .detach();
    }
}
