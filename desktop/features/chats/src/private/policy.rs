use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::Focusable;
use ui::FocusNext;
use ui::FocusPrevious;

use super::*;

pub(super) enum Value {
    Text(String),
    On(bool),
}

pub(super) struct Row {
    pub label:  String,
    pub value:  Value,
    pub danger: bool,
    /// A line above it.
    pub apart:  bool,
}

impl Row {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { label: label.into(), value: Value::Text(value.into()), danger: false, apart: false }
    }
}

pub(super) struct Panel {
    title: &'static str,
    note:  String,
    rows:  Vec<Row>,
    /// The last is Done's, and an open panel can gain a row.
    focus: Vec<FocusHandle>,
}

impl EventEmitter<DismissEvent> for Panel {}
impl EventEmitter<usize> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[0].clone()
    }
}

impl Panel {
    fn turn(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order: Vec<_> = self.focus[..self.rows.len()].iter().chain(self.focus.last()).collect();
        let at = order.iter().position(|it| it.is_focused(window)).unwrap_or(0);
        let by = if back { order.len() - 1 } else { 1 };
        order[(at + by) % order.len()].focus(window, cx);
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let height = (f32::from(window.viewport_size().height) - 210.).max(96.);
        let rows = self.rows.iter().enumerate().map(|(i, row)| {
            let (ring, over, label) = (self.focus[i].clone(), theme.card_high, row.label.clone());
            let line = div().id(("rule", i)).track_focus(&ring).relative().h(px(40.)).px(px(10.)).cursor_pointer()
                .flex().items_center().gap(px(8.)).hover(|style| style)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(i)));
            let line = match &row.value {
                Value::Text(value) => line.role(Role::Button).aria_label(format!("{label} {value}")),
                Value::On(on) => line.role(Role::Switch).aria_label(label.clone()).aria_toggled((*on).into()),
            };
            let end = match &row.value {
                Value::Text(value) => div().relative().text_color(theme.muted).child(value.clone()),
                Value::On(on) => ui::toggle(&label, *on, None, theme, window, cx),
            };
            let line = line
                .child(surface(12., move |hovered, window| (
                    if hovered { over } else { clear(over) }, mix(clear(over), theme.accent, ui::focused(&ring, window))
                )))
                .child(div().relative().flex_1().min_w_0().truncate()
                    .text_color(if row.danger { theme.danger } else { theme.text }).child(label))
                .child(end);
            div().when(row.apart, |it| it.mt(px(5.)).pt(px(5.)).border_t_1().border_color(theme.divider)).child(line)
        }).collect::<Vec<_>>();
        div().id("lock panel").role(Role::Dialog).aria_label(self.title).w(px(338.)).p(px(10.))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .child(div().px(px(10.)).font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child(self.title))
            .child(div().px(px(10.)).mt(px(4.)).mb(px(10.)).text_color(theme.muted).child(self.note.clone()))
            .child(div().id("lock options").max_h(px(height)).overflow_y_scroll().children(rows))
            .child(button("Done", false, self.focus.last().unwrap(), theme).mt(px(12.))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    Now,
    Change,
    Delay,
    Notify,
    Screenshots,
    Reset,
    Verify,
    Hide,
    Unhide,
    Remove,
}

use Rule::*;

const DELAYS: [(u32, &str); 4] = [(0, "Immediately"), (60, "1 minute"), (300, "5 minutes"), (3600, "1 hour")];

impl ChatsScreen {
    pub(super) fn panel(
        &mut self, title: &'static str, note: String, rows: Vec<Row>, window: &mut Window, cx: &mut Context<Self>,
        choose: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) -> Entity<Panel> {
        self.close_popup(window, cx);
        let panel = cx.new(|cx| {
            let focus = (0..rows.len() + 2).map(|_| cx.focus_handle().tab_stop(true)).collect();
            Panel { title, note, rows, focus }
        });
        let popup = cx.new(|cx| Popup::view(None, panel.clone(), window, cx));
        cx.subscribe_in(&panel, window, move |this, _, i: &usize, window, cx| choose(this, *i, window, cx)).detach();
        self.open(popup, cx);
        panel
    }

    fn rules(&self) -> Vec<(Rule, Row)> {
        let Some(open) = &self.private.open else { return vec![] };
        let policy = &open.policy;
        let delay = DELAYS.iter().find(|(secs, _)| *secs == policy.auto_lock_secs).map_or("Custom", |(_, label)| *label);
        let on = |label: &str, on| Row { value: Value::On(on), ..Row::new(label, "") };
        let mut rules = vec![(Now, Row::new("Lock now", "")), (Change, Row::new("Change code", ""))];
        rules.push((Delay, Row { apart: true, ..Row::new("Lock when away", delay) }));
        rules.push((Notify, on("Notifications", policy.notify)));
        #[cfg(not(target_os = "linux"))]
        rules.push((Screenshots, on("Limit screen capture", !policy.screenshots)));
        rules.push((Reset, on("Allow reset", policy.reset_allowed)));
        if policy.reset_allowed {
            rules.push((Verify, on("Verify before reset", policy.reset_auth)));
        }
        let hide = match &open.hidden {
            Some(_) => Some((Unhide, "Unhide chat")),
            None => self.list.current().is_some_and(|it| !it.is_group()).then_some((Hide, "Hide chat")),
        };
        let apart = hide.is_none();
        rules.extend(hide.map(|(rule, label)| (rule, Row { apart: true, ..Row::new(label, "") })));
        rules.push((Remove, Row { danger: true, apart, ..Row::new("Remove lock", "") }));
        rules
    }

    pub(crate) fn lock_settings(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if !self.private.allows(&id) { return }
        let rows = self.rules().into_iter().map(|(_, row)| row).collect();
        let note = if cfg!(target_os = "linux") {
            "Leaving the chat always locks it. Linux can’t block screen capture."
        } else {
            "Leaving this chat always locks it. Notifications never show names or messages."
        };
        let panel = self.panel("Lock settings", note.into(), rows, window, cx, move |this, at, window, cx| {
            if !this.private.allows(&id) || this.private.waiting() { return }
            let Some((rule, _)) = this.rules().into_iter().nth(at) else { return };
            let id = id.clone();
            match rule {
                Now => this.relock(cx),
                Change => this.code(id, Mode::Change, window, cx),
                Delay => {
                    let now = this.private.open.as_ref().map(|it| it.policy.auto_lock_secs);
                    let rows = DELAYS.iter().map(|(secs, label)| Row::new(*label, if now == Some(*secs) { "Selected" } else { "" })).collect();
                    this.panel("Lock when away", "After switching to another app".into(), rows, window, cx, move |this, i, window, cx| {
                        this.policy(id.clone(), Delay, DELAYS[i].0, window, cx);
                    });
                },
                Remove | Hide | Unhide => this.confirm_lock_change(id, rule, window, cx),
                _ => this.policy(id, rule, 0, window, cx),
            }
        });
        self.private.panel = Some(panel.downgrade());
    }

    fn policy(&mut self, id: Id, rule: Rule, delay: u32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.private.allows(&id) || self.private.waiting() { return }
        self.private.busy = true;
        let epoch = self.private.epoch;
        cx.spawn_in(window, async move |this, cx| {
            let chat = id.clone();
            let saved = cx.background_spawn(async move {
                let mut p = privacy::lock_settings(chat.clone()).ok_or("This chat is locked.")?.policy;
                match rule {
                    Delay => p.auto_lock_secs = delay,
                    Notify => p.notify = !p.notify,
                    Screenshots => p.screenshots = !p.screenshots,
                    Reset => p.reset_allowed = !p.reset_allowed,
                    Verify => p.reset_auth = !p.reset_auth,
                    _ => unreachable!(),
                }
                privacy::set_lock_policy(chat.clone(), p).map_err(error)?;
                privacy::lock_settings(chat).map(|it| it.policy).ok_or_else(|| "This chat is locked.".to_string())
            }).await;
            this.update_in(cx, |this, window, cx| {
                this.private.busy = false;
                if epoch != this.private.epoch || !this.private.allows(&id) { return }
                match saved {
                    Ok(policy) => {
                        if let Some(open) = &mut this.private.open {
                            open.capture = Capture::protect(&policy);
                            open.policy = policy;
                        }
                        if this.popups.last().is_none_or(|it| it.read(cx).closing) { return }
                        let rows = this.rules().into_iter().map(|(_, row)| row).collect();
                        let shown = rule != Delay && this.private.panel.as_ref().is_some_and(|panel| panel.update(cx, |panel, cx| {
                            panel.rows = rows;
                            cx.notify();
                        }).is_ok());
                        if !shown {
                            this.lock_settings(id, window, cx);
                        }
                    },
                    Err(text) => this.failed(text, window, cx),
                }
            }).ok();
        }).detach();
    }

    fn confirm_lock_change(&mut self, id: Id, rule: Rule, window: &mut Window, cx: &mut Context<Self>) {
        let (title, text, action) = match rule {
            Hide => ("Hide chat?", "The chat and contact disappear when locked. Enter the code in Search to open it.", "Hide"),
            Unhide => ("Unhide chat?", "The chat will appear in your list again. The code stays on.", "Unhide"),
            _ => ("Remove lock?", "The chat, contact and message previews will be visible without a code on your linked devices too.", "Remove"),
        };
        let screen = cx.weak_entity();
        let apply = Choice::new(action, move |window, cx| {
            screen.update(cx, |this, cx| {
                if !this.private.allows(&id) || this.private.waiting() { return }
                this.private.busy = true;
                cx.spawn_in(window, async move |this, cx| {
                    let result = cx.background_spawn(async move {
                        match rule {
                            Hide => privacy::hide_conversation(id, None).map(Some),
                            Unhide => privacy::unhide_conversation(id).map(|_| None),
                            _ => privacy::remove_conversation_lock(id).map(|_| None),
                        }
                    }).await;
                    this.update_in(cx, |this, window, cx| {
                        this.private.busy = false;
                        this.relock(cx);
                        match result {
                            Ok(Some(tag)) if window.is_window_active() => this.hidden_notice(tag, window, cx),
                            Err(err) => this.failed(error(err), window, cx),
                            _ => {},
                        }
                    }).ok();
                }).detach();
            }).ok();
        });
        self.dialog(title, text.into(), vec![Choice::new("Cancel", |_, _| {}), apply], window, cx);
    }
}
