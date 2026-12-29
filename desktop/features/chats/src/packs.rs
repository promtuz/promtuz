//! The dialog that makes a pack of stickers. It goes on in whichever chat is open.

use conversation::Made;
use conversation::PackMaker;
use gpui::AppContext;
use gpui::Context;
use gpui::Window;
use pz::api::stickers::StickerPackRecord;
use ui::Choice;
use ui::Popup;

use crate::ChatsScreen;

impl ChatsScreen {
    /// What was chosen for it before is still there.
    pub(crate) fn make_pack(&mut self, into: Option<StickerPackRecord>, window: &mut Window, cx: &mut Context<Self>) {
        let kept = self.making.iter().position(|(it, _)| it.read(cx).is_for(&into)).map(|at| self.making.remove(at).0);
        let maker = kept.unwrap_or_else(|| {
            let maker = cx.new(|cx| PackMaker::new(into, window, cx));
            cx.subscribe_in(&maker, window, |this, maker, Made(made), window, cx| {
                let Some(at) = this.making.iter().position(|(it, _)| it == maker) else { return };
                let gone = this.making[at].1.upgrade().is_none_or(|popup| popup.read(cx).closing);
                match made {
                    Ok(()) => drop(this.making.remove(at)),
                    Err(error) if gone => {
                        let ok = Choice::new("OK", |_, _| ());
                        this.dialog("The stickers weren’t published", error.to_string(), vec![ok], window, cx);
                    },
                    Err(_) => {},
                }
            })
            .detach();
            maker
        });
        self.close_popup(window, cx);
        let popup = cx.new(|cx| Popup::view(None, maker.clone(), window, cx));
        self.making.push((maker, popup.downgrade()));
        self.open(popup, cx);
    }
}
