//! Only this screen may keep a chat open. A session never survives leaving its conversation.

mod code;
mod policy;
mod reset;

use std::time::SystemTime;

use code::Action;
use code::Code;
use code::Mode;
use gpui::WeakEntity;
use policy::Panel;
use policy::Row;
use pz::api::messaging;
use pz::api::privacy;
use pz::api::privacy::LockPolicy;
use pz::platform::CoreError;
use ui::Choice;

use super::*;

/// Seconds to pick a file for an open locked chat.
const CHOOSING: u32 = 120;

#[derive(Default)]
pub(super) struct Access {
    open: Option<Opened>,
    form: Option<WeakEntity<Popup>>,
    panel: Option<WeakEntity<Panel>>,
    busy: bool,
    checking_search: bool,
    closing: usize,
    pub epoch: u64,
    pub revision: u64,
    pub has_codes: bool,
    /// The last one that was locked here, and when.
    locked: Option<(Id, Instant)>,
    /// Since when, how many seconds it may last, and what locks at their end.
    away: Option<(SystemTime, u32, Task<()>)>,
}

struct Opened {
    id: Id,
    hidden: Option<Chat>,
    policy: LockPolicy,
    capture: Option<Capture>,
}

struct Capture;

impl Capture {
    fn protect(policy: &LockPolicy) -> Option<Self> {
        (!policy.screenshots).then(|| {
            platform::hide_from_capture(true);
            Self
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        platform::hide_from_capture(false);
    }
}

impl Access {
    pub fn allows(&self, id: &Id) -> bool {
        self.open.as_ref().is_some_and(|it| it.id == *id)
    }

    pub fn locked(&self, id: &Id) -> Option<Instant> {
        self.locked.as_ref().filter(|(chat, _)| chat == id).map(|(_, at)| *at)
    }

    pub fn covered(&self) -> bool {
        self.away.is_some()
    }

    pub fn include_hidden(&self, chats: &mut Vec<Chat>) {
        if let Some(chat) = self.open.as_ref().and_then(|it| it.hidden.as_ref())
            && !chats.iter().any(|it| it.id == chat.id)
        {
            chats.insert(0, chat.clone());
        }
    }

    fn waiting(&self) -> bool {
        self.busy || self.closing > 0
    }
}

fn error(err: CoreError) -> String {
    match err {
        CoreError::Refused { msg } => msg,
        CoreError::Internal { .. } => "Couldn’t update the chat. Try again.".into(),
    }
}

fn unlock(target: Option<Id>, code: String, generation: u64) -> Result<Option<Opened>, String> {
    let id = match target {
        Some(id) => privacy::unlock_private_conversation_for(id, code, generation),
        None => privacy::unlock_private_conversation(code, generation),
    }.map_err(error)?;
    let Some(id) = id else { return Ok(None) };
    let changed = "This chat changed on another device. Try again.";
    let settings = privacy::lock_settings(id.clone()).ok_or(changed)?;
    let hidden = if settings.hidden {
        let record = messaging::get_conversation(id.clone()).map_err(error)?.ok_or(changed)?;
        Some(Chat {
            id: id.clone(),
            key: record.peer.ok_or(changed)?,
            name: record.display_name.into(),
            locked: true,
            line: "Hidden chat".into(),
            ..Chat::default()
        })
    } else {
        None
    };
    Ok(Some(Opened { id, hidden, policy: settings.policy, capture: None }))
}

impl ChatsScreen {
    pub(super) fn watch_locks(window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                if let Some((since, delay, _)) = this.private.away.take() {
                    if since.elapsed().map_or(true, |age| age.as_secs() >= delay as u64) {
                        this.relock(cx);
                    }
                    cx.notify();
                }
                return;
            }
            if this.private.has_codes && this.field.focus_handle(cx).is_focused(window) {
                this.end_search(window, cx);
            }
            if let Some(popup) = this.private.form.take().and_then(|it| it.upgrade()) {
                this.popups.retain(|it| it != &popup);
                this.focus.focus(window, cx);
                cx.notify();
            }
            let mut delay = this.private.open.as_ref().map_or(0, |it| it.policy.auto_lock_secs);
            if conversation::is_choosing(cx) {
                delay = delay.max(CHOOSING);
            }
            if delay == 0 || this.private.busy {
                this.relock(cx);
            } else if this.private.away.is_none() {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(delay as u64)).await;
                    this.update(cx, |this, cx| this.relock(cx)).ok();
                });
                this.private.away = Some((SystemTime::now(), delay, task));
                cx.notify();
            }
        }).detach();
        cx.on_release(|this, cx| {
            if this.private.open.is_some() || this.private.busy {
                privacy::cancel_private_unlocks();
                cx.background_spawn(async { privacy::lock_private_conversations() }).detach();
            }
        }).detach();
    }

    pub(super) fn lock_changed(&mut self, tables: &[String], cx: &mut Context<Self>) {
        if !tables.iter().any(|t| t == "private_sessions" || t == "private_conversations") { return }
        self.private.revision += 1;
        if let Some(open) = &self.private.open {
            if !privacy::is_private_conversation_unlocked(open.id.clone()) {
                self.relock(cx);
            }
        } else if tables.iter().any(|it| it == "private_conversations") {
            // A remote lock can arrive over any ordinary popup, viewer or search result.
            self.private.epoch += 1;
            self.popups.clear();
            self.menu_of = None;
            self.found = Found::default();
            self.last = None;
            self.group = Group::new();
            Voice::get(cx).update(cx, |voice, cx| voice.stop(cx));
            cx.notify();
        }
    }

    fn seal(&mut self, cx: &mut Context<Self>) {
        self.private.closing += 1;
        cx.spawn(async move |this, cx| {
            cx.background_spawn(async { privacy::lock_private_conversations() }).await;
            this.update(cx, |this, cx| {
                this.private.closing -= 1;
                cx.notify();
            }).ok();
        }).detach();
    }

    pub(super) fn relock(&mut self, cx: &mut Context<Self>) {
        if self.private.open.is_none() && !self.private.busy { return }
        self.private.epoch += 1;
        self.private.revision += 1;
        self.private.away = None;
        self.private.checking_search = false;
        if self.private.busy { privacy::cancel_private_unlocks() }
        if let Some(open) = self.private.open.take() {
            let id = &open.id;
            self.hide_content(id, cx);
            if open.hidden.is_some() {
                let rows = self.list.chats.iter().filter(|it| it.id != *id).cloned().collect();
                self.list.set(rows, &self.query, false);
            }
            self.seal(cx);
        }
        cx.notify();
    }

    pub(super) fn hide_content(&mut self, id: &Id, cx: &mut Context<Self>) {
        self.kept.remove(id);
        self.wanted.take_if(|wanted| wanted == id);
        self.typing.retain(|(chat, _), _| chat != id);
        if self.chat.as_ref().is_some_and(|it| &it.read(cx).chat == id) {
            if let Some(chat) = self.chat.take() {
                chat.update(cx, |chat, cx| drop(chat.keep(cx)));
            }
            self.list.deselect();
            self.group = Group::new();
            self.open.jump(0.);
        }
        self.last = None;
        self.popups.clear();
        self.menu_of = None;
        self.list.gone.clear();
        Voice::get(cx).update(cx, |voice, cx| voice.stop(cx));
        cx.notify();
    }

    pub(super) fn private_choices(&self, chat: &Chat, choices: &mut Vec<Choice>, cx: &Context<Self>) {
        if chat.saved || chat.request { return }
        let entry = |title, mode| {
            let (screen, id) = (cx.weak_entity(), chat.id.clone());
            Choice::new(title, move |window, cx| {
                screen.update(cx, |this, cx| this.code(id, mode, window, cx)).ok();
            })
        };
        if self.private.allows(&chat.id) {
            let (screen, id) = (cx.weak_entity(), chat.id.clone());
            let now = screen.clone();
            choices.push(Choice::new("Lock now", move |_, cx| {
                now.update(cx, |this, cx| this.relock(cx)).ok();
            }).icon(icon::privacy::outlined::LOCK));
            choices.push(Choice::new("Lock settings", move |window, cx| {
                screen.update(cx, |this, cx| this.lock_settings(id, window, cx)).ok();
            }).icon(icon::settings::outlined::GEAR));
        } else if chat.locked {
            choices.push(entry("Unlock chat", Mode::Unlock).icon(icon::privacy::outlined::LOCK));
        } else {
            choices.push(entry("Lock chat", Mode::Lock).icon(icon::privacy::outlined::LOCK));
            if !chat.is_group() { choices.push(entry("Hide chat", Mode::Hide).icon(icon::privacy::outlined::HIDDEN_CHAT)) }
        }
    }

    pub(super) fn ask_unlock(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        self.code(id, Mode::Unlock, window, cx);
    }

    fn code(&mut self, id: Id, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.private.open.is_some() && !self.private.allows(&id) { self.relock(cx) }
        self.close_popup(window, cx);
        let view = cx.new(|cx| Code::new(mode, window, cx));
        let popup = cx.new(|cx| Popup::view(None, view.clone(), window, cx));
        self.private.form = Some(popup.downgrade());
        cx.subscribe_in(&view, window, move |this, view, event, window, cx| {
            if this.private.waiting() {
                view.update(cx, |form, cx| form.fail("Finishing the previous request. Try again.".into(), cx));
                return;
            }
            if matches!(event, Action::Forgot) {
                return this.reset_options(Some(id.clone()), window, cx);
            }
            let Some(code) = view.update(cx, Code::take) else { return };
            if mode == Mode::Unlock {
                this.check_code(Some((id.clone(), view.downgrade())), code, window, cx);
                return;
            }
            this.private.busy = true;
            // The list may show it locked before this is told.
            let now = cx.background_executor().now();
            this.private.locked = (mode == Mode::Lock).then(|| (id.clone(), now));
            let chat = id.clone();
            let answer = view.downgrade();
            cx.spawn_in(window, async move |this, cx| {
                let id = chat.clone();
                let done = cx.background_spawn(async move {
                    match mode {
                        Mode::Lock => privacy::lock_conversation(id, code).map(|_| None),
                        Mode::Change => privacy::change_private_code(id, code).map(|_| None),
                        Mode::Hide => {
                            let result = privacy::hide_conversation(id, Some(code));
                            privacy::lock_private_conversations();
                            result.map(Some)
                        },
                        Mode::Unlock => unreachable!(),
                    }
                }).await;
                this.update_in(cx, |this, window, cx| {
                    this.private.busy = false;
                    match done {
                        Ok(tag) => {
                            if mode != Mode::Change { this.hide_content(&chat, cx) }
                            if mode == Mode::Lock { this.private.locked = Some((chat, cx.background_executor().now())) }
                            this.close_popup(window, cx);
                            if let Some(tag) = tag.filter(|_| window.is_window_active()) {
                                this.hidden_notice(tag, window, cx);
                            }
                        },
                        Err(err) => {
                            this.private.locked = None;
                            let text = error(err);
                            if answer.update(cx, |view, cx| view.fail(text.clone(), cx)).is_err() {
                                this.failed(text, window, cx);
                            }
                        },
                    }
                }).ok();
            }).detach();
        }).detach();
        self.open(popup, cx);
    }

    fn hidden_notice(&mut self, tag: privacy::HiddenTag, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("Type the code in Search and press Enter to open it. If you forget the code, identify this chat by its tag, {}.", tag.code);
        self.dialog("Chat hidden", text, vec![Choice::new("OK", |_, _| {})], window, cx);
    }

    pub(super) fn search_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.private.has_codes && self.query.chars().count() >= 6 && self.query.len() <= 256 && !self.list.requests {
            if !self.private.waiting() {
                self.check_code(None, self.query.to_string(), window, cx);
            }
        } else {
            self.first_result(window, cx);
        }
    }

    pub(super) fn search_changed(&mut self) {
        if self.private.checking_search {
            self.private.epoch += 1;
            self.private.checking_search = false;
            privacy::cancel_private_unlocks();
        }
    }

    fn check_code(&mut self, target: Option<(Id, WeakEntity<Code>)>, code: String, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() || self.private.waiting() { return }
        if self.private.open.is_some() {
            self.relock(cx);
            return;
        }
        let generation = privacy::private_generation();
        let epoch = self.private.epoch;
        self.private.busy = true;
        self.private.checking_search = target.is_none();
        let id = target.as_ref().map(|(id, _)| id.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { unlock(id, code, generation) }).await;
            let accepted = this.update_in(cx, |this, window, cx| {
                this.private.busy = false;
                this.private.checking_search = false;
                let current = match &target {
                    None => this.field.focus_handle(cx).is_focused(window),
                    Some(_) => this.private.form.as_ref().and_then(|it| it.upgrade())
                        .is_some_and(|it| !it.read(cx).closing && this.popups.last() == Some(&it)),
                };
                if !current || !window.is_window_active() || epoch != this.private.epoch || generation != privacy::private_generation() {
                    this.seal(cx);
                    return;
                }
                match result {
                    Ok(Some(mut open)) => {
                        open.capture = Capture::protect(&open.policy);
                        let id = open.id.clone();
                        this.close_popup(window, cx);
                        this.end_search(window, cx);
                        this.leave(cx);
                        this.list.deselect();
                        this.private.open = Some(open);
                        let mut rows = this.list.chats.clone();
                        this.private.include_hidden(&mut rows);
                        this.list.set(rows, "", false);
                        this.select(id, window, cx);
                        if this.chat.is_none() { this.relock(cx) }
                        this.write(window, cx);
                    },
                    Ok(None) if target.is_none() => this.first_result(window, cx),
                    other => {
                        let text = other.err().unwrap_or_else(|| "Incorrect code. Try again.".into());
                        if let Some((_, view)) = &target {
                            view.update(cx, |view, cx| view.fail(text, cx)).ok();
                        } else {
                            this.failed(text, window, cx);
                        }
                        this.seal(cx);
                    },
                }
            });
            if accepted.is_err() {
                cx.background_spawn(async { privacy::lock_private_conversations() }).await;
            }
        }).detach();
    }
}
