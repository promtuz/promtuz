use platform::Owner;
use privacy::PrivateResetOption;

use super::*;

fn label(option: &PrivateResetOption) -> String {
    match &option.tag {
        Some(tag) => format!("Hidden chat {}", tag.code),
        None => option.name.clone(),
    }
}

impl ChatsScreen {
    pub(crate) fn reset_options(&mut self, only: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        let revision = self.private.revision;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async { privacy::locked_conversation_reset_options() }).await;
            this.update_in(cx, |this, window, cx| {
                if !window.is_window_active() || revision != this.private.revision { return }
                let mut options = match result {
                    Ok(options) => options,
                    Err(err) => return this.failed(error(err), window, cx),
                };
                if let Some(id) = only {
                    if let Some(option) = options.into_iter().find(|it| it.conversation_id == id) {
                        this.confirm_reset(option, window, cx);
                    } else {
                        this.dialog("Reset unavailable", "This chat doesn’t allow a reset.".into(),
                            vec![Choice::new("OK", |_, _| {})], window, cx);
                    }
                    return;
                }
                options.sort_by_key(|it| std::cmp::Reverse(it.locked_at));
                let rows = options.iter().map(|it| {
                    let date = if it.locked_at == 0 { String::new() } else { session::when(it.locked_at) };
                    Row::new(label(it), date)
                }).collect();
                let note = if options.is_empty() {
                    "No chats are available to reset."
                } else {
                    "Choose the chat whose code you forgot. Hidden chats appear by tag."
                };
                this.panel("Reset a locked chat", note.into(), rows, window, cx, move |this, at, window, cx| {
                    this.confirm_reset(options[at].clone(), window, cx);
                });
            }).ok();
        }).detach();
    }

    fn confirm_reset(&mut self, option: PrivateResetOption, window: &mut Window, cx: &mut Context<Self>) {
        let (action, consequence) = if option.tag.is_some() {
            ("Delete chat", "This permanently deletes the chat and its history from this computer. You can add the contact again.")
        } else if option.is_group {
            ("Delete history", "This permanently deletes the locked history here. You stay in the group. Another member must come online to restore messaging.")
        } else {
            ("Delete history", "This permanently deletes the locked history here. The contact stays and you can start a new chat.")
        };
        let text = format!("Reset {}? {consequence}", label(&option));
        let screen = cx.weak_entity();
        let yes = Choice::new(action, move |window, cx| {
            screen.update(cx, |this, cx| {
                if this.private.waiting() || !window.is_window_active() { return }
                this.private.busy = true;
                let prompt = option.needs_screen_lock.then(|| platform::confirm_owner("reset a locked chat", cx));
                cx.spawn_in(window, async move |this, cx| {
                    let answer = match prompt { Some(prompt) => prompt.await, None => Owner::Confirmed };
                    platform::returned(cx).await;
                    let ready = this.update_in(cx, |this, window, cx| {
                        if window.is_window_active() && matches!(answer, Owner::Confirmed)
                            && !matches!(Session::get(cx).read(cx), Session::Running(ConnectionState::Removed))
                        {
                            return true;
                        }
                        this.private.busy = false;
                        let reason = match answer {
                            Owner::Confirmed => "Promtuz wasn't in front. Try the reset again.",
                            Owner::Cancelled => "Verification was cancelled. No history was deleted.",
                            _ => "Verification is unavailable. Set up device authentication and try again.",
                        };
                        this.failed(reason.into(), window, cx);
                        false
                    });
                    if !matches!(ready, Ok(true)) { return }
                    let verified = option.needs_screen_lock;
                    let result = cx.background_spawn(async move {
                        privacy::reset_private_conversation_checked(option, verified)
                    }).await;
                    this.update_in(cx, |this, window, cx| {
                        this.private.busy = false;
                        match result {
                            Ok(()) => this.dialog("Chat reset", "The locked history was removed from this computer.".into(),
                                vec![Choice::new("OK", |_, _| {})], window, cx),
                            Err(err) => this.failed(error(err), window, cx),
                        }
                    }).ok();
                }).detach();
            }).ok();
        }).danger();
        self.dialog("Reset a locked chat?", text, vec![Choice::new("Cancel", |_, _| {}), yes], window, cx);
    }
}
