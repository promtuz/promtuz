//! What the right-click menu offers, and the questions some of it asks first.

use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::Pixels;
use gpui::Point;
use gpui::Window;
use pz::api::messaging;
use pz::api::messaging::ConversationRecord;
use pz::data::conversation::KIND_GROUP;
use pz::platform::CoreError;
use ui::Choice;
use ui::Popup;
use ui::icon;

use crate::ChatsScreen;
use crate::chat::Id;

pub(crate) type Done = Result<(), CoreError>;

impl ChatsScreen {
    pub(crate) fn open_menu(&mut self, id: Id, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.list.chats.iter().find(|chat| chat.id == id) else { return };
        let act = |act: fn(Id) -> Done| {
            let (screen, id) = (cx.weak_entity(), id.clone());
            move |window: &mut Window, cx: &mut App| {
                screen.update(cx, |this, cx| this.run(async move { act(id) }, window, cx)).ok();
            }
        };
        let ask = |ask: fn(&mut Self, ConversationRecord, &mut Window, &mut Context<Self>)| {
            let (screen, id) = (cx.weak_entity(), id.clone());
            move |window: &mut Window, cx: &mut App| {
                let window = window.window_handle();
                cx.spawn(async move |cx| {
                    let chat = cx.background_spawn(async { messaging::get_conversation(id) }).await;
                    if let Ok(Some(chat)) = chat {
                        window.update(cx, |_, window, cx| screen.update(cx, |this, cx| ask(this, chat, window, cx))).ok();
                    }
                })
                .detach();
            }
        };
        let mut choices = if chat.request { Self::answers(&id, cx) } else { vec![] };
        if !chat.locked && !chat.request {
            choices.push(match chat.pinned {
                true => Choice::new("Unpin", act(|id| messaging::set_conversation_pinned(id, false))).icon(icon::UNPIN),
                false => Choice::new("Pin", act(|id| messaging::set_conversation_pinned(id, true))).icon(icon::PIN),
            });
        }
        if !chat.request {
            choices.push(match chat.muted {
                true => Choice::new("Unmute", act(|id| messaging::set_conversation_muted(id, false))).icon(icon::VOLUME),
                false => Choice::new("Mute", act(|id| messaging::set_conversation_muted(id, true))).icon(icon::VOLUME_OFF),
            });
        }
        if self.people.names.contains_key(&chat.key) && !chat.locked && !chat.request {
            choices.push(Choice::new("Nickname", ask(Self::ask_nickname)).icon(icon::EDIT));
        }
        if !chat.locked && !chat.request {
            if chat.unread > 0 {
                choices.push(Choice::new("Mark read", act(messaging::mark_conversation_read)).icon(icon::MESSAGE_CHECK));
            }
            choices.push(Choice::new("Clear history", ask(Self::ask_clear)).icon(icon::BROOM));
            if !chat.saved {
                choices.push(Choice::new("Delete chat", ask(Self::ask_delete)).icon(icon::TRASH).danger());
            }
        }
        self.close_popup(window, cx);
        self.menu_of = Some(id);
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.open(menu, cx);
    }

    pub(crate) fn open(&mut self, popup: Entity<Popup>, cx: &mut Context<Self>) {
        cx.subscribe(&popup, |this, popup, _: &DismissEvent, cx| {
            this.popups.retain(|open| *open != popup);
            if this.popups.is_empty() {
                this.menu_of = None;
            }
            cx.notify();
        })
        .detach();
        self.popups.push(popup);
        cx.notify();
    }

    /// Before the next one is made, which remembers who has the keyboard.
    pub(crate) fn close_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popup) = self.popups.last() {
            popup.update(cx, |popup, cx| popup.close(window, cx));
        }
        self.menu_of = None;
    }

    pub(crate) fn dialog(
        &mut self, title: &'static str, text: String, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.close_popup(window, cx);
        let dialog = cx.new(|cx| Popup::dialog(title, text, choices, window, cx));
        self.open(dialog, cx);
    }

    /// Core's own runtime runs it: some of it talks to the network.
    pub(crate) fn run(&mut self, act: impl Future<Output = Done> + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            // `None` is core stopping.
            let Ok(Some(Err(error))) = pz::state::core().spawn(act).await else { return };
            eprintln!("a chat's menu failed: {error}");
            let text = match error {
                CoreError::Refused { msg } => msg,
                CoreError::Internal { .. } => "Try again in a moment.".into(),
            };
            this.update_in(cx, |this, window, cx| {
                this.dialog("That didn't work", text, vec![Choice::new("OK", |_, _| ())], window, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn sure(label: &'static str, act: impl Future<Output = Done> + Send + 'static, cx: &Context<Self>) -> Choice {
        let screen = cx.weak_entity();
        let run = move |window: &mut Window, cx: &mut App| {
            screen.update(cx, |this, cx| this.run(act, window, cx)).ok();
        };
        Choice::new(label, run).danger()
    }

    fn ask_clear(&mut self, chat: ConversationRecord, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!(
            "Delete every message in \"{}\" from this device. The chat itself stays, and nobody else loses anything. \
             This can't be undone.",
            chat.display_name
        );
        let id = chat.id;
        let clear = Self::sure("Clear", async move { messaging::clear_conversation_history(id) }, cx);
        self.dialog("Clear history?", text, vec![Choice::new("Cancel", |_, _| ()), clear], window, cx);
    }

    fn ask_delete(&mut self, chat: ConversationRecord, window: &mut Window, cx: &mut Context<Self>) {
        let cancel = Choice::new("Cancel", |_, _| ());
        let id = chat.id;
        if chat.kind != KIND_GROUP {
            let text = format!(
                "Delete your chat with {}? This removes the contact and all messages on this device. \
                 This can't be undone.",
                chat.display_name
            );
            let delete = async move {
                if let Some(peer) = chat.peer {
                    messaging::forget_contact(peer).await?;
                }
                // Forgetting does nothing for a chat that outlived its contact.
                messaging::delete_conversation(id, false)
            };
            let delete = Self::sure("Delete", delete, cx);
            return self.dialog("Delete chat?", text, vec![cancel, delete], window, cx);
        }
        if chat.owner_is_stuck {
            let text = "Remove the other members before leaving. You can do that on your phone.".into();
            return self.dialog("You own this group", text, vec![Choice::new("OK", |_, _| ())], window, cx);
        }
        let text = if chat.commits {
            "You'll leave the group first, so someone else can manage it. This deletes the group's messages from this \
             device and can't be undone."
        } else if chat.can_leave {
            "This deletes your messages and group access from this device. Other members won't be notified. Choose \
             Leave and delete to leave the group too. This can't be undone."
        } else {
            "This deletes the group's messages from this device. This can't be undone."
        };
        let mut choices = vec![cancel];
        if !chat.commits {
            let id = id.clone();
            choices.push(Self::sure("Delete", async move { messaging::delete_conversation(id, false) }, cx));
        }
        if chat.can_leave {
            let leave = async move {
                messaging::leave_group(id.clone()).await?;
                messaging::delete_conversation(id, false)
            };
            choices.push(Self::sure("Leave and delete", leave, cx));
        }
        self.dialog("Delete this group chat?", text.into(), choices, window, cx);
    }
}
