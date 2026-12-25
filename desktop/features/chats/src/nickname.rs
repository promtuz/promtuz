//! A name for someone that only we see.

use gpui::Context;
use gpui::Window;
use gpui::prelude::*;
use pz::api::messaging::ConversationRecord;
use pz::api::profile;
use ui::Answer;
use ui::Ask;
use ui::Popup;

use crate::ChatsScreen;

/// Core takes no more.
const CHARS: usize = 32;

impl ChatsScreen {
    pub(crate) fn ask_nickname(&mut self, chat: ConversationRecord, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = chat.peer else { return };
        let who = peer.clone();
        let old = cx.background_executor().spawn(async { profile::person_profile(who).map(|it| it.nickname).unwrap_or_default() });
        cx.spawn_in(window, async move |this, cx| {
            let old = old.await;
            this.update_in(cx, |this, window, cx| {
                let note = "Only you see it. Leave it empty to use their own name.";
                let view = cx.new(|cx| Ask::new("Nickname", note, true, vec![("Nickname", old.into(), CHARS)], window, cx));
                cx.subscribe_in(&view, window, move |this, _, Answer(name), window, cx| {
                    let (peer, name) = (peer.clone(), name.concat());
                    this.run(async move { profile::set_contact_nickname(peer, name) }, window, cx);
                })
                .detach();
                this.close_popup(window, cx);
                let popup = cx.new(|cx| Popup::view(None, view, window, cx));
                this.open(popup, cx);
            })
            .ok();
        })
        .detach();
    }
}
