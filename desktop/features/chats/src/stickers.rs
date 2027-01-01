//! The page with every pack of stickers, over whatever is open.

use conversation::StickerPage;
use conversation::Said;
use gpui::AppContext;
use gpui::Context;
use gpui::Window;
use ui::Choice;
use ui::Popup;

use crate::ChatsScreen;
use crate::chat::Id;

impl ChatsScreen {
    /// One that was closed before it had saved everything opens again as it was.
    pub(crate) fn open_stickers(&mut self, pack: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.stickers.upgrade().unwrap_or_else(|| {
            let page = cx.new(|cx| StickerPage::new(window, cx));
            cx.subscribe_in(&page, window, |this, _, said, window, cx| match said {
                Said::Open(popup) => this.open(popup.clone(), cx),
                Said::Complain(title, why) => {
                    let why = cx.new(|cx| Popup::dialog(*title, why.to_string(), vec![Choice::new("OK", |_, _| ())], window, cx));
                    this.open(why, cx);
                },
            })
            .detach();
            self.stickers = page.downgrade();
            page
        });
        page.update(cx, |page, cx| page.show(pack, cx));
        self.close_popup(window, cx);
        let popup = cx.new(|cx| Popup::full(page, StickerPage::close, window, cx));
        self.open(popup, cx);
    }
}
