//! Where messages are written, and the button that goes to the newest one.

use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::Div;
use gpui::MouseButton;
use gpui::canvas;
use gpui::size;
use gpui::svg;
use ui::clear;
use ui::icon;
use ui::mix;

use super::*;
use crate::bubble::LINE;
use crate::bubble::PAD;
use crate::bubble::TEXT;
use crate::bubble::line;

/// Around the text, and below the box.
const INSET: (f32, f32) = (14., 10.);
const BELOW: f32 = 12.;
pub const ABOVE: f32 = 8.;
const ROWS: usize = 9;
const BUTTON: f32 = 32.;
/// Everything the text field may hold.
const MOST: usize = 16_000;
/// Core forgets that we type unless it is told again.
const REMIND: Duration = Duration::from_secs(4);

pub struct Composer {
    pub field:  Entity<TextField>,
    text:       SharedString,
    /// The last one didn't go out.
    failed:     bool,
    /// What says so, coming and going.
    why:        Motion,
    /// Whether the window is the one in use.
    pub active: bool,
    tall:       Option<Motion>,
    /// 1 when there is something to send.
    full:       Motion,
    /// Swings to 0 after something failed.
    shake:      Motion,
    /// When the others were last told that we type.
    told:       Option<Instant>,
    idle:       Option<Task<()>>,
}

impl Composer {
    pub fn new(draft: SharedString, window: &mut Frame, cx: &mut Context<Conversation>) -> Self {
        let field = cx.new(|cx| {
            let mut field = TextField::new("Message", MOST, window, cx).rows(ROWS);
            field.set_text(draft.clone(), cx);
            field.deselect(cx);
            field
        });
        cx.observe_in(&field, window, |this, field, window, cx| {
            if field.read(cx).has_selection() {
                this.selected = None;
            }
            let text = field.read(cx).text().clone();
            if this.composer.text != text {
                this.composer.text = text;
                this.composer.failed = false;
                this.typed(cx);
                // It may have been typed over the list of chats.
                this.focus(window, cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&field, |this, _, event, cx| match event {
            FieldEvent::Submit => this.send(cx),
            FieldEvent::Cancel => cx.emit(Leave),
        })
        .detach();
        Self {
            field,
            text: draft,
            failed: false,
            why: Motion::new(0., 420., 34.),
            active: true,
            tall: None,
            full: Motion::new(0., 520., 34.),
            shake: Motion::new(0., 900., 14.),
            told: None,
            idle: None,
        }
    }

    /// The box's height with what is below it.
    pub fn space(&self) -> f32 {
        self.tall.as_ref().map_or(LINE + 2. * INSET.1, Motion::get) + BELOW + ABOVE
    }

    pub fn step(&mut self, column: f32, closed: bool, dt: f32, window: &Frame, cx: &Context<Conversation>) -> bool {
        let width = px(column - 2. * INSET.0 - BUTTON);
        let rows = if closed { 1 } else { self.field.read(cx).rows_in(width, px(TEXT), window) };
        let needs = rows as f32 * LINE + 2. * INSET.1;
        let mut moving = self.tall.get_or_insert_with(|| Motion::new(needs, 420., 38.)).step(needs, dt);
        moving |= self.full.step(!self.text.trim().is_empty() as u8 as f32, dt);
        moving |= self.why.step(self.failed as u8 as f32, dt);
        moving | self.shake.step(0., dt)
    }
}

impl Conversation {
    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.text.clone();
        if text.trim().is_empty() {
            return;
        }
        // Where the message starts its flight.
        let space = self.composer.space();
        let top = self.size.1 - space + ABOVE;
        let corner = point(px(INSET.0 - PAD.0), px(top + INSET.1 - PAD.1));
        let wide = size(px(self.column - BUTTON), px(space - ABOVE - BELOW - 2. * (INSET.1 - PAD.1)));
        self.jobs.try_send(Job::Send(text, From { bounds: Bounds::new(corner, wide), field: true })).ok();
        self.stop_typing(cx);
        self.put(SharedString::default(), cx);
    }

    /// Changes what is written, which isn't typing.
    fn put(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.composer.text = text.clone();
        self.composer.failed = false;
        self.composer.field.update(cx, |field, cx| {
            field.set_text(text, cx);
            field.deselect(cx);
        });
    }

    /// Gives back what couldn't be sent, above what was written since.
    pub(crate) fn give_back(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = [text, &self.composer.text].join("\n").trim_end().to_string();
        self.put(text.into(), cx);
        self.composer.failed = true;
        self.composer.shake.jump(9.);
    }

    /// Tells the others, and again while it goes on.
    fn typed(&mut self, cx: &mut Context<Self>) {
        if self.composer.text.trim().is_empty() {
            return self.stop_typing(cx);
        }
        let now = cx.background_executor().now();
        if self.composer.told.is_none_or(|told| now - told > REMIND) {
            self.composer.told = Some(now);
            self.tell(ACTIVITY_TYPING, cx);
        }
        self.composer.idle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING).await;
            this.update(cx, |this, cx| this.stop_typing(cx)).ok();
        }));
    }

    pub(crate) fn stop_typing(&mut self, cx: &mut Context<Self>) {
        self.composer.idle = None;
        if self.composer.told.take().is_some() {
            self.tell(0, cx);
        }
    }

    fn tell(&self, bits: u16, cx: &mut Context<Self>) {
        let chat = self.chat.clone();
        cx.background_spawn(async move { messaging::set_activity(chat, bits) }).detach();
    }

    pub(crate) fn write_bar(&self, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        let composer = &self.composer;
        let space = composer.space();
        let (card, edge, why) = (theme.card, theme.divider, composer.why.get().clamp(0., 1.));
        let tall = space - ABOVE - BELOW;
        let back = surface(tall.min(40.) / 2.4, move |_, _| (card, mix(edge, theme.danger, why)));
        let bar = div().absolute().left_0().bottom(px(BELOW)).w_full().h(px(tall)).child(back);
        let bar = match self.closed {
            Some(why) => bar.child(div().relative().size_full().flex().items_center().justify_center().text_color(theme.muted).child(why)),
            None => {
                // It waits until what was written has left.
                let hint = 1. - composer.full.get().clamp(0., 1.);
                let hint = div().absolute().text_color(theme.muted).opacity(hint).child("Message");
                let field = div()
                    .absolute()
                    .left(px(INSET.0))
                    .right(px(INSET.0 + BUTTON))
                    .top(px(INSET.1))
                    .bottom(px(INSET.1))
                    .overflow_hidden()
                    .when(composer.text.is_empty(), |field| field.child(hint))
                    .child(composer.field.clone());
                bar.cursor_text()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                        this.selected = None;
                        this.focus(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }))
                    .child(field)
                    .child(self.send_button(theme, cx))
            },
        };
        let shake = composer.shake.get();
        // Nothing shows through below the box.
        let floor = div().absolute().left(px(-self.left() - shake)).w(px(self.size.0)).bottom_0().h(px(BELOW + tall / 2.));
        let why = (why > 0.).then(|| {
            let text = div().relative().text_size(px(12.)).line_height(px(16.)).text_color(theme.danger);
            let pill = div().relative().px(px(11.)).py(px(4.)).child(surface(12., move |_, _| (card, edge)));
            let pill = pill.child(text.child("Couldn't send. Try again."));
            div().absolute().left_0().right_0().bottom(px(space + 2. - (1. - why) * 10.)).flex().justify_center().opacity(why).child(pill)
        });
        div()
            .absolute()
            .left(px(self.left() + shake))
            .bottom_0()
            .w(px(self.column))
            .h(px(space + 60.))
            .child(floor.bg(theme.wallpaper))
            .child(bar)
            .children(why)
            .children((self.down.get() > 0.01).then(|| self.down_button(theme, cx)))
    }

    /// Grows out of the corner once there is something to send.
    fn send_button(&self, theme: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let full = self.composer.full.get().max(0.);
        let side = BUTTON * (0.4 + 0.6 * full);
        let place = 4. + (BUTTON - side) / 2.;
        let blue = theme.accent_fill;
        div()
            .id("send")
            .role(Role::Button)
            .aria_label("Send")
            .absolute()
            .right(px(place))
            .bottom(px(place))
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .opacity(full.min(1.))
            .child(surface(side / 2.6, move |over, _| {
                let fill = if over { mix(blue, gpui::rgb(0xFFFFFF), 0.12) } else { blue };
                (fill, clear(blue))
            }))
            .child(svg().relative().path(icon::SEND).size(px(side * 0.5)).text_color(gpui::rgb(0xFFFFFF)))
            .when(full > 0.5, |button| {
                button.cursor_pointer().hover(|style| style).on_mouse_down(MouseButton::Left, stay).on_click(cx.listener(|this, _, _, cx| this.send(cx)))
            })
    }

    fn down_button(&self, theme: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.down.get();
        let (card, high, edge) = (theme.card, theme.card_high, theme.divider);
        let arrow = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let at = bounds.center() - point(px(8.), px(8.));
            line(&[(8., 2.5), (8., 13.5)], 1., at, theme.text, window);
            line(&[(3., 8.8), (8., 13.5), (13., 8.8)], 1., at, theme.text, window);
        });
        let count = (self.unread > 0).then(|| {
            let fill = theme.accent_fill;
            div()
                .absolute()
                .top(px(-7.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px(px(5.))
                        .text_size(px(11.))
                        .line_height(px(18.))
                        .text_center()
                        .text_color(gpui::rgb(0xFFFFFF))
                        .child(surface(8., move |_, _| (fill, clear(fill))))
                        .child(div().relative().child(self.unread.to_string())),
                )
        });
        div()
            .id("down")
            .role(Role::Button)
            .aria_label("Newest messages")
            .absolute()
            .right_0()
            .bottom(px(self.composer.space() + 6. - (1. - t) * 24.))
            .size(px(40.))
            .opacity(t.clamp(0., 1.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(14., move |over, _| (if over { high } else { card }, edge)))
            .child(arrow.absolute().size_full())
            .children(count)
            .on_mouse_down(MouseButton::Left, stay)
            .on_click(cx.listener(|this, _, _, cx| this.go_down(cx)))
    }
}

/// Pressing a button leaves the keyboard where it is.
fn stay(_: &MouseDownEvent, window: &mut Frame, cx: &mut App) {
    window.prevent_default();
    cx.stop_propagation();
}
