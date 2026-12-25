//! The page for someone without an account: their name, which the code's blocks spell.

use gpui::KeyDownEvent;

use super::*;

#[cfg(target_os = "macos")]
const LINK: &str = "Link this Mac";
#[cfg(not(target_os = "macos"))]
const LINK: &str = "Link this computer";
#[cfg(target_os = "macos")]
pub const LINE: &str = "It lives on this Mac. No phone number needed.";
#[cfg(not(target_os = "macos"))]
pub const LINE: &str = "It lives on this computer. No phone number needed.";
#[cfg(target_os = "macos")]
const SAVE: &str = "Save your recovery phrase now. It's the only way back in if you lose this Mac.";
#[cfg(not(target_os = "macos"))]
const SAVE: &str = "Save your recovery phrase now. It's the only way back in if you lose this computer.";

/// The page's own state.
pub struct Create {
    pub name:    Entity<TextField>,
    /// The way here, the button, and the way back.
    pub focus:   [FocusHandle; 3],
    /// 0 is the code's page, 1 this one.
    pub shown:   Motion,
    /// Said when the button is pressed without a name.
    pub empty:   bool,
    /// Initials, in blocks.
    pub sign:    Option<Vec<bool>>,
    initials:    Option<String>,
    drawing:     Task<()>,
}

impl Create {
    pub fn new(window: &mut Window, cx: &mut Context<LinkScreen>) -> Self {
        let name = cx.new(|cx| TextField::new("Your name", NAME_CHARS, window, cx));
        cx.observe(&name, |this, _, cx| this.spell(cx)).detach();
        cx.subscribe_in(&name, window, |this, name, event, window, cx| match event {
            FieldEvent::Submit if name.focus_handle(cx).is_focused(window) => this.create(window, cx),
            FieldEvent::Cancel => this.back_to_code(window, cx),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        Self {
            name,
            focus: [0; 3].map(|_| cx.focus_handle().tab_stop(true)),
            shown: Motion::new(0., 220., 27.),
            empty: false,
            sign: None,
            initials: None,
            drawing: Task::ready(()),
        }
    }
}

impl LinkScreen {
    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.linking.read(cx).stage, Stage::GettingCode | Stage::Offline | Stage::Code(_)) {
            return;
        }
        self.finish_editing(false, window, cx);
        self.linking.update(cx, Linking::start_new);
        self.create.name.focus_handle(cx).focus(window, cx);
        self.spell(cx);
    }

    fn back_to_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.read(cx).stage != Stage::Naming {
            return;
        }
        self.linking.update(cx, Linking::back_to_code);
        self.create.focus[0].focus(window, cx);
        self.create.empty = false;
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.read(cx).stage != Stage::Naming {
            return;
        }
        let name = self.create.name.read(cx).text().trim().to_string();
        self.create.empty = name.is_empty();
        if name.is_empty() {
            self.create.name.focus_handle(cx).focus(window, cx);
            return cx.notify();
        }
        // What is typed from here on wouldn't count.
        window.blur(cx);
        self.linking.update(cx, |linking, cx| linking.create(name, cx));
    }

    /// Draws the initials when they changed.
    fn spell(&mut self, cx: &mut Context<Self>) {
        let initials = initials(self.create.name.read(cx).text());
        if self.create.initials.as_ref() == Some(&initials) {
            return;
        }
        self.create.empty &= initials.is_empty();
        self.create.initials = Some(initials.clone());
        let svg = cx.svg_renderer();
        let sign = cx.background_spawn(async move { sign(&initials, &svg) });
        self.create.drawing = cx.spawn(async move |this, cx| {
            // Some characters have no picture. The last one stays then.
            if let Some(sign) = sign.await {
                this.update(cx, |this, cx| {
                    this.create.sign = Some(sign);
                    cx.notify();
                })
                .ok();
            }
        });
    }

    pub(crate) fn way_here(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let link = text_button("Create an account", &self.create.focus[0], theme);
        beside("New to Promtuz?", theme).child(link.on_click(cx.listener(|this, _, window, cx| this.start_new(window, cx))))
    }

    fn form(&self, page: Leaving, centred: bool, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        let field = self.create.name.clone();
        let focus = field.focus_handle(cx);
        let hint = field.read(cx).text().is_empty().then(|| div().absolute().left(px(15.)).text_color(theme.muted).child("Your name"));
        let name = div()
            .id("your-name")
            .relative()
            .h(px(44.))
            .px(px(15.))
            .flex()
            .items_center()
            .child(surface(16., move |_, window| {
                let edge = if focus.is_focused(window) { theme.accent } else { theme.divider };
                (theme.card, edge)
            }))
            .children(hint)
            .child(div().relative().flex_1().min_w_0().child(field.clone()))
            .on_click(move |_, window, cx| field.focus_handle(cx).focus(window, cx));
        let create = button("Create account", true, &self.create.focus[1], theme);
        let create = create.on_click(cx.listener(|this, _, window, cx| this.create(window, cx)));
        let back = text_button(LINK, &self.create.focus[2], theme);
        let back = back.on_click(cx.listener(|this, _, window, cx| this.back_to_code(window, cx)));
        div()
            .w(px(COLUMN))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.back_to_code(window, cx);
                }
            }))
            .child(page.part(2, div().child(name)))
            .child(page.part(3, div().mt(px(12.)).child(create)))
            .child(page.part(4, div().mt(px(24.)).flex().when(centred, |line| line.justify_center()).child(beside("Already on your phone?", theme).child(back))))
    }

    pub(crate) fn form_beside(&self, left: f32, page: Leaving, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .left(px(left))
            .top_0()
            .bottom(px(20.))
            .flex()
            .flex_col()
            .justify_center()
            .child(page.part(0, div().child(title("Create your account", 28.))))
            .child(page.part(1, div().mt(px(6.)).child(self.line(theme, None))))
            .child(div().mt(px(22.)).child(self.form(page, false, theme, cx)))
    }

    pub(crate) fn form_below(&self, top: f32, page: Leaving, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        div().absolute().left_0().right_0().top(px(top + 16.)).flex().justify_center().child(self.form(page, true, theme, cx))
    }
}

impl LinkScreen {
    /// What a new account's owner should do first.
    pub(crate) fn welcome(&self, theme: &'static Theme, cx: &mut Context<Self>) -> [Div; 2] {
        let go = |phrase: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.linking.update(cx, |linking, cx| linking.go_on(phrase, cx)))
        };
        let later = button("Later", false, &self.create.focus[2], theme).on_click(go(false));
        let show = button("Show the phrase", true, &self.create.focus[1], theme).on_click(go(true));
        [
            div().w(px(COLUMN)).text_center().text_color(theme.muted).child(SAVE),
            div().w(px(COLUMN)).flex().gap(px(8.)).child(later.flex_1()).child(show.flex_1()),
        ]
    }
}

/// Where the blocks are and how big, when nothing fits beside them.
pub fn place(window: Size<Pixels>) -> (Point<f32>, f32) {
    let (w, h) = (f32::from(window.width), f32::from(window.height));
    let side = (h - 310.).clamp(96., 200.);
    // The heading above takes 96, the form below 160.
    (point(w / 2., h / 2. - 32.), side)
}

fn beside(words: &'static str, theme: &Theme) -> Div {
    div().flex().gap(px(5.)).text_size(px(14.)).line_height(px(20.)).text_color(theme.muted).child(words)
}

fn text_button(words: &'static str, focus: &FocusHandle, theme: &Theme) -> Stateful<Div> {
    let (ring, accent) = (focus.clone(), theme.accent);
    div()
        .id(words)
        .role(Role::Button)
        .aria_label(words)
        .track_focus(focus)
        .relative()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(accent)
        .hover(|style| style.opacity(0.75))
        .child(words)
        .child(
            canvas(|_, _, _| (), move |bounds, _, window, _| {
                let shape = Squircle::new(bounds.extend(gpui::Edges::all(px(4.))), px(8.));
                shape.stroke(px(2.), mix(clear(accent), accent, focused(&ring, window)), window);
            })
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}
