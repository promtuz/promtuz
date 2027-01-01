//! Opening Settings over the chats, and going back.

use pz::api::profile;

use super::*;
use crate::forward::What;

impl ChatsScreen {
    pub(crate) fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.account.is_none() {
            return;
        }
        self.relock(cx);
        self.close_popup(window, cx);
        if let Some(settings) = &self.settings {
            return settings.update(cx, |settings, cx| settings.stay(window, cx));
        }
        self.end_search(window, cx);
        if let Some(chat) = &self.chat {
            chat.update(cx, |chat, _| chat.covered = true);
        }
        let settings = cx.new(|cx| Settings::new(window, cx));
        cx.subscribe_in(&settings, window, |this, _, event, window, cx| match event {
            settings::Event::Leave => cx.notify(),
            settings::Event::Gone => {
                this.close_settings(window, cx);
                this.wanted = this.after.take();
            },
            settings::Event::Open(popup) => this.open(popup.clone(), cx),
            settings::Event::Phrase => this.open_phrase(false, window, cx),
            settings::Event::Photo => this.choose_photo(window, cx, |this, photo, window, cx| {
                this.run(async move { profile::set_profile_picture_encoded(photo) }, window, cx);
            }).detach(),
            settings::Event::Code => this.add_someone(window, cx),
            settings::Event::Shortcuts => this.toggle_guide(&Shortcuts, window, cx),
            settings::Event::ResetLocks => this.reset_options(None, window, cx),
            settings::Event::Backup => this.open_backup(window, cx),
            settings::Event::Stickers => this.open_stickers(None, window, cx),
            settings::Event::Logs => this.send_to(What::Logs, "Promtuz logs".into(), window, cx),
        })
        .detach();
        self.settings = Some(settings);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            if let Some(chat) = &self.chat {
                chat.update(cx, |chat, _| chat.covered = false);
            }
            self.settle(window, cx);
            cx.notify();
        }
    }
}
