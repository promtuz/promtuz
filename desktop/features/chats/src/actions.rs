//! What the right-click menu offers, and the questions some of it asks first.

use gpui::Action as _;
use gpui::App;
use gpui::AppContext as _;
use gpui::ClickEvent;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::Entity;
use gpui::Pixels;
use gpui::Point;
use gpui::Role;
use gpui::Stateful;
use gpui::Window;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;
use pz::api::messaging;
use pz::api::messaging::ConversationRecord;
use pz::chats::conversation::KIND_GROUP;
use pz::platform::CoreError;
use ui::Choice;
use ui::Popup;
use ui::Theme;
use ui::clear;
use ui::icon;
use ui::mix;
use ui::surface;

use crate::ChatsScreen;
use crate::GroupInfo;
use crate::HEADER;
use crate::chat::Id;

pub(crate) type Done = Result<(), CoreError>;
type Question = fn(&mut ChatsScreen, ConversationRecord, &mut Window, &mut Context<ChatsScreen>);

impl ChatsScreen {
    /// Of the open chat, in its header.
    pub(crate) fn more_button(&self, id: Id, shown: f32, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (over, edge, ring) = (theme.card_high, theme.accent, self.more.clone());
        div()
            .id("more")
            .role(Role::Button)
            .aria_label("More")
            .track_focus(&self.more)
            .absolute()
            .top(px((HEADER - 34.) / 2.))
            .right(px(8.))
            .size(px(34.))
            .opacity(shown)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(13., move |hovered, window| {
                (if hovered { over } else { clear(over) }, mix(clear(edge), edge, ui::focused(&ring, window)))
            }))
            .child(svg().path(icon::actions::outlined::MORE).relative().size(px(18.)).text_color(theme.text))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let at = point(event.position().x, px(HEADER - 5.));
                this.open_menu(id.clone(), at, true, window, cx);
            }))
    }

    /// `whole` when it stands for the open chat. A row has only what is done often.
    pub(crate) fn open_menu(&mut self, id: Id, at: Point<Pixels>, whole: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.list.chats.iter().find(|chat| chat.id == id) else { return };
        let act = |act: fn(Id) -> Done| {
            let (screen, id) = (cx.weak_entity(), id.clone());
            move |window: &mut Window, cx: &mut App| {
                screen.update(cx, |this, cx| this.run(async move { act(id) }, window, cx)).ok();
            }
        };
        let ask = |ask: Question| {
            let (screen, id) = (cx.weak_entity(), id.clone());
            move |window: &mut Window, cx: &mut App| drop(screen.update(cx, |this, cx| this.ask_about(id, ask, window, cx)))
        };
        let mut choices = if chat.request { Self::answers(&id, cx) } else { vec![] };
        if !chat.locked && !chat.request {
            if chat.unread > 0 && !whole {
                choices.push(Choice::new("Mark read", act(messaging::mark_conversation_read)).icon(icon::chat::outlined::MESSAGE_CHECK));
            }
            choices.push(match chat.pinned {
                true => Choice::new("Unpin", act(|id| messaging::set_conversation_pinned(id, false))).icon(icon::chat::outlined::UNPIN),
                false => Choice::new("Pin", act(|id| messaging::set_conversation_pinned(id, true))).icon(icon::chat::outlined::PIN),
            });
        }
        if !chat.request {
            choices.push(match chat.muted {
                true => Choice::new("Unmute", act(|id| messaging::set_conversation_muted(id, false))).icon(icon::media::outlined::VOLUME),
                false => Choice::new("Mute", act(|id| messaging::set_conversation_muted(id, true))).icon(icon::media::outlined::VOLUME_OFF),
            });
        }
        if whole && self.people.names.contains_key(&chat.key) && !chat.locked && !chat.request {
            let (screen, peer) = (cx.weak_entity(), chat.key.clone());
            let nickname = move |window: &mut Window, cx: &mut App| drop(screen.update(cx, |this, cx| this.ask_nickname(peer, window, cx)));
            choices.push(Choice::new("Nickname", nickname).icon(icon::actions::outlined::EDIT));
        }
        if whole {
            self.private_choices(chat, &mut choices, cx);
        }
        if !chat.locked && !chat.request {
            if whole || chat.saved {
                choices.push(Choice::new("Clear history", ask(Self::ask_clear)).icon(icon::actions::outlined::BROOM));
            }
            if !chat.saved {
                choices.push(Choice::new("Delete chat", ask(Self::ask_delete)).icon(icon::actions::outlined::TRASH).danger());
            }
        }
        if whole && self.group.is_there() {
            let screen = cx.weak_entity();
            let (label, path) = match self.group.id {
                Some(_) => ("Group info", icon::people::outlined::USERS),
                None => ("Contact info", icon::people::outlined::USER),
            };
            let info = Choice::new(label, move |window, cx| drop(screen.update(cx, |this, cx| this.toggle_group(window, cx))));
            choices.insert(0, info.icon(path).keys(GroupInfo.name(), cx));
        }
        self.close_popup(window, cx);
        self.menu_of = (!whole).then_some(id);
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

    /// As `close_popup`, but the contacts stay below what asks about one of them.
    pub(crate) fn make_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popups.last().is_none_or(|top| self.new.upgrade().as_ref() != Some(top)) {
            self.close_popup(window, cx);
        }
    }

    /// Reads the chat first.
    pub(crate) fn ask_about(&mut self, id: Id, ask: Question, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.background_spawn(async { messaging::get_conversation(id) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(chat)) = chat.await {
                this.update_in(cx, |this, window, cx| ask(this, chat, window, cx)).ok();
            }
        })
        .detach();
    }

    pub(crate) fn failed(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog("That didn't work", text, vec![Choice::new("OK", |_, _| ())], window, cx);
    }

    pub(crate) fn dialog(
        &mut self, title: &'static str, text: String, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.make_room(window, cx);
        let dialog = cx.new(|cx| Popup::dialog(title, text, choices, window, cx));
        self.open(dialog, cx);
    }

    pub(crate) fn run(&mut self, act: impl Future<Output = Done> + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let Some(text) = session::run(act).await else { return };
            this.update_in(cx, |this, window, cx| {
                this.failed(text, window, cx);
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

    pub(crate) fn ask_delete(&mut self, chat: ConversationRecord, window: &mut Window, cx: &mut Context<Self>) {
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
        if chat.commits && chat.can_leave {
            return self.ask_leave(id, true, window, cx);
        }
        let text = if chat.can_leave {
            "Delete removes this chat and its messages from this device without notifying anyone. \
             To leave the group too, choose Leave and delete. Deleting can't be undone."
        } else {
            "This deletes the group's messages from this device. This can't be undone."
        };
        let local = id.clone();
        let delete = Self::sure("Delete", async move { messaging::delete_conversation(local, false) }, cx);
        let mut choices = vec![cancel, delete];
        if chat.can_leave {
            let screen = cx.weak_entity();
            choices.push(Choice::new("Leave and delete…", move |window, cx| {
                screen.update(cx, |this, cx| this.ask_leave(id, true, window, cx)).ok();
            }));
        }
        self.dialog("Delete this group chat?", text.into(), choices, window, cx);
    }
}
