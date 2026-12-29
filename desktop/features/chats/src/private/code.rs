use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::Focusable;
use ui::FocusNext;
use ui::FocusPrevious;

use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Unlock,
    Lock,
    Hide,
    Change,
}

impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::Unlock => "Unlock chat",
            Self::Lock => "Lock chat",
            Self::Hide => "Hide chat",
            Self::Change => "Change code",
        }
    }
}

pub(super) struct Code {
    mode: Mode,
    fields: Vec<Entity<TextField>>,
    buttons: [FocusHandle; 3],
    pub busy: bool,
    pub error: Option<String>,
}

pub(super) enum Action {
    Submit,
    Forgot,
}

impl EventEmitter<Action> for Code {}
impl EventEmitter<DismissEvent> for Code {}

impl Focusable for Code {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.fields[0].focus_handle(cx)
    }
}

impl Code {
    pub fn new(mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        platform::hide_from_capture(true);
        cx.on_release(|_, _| platform::hide_from_capture(false)).detach();
        let mut fields = vec![];
        for label in ["PIN or password", "Confirm code"] {
            let field = cx.new(|cx| TextField::new(label, 256, window, cx).password());
            cx.subscribe_in(&field, window, |this: &mut Self, field, event, window, cx| match event {
                FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => {
                    if this.fields[0] == *field && this.fields.len() > 1 {
                        this.fields[1].focus_handle(cx).focus(window, cx);
                    } else {
                        cx.emit(Action::Submit);
                    }
                },
                FieldEvent::Cancel => cx.emit(DismissEvent),
                _ => {},
            }).detach();
            cx.subscribe(&field, |this, _, _: &ui::Overflow, cx| this.fail("That code is too long.".into(), cx)).detach();
            fields.push(field);
            if mode == Mode::Unlock { break }
        }
        Self { mode, fields, busy: false, error: None, buttons: [0; 3].map(|_| cx.focus_handle().tab_stop(true)) }
    }

    pub fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(message);
        cx.notify();
    }

    pub fn take(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if self.busy { return None }
        let code = self.fields[0].read(cx).text().clone();
        if code.chars().count() < 6 || code.len() > 256 {
            self.fail("Use at least 6 characters and at most 256 bytes.".into(), cx);
            return None;
        }
        if self.fields.get(1).is_some_and(|field| field.read(cx).text() != &code) {
            self.fail("The codes don’t match.".into(), cx);
            return None;
        }
        for field in &self.fields {
            field.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        Some(code.to_string())
    }

    fn turn(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.fields.iter().map(|field| field.focus_handle(cx));
        let controls = fields.chain(self.buttons.iter().skip((self.mode != Mode::Unlock) as usize).cloned()).collect::<Vec<_>>();
        let at = controls.iter().position(|it| it.is_focused(window)).unwrap_or(0);
        let by = if back { controls.len() - 1 } else { 1 };
        controls[(at + by) % controls.len()].focus(window, cx);
    }
}

impl Render for Code {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let note = match self.mode {
            Mode::Unlock => "Enter the code for this chat.",
            Mode::Hide => "Choose a unique code of at least 6 characters. Type it in Search and press Enter to open this chat.",
            Mode::Lock => "Choose a 6-digit PIN or a password of at least 6 characters. You’ll need it on your linked devices too.",
            Mode::Change => "Choose a new PIN or password of at least 6 characters for all your devices.",
        };
        let fields = self.fields.iter().map(|field| {
            let (back, edge, ring) = (theme.grouped_page, theme.divider, field.focus_handle(cx));
            div().relative().mt(px(10.)).h(px(40.)).px(px(12.)).flex().items_center()
                .child(surface(14., move |_, window| (back, mix(edge, theme.accent, ui::focused(&ring, window)))))
                .child(div().relative().flex_1().min_w_0().child(field.clone()))
        });
        let [forgot, cancel, submit] = &self.buttons;
        let title = self.mode.title();
        let action = if self.busy { "Please wait…" } else { title };
        div().id("chat code").role(Role::Dialog).aria_label(title).w(px(318.)).p(px(12.))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child(title))
            .child(div().mt(px(5.)).text_color(theme.muted).child(note))
            .children(fields)
            .children(self.error.clone().map(|error| div().mt(px(6.)).text_color(theme.danger).child(error)))
            .when(self.mode == Mode::Unlock, |form| form.child(
                button("Forgot code?", false, forgot, theme).mt(px(10.)).h(px(34.))
                    .on_click(cx.listener(|this, _, _, cx| if !this.busy { cx.emit(Action::Forgot) }))
            ))
            .child(div().mt(px(14.)).flex().gap(px(8.))
                .child(button("Cancel", false, cancel, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
                .child(button(action, true, submit, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Submit)))))
    }
}
