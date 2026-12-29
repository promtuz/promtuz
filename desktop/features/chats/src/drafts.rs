//! What was written and not sent, while no window is open and until the app runs again.

use gpui::Global;

use super::*;

/// From a window that was closed.
pub(crate) struct Left(HashMap<Id, Kept>);

impl Global for Left {}

/// For when the app quits without a window.
pub fn start(cx: &App) {
    cx.on_app_quit(|cx| {
        if let Some(Left(kept)) = cx.try_global() {
            store_all(kept);
        }
        async {}
    })
    .detach();
}

fn store(id: &Id, draft: Option<draft::Draft>) {
    if let Ok(id) = <[u8; 16]>::try_from(&**id)
        && draft::set(&id, draft.as_ref()).is_err()
    {
        session::logs::note("a draft couldn't be stored");
    }
}

fn store_all(kept: &HashMap<Id, Kept>) {
    kept.iter().for_each(|(id, kept)| store(id, kept.to_store(true)));
}

impl ChatsScreen {
    pub(crate) fn watch_drafts(cx: &mut Context<Self>) -> HashMap<Id, Kept> {
        cx.on_release(|this, cx| {
            this.keep_open(cx);
            cx.set_global(Left(std::mem::take(&mut this.kept)));
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.keep_open(cx);
            store_all(&this.kept);
            async {}
        })
        .detach();
        if cx.has_global::<Left>() { cx.remove_global::<Left>().0 } else { HashMap::new() }
    }

    /// The open chat's too, unless it was unlocked to be here.
    fn keep_open(&mut self, cx: &mut App) {
        if let Some(chat) = self.chat.as_ref().filter(|chat| !self.private.allows(&chat.read(cx).chat)) {
            let (id, kept) = chat.update(cx, |chat, cx| (chat.chat.clone(), chat.keep(cx)));
            self.kept.insert(id, kept);
        }
    }

    pub(crate) fn store_draft(&mut self, id: &Id, cx: &mut Context<Self>) {
        let (chat, draft) = (id.clone(), self.kept.get(id).and_then(|kept| kept.to_store(false)));
        let before = std::mem::replace(&mut self.storing, Task::ready(()));
        self.storing = cx.background_spawn(async move {
            before.await;
            store(&chat, draft);
        });
    }

    /// What its row says instead of its last message.
    pub(crate) fn draft_line(&self, chat: &Chat) -> Option<String> {
        let here = !chat.locked && self.list.selected.as_ref() != Some(&chat.id);
        self.kept.get(&chat.id).filter(|_| here)?.line()
    }
}
