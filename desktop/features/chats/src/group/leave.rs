//! The panel and Delete chat share the same handover and final confirmation.

use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::Focusable;
use pz::chats::conversation::ROLE_ADMIN;
use pz::groups::Departure;
use pz::groups::LeavingAs;

use super::*;
use crate::pick::Pick;
use crate::pick::Picker;

struct ChooseOwner(Entity<Picker>);

impl EventEmitter<DismissEvent> for ChooseOwner {}

impl Focusable for ChooseOwner {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.0.focus_handle(cx)
    }
}

impl Render for ChooseOwner {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (f32::from(window.viewport_size().height) - 60.).min(500.);
        self.0.update(cx, |picker, _| picker.height = height - 42.);
        let close = kit::tool("Cancel", icon::morph::outlined::CLOSE, Theme::of(window), window, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        div()
            .id("choose owner")
            .role(Role::Dialog)
            .aria_label("Choose an owner")
            .w(px(380_f32.min(f32::from(window.viewport_size().width) - 40.)))
            .h(px(height))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, conversation::stay)
            .child(
                div().flex().items_center().justify_between().h(px(42.)).px(px(6.))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Choose an owner"))
                    .child(close),
            )
            .child(self.0.clone())
    }
}

fn outcome(review: &Departure) -> &'static str {
    match review.leaving_as() {
        LeavingAs::Alone => "You're the only member. Leaving will end the group.",
        LeavingAs::Member => "You won't receive new messages from this group.",
        LeavingAs::CoOwner => "You'll give up ownership. The remaining owners will keep running the group.",
        LeavingAs::LastOwner if review.appointing() =>
            "The new owner hasn't been confirmed yet. If you leave now, someone else may become the owner automatically.",
        LeavingAs::LastOwner =>
            "You're the last owner. If you leave now, an admin or another member will automatically become the owner.",
    }
}

fn failure(error: CoreError) -> String {
    match error {
        CoreError::Refused { msg } => msg,
        _ => "Try again in a moment.".into(),
    }
}

impl ChatsScreen {
    pub(crate) fn ask_leave(&mut self, id: Id, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.review_leave(id, delete, None, window, cx);
    }

    fn review_leave(&mut self, id: Id, delete: bool, appointed: Option<(Id, String)>, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(chat) = <[u8; 16]>::try_from(&*id) else { return };
        let epoch = self.private.epoch;
        let read = cx.background_spawn(async move {
            let review = Departure::review(chat).map_err(CoreError::from)?;
            let mut candidates = vec![];
            if review.leaving_as() == LeavingAs::LastOwner && !review.appointing() {
                let members = messaging::conversation_members(chat.to_vec())?;
                for member in members {
                    if member.active && review.can_appoint(&member.ipk) {
                        candidates.push(Chat {
                            id: member.ipk.clone(),
                            key: member.ipk,
                            name: member.name.into(),
                            line: if member.role == ROLE_ADMIN { "Admin" } else { "Member" }.into(),
                            ..Chat::default()
                        });
                    }
                }
                candidates.sort_by_cached_key(|person| person.name.to_lowercase());
            }
            Ok::<_, CoreError>((review, candidates))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |this, window, cx| {
                if this.private.epoch != epoch || !this.leave_visible(&id, delete, cx) {
                    return;
                }
                let (review, candidates) = match read {
                    Ok(value) => value,
                    Err(error) => return this.failed(failure(error), window, cx),
                };
                let reason = match appointed {
                    Some((who, name)) if review.is_owner(&who) => format!("{name} is now an owner. You'll give up ownership when you leave."),
                    Some(_) => return this.failed("The group changed. Check the owners before leaving.".into(), window, cx),
                    None => outcome(&review).to_string(),
                };
                let (title, action, history) = if delete {
                    ("Leave and delete this chat?", "Leave and delete", "This also deletes the chat history from this device. This can't be undone.")
                } else {
                    ("Leave this group?", "Leave", "Your chat history stays on this device.")
                };
                let text = if delete {
                    let group = this.list.chats.iter().find(|chat| chat.id == id).map(|chat| conversation::one_line(&chat.name));
                    let group = group.filter(|name| !name.is_empty()).unwrap_or_else(|| "this group".into());
                    format!("You'll leave {group}. {reason} {history}")
                } else {
                    format!("{reason} {history}")
                };
                let mut choices = vec![Choice::new("Cancel", |_, _| ())];
                if !candidates.is_empty() {
                    let (screen, id, review) = (cx.weak_entity(), id.clone(), review.clone());
                    choices.push(Choice::new("Choose owner", move |window, cx| {
                        screen.update(cx, |this, cx| this.choose_owner(id, delete, review, candidates, window, cx)).ok();
                    }));
                }
                let leave = async move {
                    review.confirm()?;
                    if delete {
                        messaging::delete_conversation(id, false).map_err(|_| CoreError::Refused {
                            msg: "You left the group, but the chat couldn't be deleted. Try deleting it again.".into(),
                        })?;
                    }
                    Ok(())
                };
                choices.push(Self::sure(action, leave, cx));
                this.dialog(title, text, choices, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn leave_visible(&self, id: &Id, delete: bool, cx: &App) -> bool {
        (delete || self.group.id.as_ref() == Some(id))
            && self.list.chats.iter().any(|chat| chat.id == *id && (!chat.locked || self.private.allows(id)))
            && self.popups.iter().all(|popup| popup.read(cx).closing)
    }

    fn choose_owner(&mut self, id: Id, delete: bool, review: Departure, candidates: Vec<Chat>, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| {
            let mut picker = Picker::new(candidates, "No members available", window, cx);
            picker.most = 1;
            picker
        });
        let view = cx.new(|_| ChooseOwner(picker.clone()));
        let popup = cx.new(|cx| Popup::view(None, view, window, cx));
        let weak = popup.downgrade();
        cx.subscribe_in(&picker, window, move |this, picker, event, window, cx| {
            if !weak.upgrade().is_some_and(|popup| !popup.read(cx).closing) {
                return;
            }
            if matches!(event, Pick::Cancel) {
                return this.close_popup(window, cx);
            }
            let picker = picker.read(cx);
            let Some(picked) = picker.picked.first() else { return };
            let Some(person) = picker.list.chats.iter().find(|person| person.id == *picked) else { return };
            let Ok(who) = <[u8; 32]>::try_from(&**picked) else { return };
            let (id, review, name) = (id.clone(), review.clone(), conversation::one_line(&person.name));
            let text = format!("{name} will be able to change the group and remove anyone, including you. You'll stay until you confirm leaving.");
            let screen = cx.weak_entity();
            let make = Choice::new("Make owner", move |window, cx| {
                screen.update(cx, |this, cx| {
                    this.appoint_owner(id, delete, review, (who, name), window, cx);
                }).ok();
            });
            this.dialog("Make them an owner?", text, vec![Choice::new("Cancel", |_, _| ()), make], window, cx);
        }).detach();
        self.open(popup, cx);
    }

    fn appoint_owner(&mut self, id: Id, delete: bool, review: Departure, (who, name): ([u8; 32], String), window: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.private.epoch;
        cx.spawn_in(window, async move |this, cx| {
            let result = pz::state::core().spawn(review.appoint(who)).await;
            this.update_in(cx, |this, window, cx| {
                this.read_group(cx);
                if this.private.epoch != epoch || !this.leave_visible(&id, delete, cx) {
                    return;
                }
                match result {
                    Ok(Some(Ok(true))) => this.review_leave(id, delete, Some((who.to_vec(), name)), window, cx),
                    Ok(Some(Ok(false))) => {
                        let text = format!("You're still in the group. Wait until {name} is listed as an owner before leaving.");
                        this.dialog("Owner change pending", text, vec![Choice::new("OK", |_, _| ())], window, cx);
                    },
                    Ok(Some(Err(error))) => this.failed(failure(error.into()), window, cx),
                    _ => this.failed("Couldn't confirm the change. Check the group before leaving.".into(), window, cx),
                }
            }).ok();
        }).detach();
    }
}
