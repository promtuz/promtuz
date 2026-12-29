//! Picks the part of a photo that becomes someone's picture.

use std::sync::Arc;
use std::time::Instant;

use conversation::stay;
use gpui::Bounds;
use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::Focusable;
use gpui::KeyDownEvent;
use gpui::MouseMoveEvent;
use gpui::PathPromptOptions;
use gpui::PinchEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::RenderImage;
use gpui::Rgba;
use gpui::ScrollDelta;
use gpui::ScrollEvent;
use gpui::point;
use gpui::rgb;
use gpui::size;
use session::outbox;
use session::outbox::RgbaImage;
use settings::kit;
use ui::Choice;
use ui::Squircle;
use ui::avatar_radius;

use super::*;
use crate::people::next_within;

const WIDE: f32 = 360.;
/// Between the picture and the edge of the stage.
const AROUND: f32 = 28.;
/// Of the photo, the fewest pixels a picture is made of, and the most it is made larger.
const LEAST: f32 = 128.;
const MOST: f32 = 5.;

struct Cropped(Vec<u8>);

struct Crop {
    photo:   Arc<RgbaImage>,
    drawn:   Arc<RenderImage>,
    /// Its middle, as parts of the photo.
    at:      [Motion; 2],
    zoom:    Motion,
    /// What it glides to.
    to:      ([f32; 2], f32),
    most:    f32,
    held:    Option<Point<Pixels>>,
    side:    f32,
    busy:    bool,
    error:   bool,
    focus:   FocusHandle,
    /// All of it.
    around:  FocusHandle,
    buttons: [FocusHandle; 2],
    before:  Option<Instant>,
}

impl EventEmitter<Cropped> for Crop {}
impl EventEmitter<DismissEvent> for Crop {}

impl Focusable for Crop {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChatsScreen {
    /// `done` gets it as core takes it. What is open stays below.
    pub(crate) fn choose_photo(
        &mut self, window: &mut Window, cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Vec<u8>, &mut Window, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) };
        let chosen = conversation::choosing(cx.prompt_for_paths(options), cx);
        let within = self.settings.is_some();
        let below = self.popups.iter().filter(|it| !it.read(cx).closing).count();
        cx.spawn_in(window, async move |this, cx| {
            let photo = match chosen.await {
                Ok(Ok(paths)) => {
                    let Some(path) = paths.and_then(|paths| paths.into_iter().next()) else { return };
                    let photo = cx.background_spawn(async move {
                        let photo = outbox::open_photo(path).inspect_err(|error| eprintln!("no picture from a file: {error:#}")).ok()?;
                        let drawn = ui::cut(photo.clone(), photo.dimensions(), [0.; 4])?;
                        Some((photo, drawn))
                    });
                    photo.await.ok_or("This photo can't be used. Try another one.")
                },
                Ok(Err(_)) => Err("Your files couldn't be opened."),
                Err(_) => return,
            };
            this.update_in(cx, |this, window, cx| {
                // What it was for may be gone by now.
                if this.settings.is_some() != within || this.popups.iter().filter(|it| !it.read(cx).closing).count() != below {
                    return;
                }
                let popup = match photo {
                    Ok((photo, drawn)) => {
                        let crop = cx.new(|cx| Crop::new(photo, drawn, cx));
                        let popup = cx.new(|cx| Popup::view(None, crop.clone(), window, cx));
                        let (mut done, shown) = (Some(done), popup.downgrade());
                        cx.subscribe_in(&crop, window, move |this, _, Cropped(photo), window, cx| {
                            // Not once it was cancelled.
                            if shown.upgrade().is_some_and(|it| !it.read(cx).closing) && let Some(done) = done.take() {
                                done(this, photo.clone(), window, cx);
                            }
                        })
                        .detach();
                        popup
                    },
                    Err(text) => cx.new(|cx| Popup::dialog("That didn't work", text, vec![Choice::new("OK", |_, _| ())], window, cx)),
                };
                this.open(popup, cx);
            })
            .ok();
        })
    }
}

impl Crop {
    fn new(photo: RgbaImage, drawn: RenderImage, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| cx.drop_image(this.drawn.clone(), None)).detach();
        let most = (photo.width().min(photo.height()) as f32 / LEAST).clamp(1., MOST);
        Self {
            photo: Arc::new(photo),
            drawn: Arc::new(drawn),
            at: [0.5; 2].map(|at| Motion::smooth(at, 0.25)),
            zoom: Motion::smooth(1., 0.25),
            to: ([0.5; 2], 1.),
            most,
            held: None,
            side: 1.,
            busy: false,
            error: false,
            focus: cx.focus_handle().tab_stop(true),
            around: cx.focus_handle(),
            buttons: [0; 2].map(|_| cx.focus_handle().tab_stop(true)),
            before: None,
        }
    }

    /// The photo's size, where the smaller side is 1.
    fn shape(&self) -> [f32; 2] {
        let (wide, tall) = (self.photo.width() as f32, self.photo.height() as f32);
        [wide, tall].map(|side| side / wide.min(tall))
    }

    /// Keeps the picture full. `now` skips the gliding, as when it follows a finger.
    fn aim(&mut self, at: [f32; 2], zoom: f32, now: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let zoom = zoom.clamp(1., self.most);
        let shape = self.shape();
        let at = [0, 1].map(|i| {
            let edge = (0.5 / (shape[i] * zoom)).min(0.5);
            at[i].clamp(edge, 1. - edge)
        });
        self.to = (at, zoom);
        if now {
            self.at[0].jump(at[0]);
            self.at[1].jump(at[1]);
            self.zoom.jump(zoom);
        }
        cx.notify();
    }

    fn shift(&mut self, by: Point<Pixels>, now: bool, cx: &mut Context<Self>) {
        let (shape, (at, zoom)) = (self.shape(), self.to);
        let part = |by: Pixels, i: usize| at[i] - f32::from(by) / (self.side * zoom * shape[i]);
        self.aim([part(by.x, 0), part(by.y, 1)], zoom, now, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        let step = px(if key.modifiers.shift { 40. } else { 8. });
        let (at, zoom) = self.to;
        match key.key.as_str() {
            "escape" => cx.emit(DismissEvent),
            _ if !self.focus.is_focused(window) => return,
            "enter" => self.done(cx),
            "left" => self.shift(point(step, px(0.)), false, cx),
            "right" => self.shift(point(-step, px(0.)), false, cx),
            "up" => self.shift(point(px(0.), step), false, cx),
            "down" => self.shift(point(px(0.), -step), false, cx),
            "+" | "=" => self.aim(at, zoom * 1.25, false, cx),
            "-" => self.aim(at, zoom / 1.25, false, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn done(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.busy, true) {
            return;
        }
        let (photo, (at, zoom)) = (self.photo.clone(), self.to);
        let made = cx.background_spawn(async move { outbox::portrait(&photo, at, zoom) });
        cx.spawn(async move |this, cx| {
            let made = made.await;
            this.update(cx, |this, cx| {
                match made {
                    Ok(photo) => {
                        cx.emit(Cropped(photo));
                        cx.emit(DismissEvent);
                    },
                    Err(error) => {
                        eprintln!("no picture from a photo: {error:#}");
                        (this.busy, this.error) = (false, true);
                    },
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Crop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dt = frame_time(self.before, cx);
        let ([x, y], zoom) = self.to;
        let moving = self.at[0].step(x, dt) | self.at[1].step(y, dt) | self.zoom.step(zoom, dt);
        self.before = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let room = window.viewport_size();
        let wide = WIDE.min(f32::from(room.width) - 40.);
        let tall = (wide - 12.).min(f32::from(room.height) - 230.).max(120.);
        self.side = tall - 2. * AROUND;
        let (side, zoom, shape) = (self.side, self.zoom.get(), self.shape());
        let at = [0, 1].map(|i| self.at[i].get());
        let (drawn, ring) = (self.drawn.clone(), self.focus.clone());
        let stage = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let whole = size(px(side * zoom * shape[0]), px(side * zoom * shape[1]));
            let from = bounds.center() - point(whole.width * at[0], whole.height * at[1]);
            let round = Squircle::new(bounds, px(16.));
            round.fill(theme.grouped_page, window);
            window.paint_image(Bounds::new(from, whole), Bounds::new(from, whole), Default::default(), drawn, 0, false).ok();
            let shape = Squircle::new(Bounds::centered_at(bounds.center(), size(px(side), px(side))), avatar_radius(px(side)));
            shape.shade(bounds, Rgba { a: 0.6, ..theme.card }, window);
            round.shade(bounds, theme.card, window);
            shape.stroke(px(1.5 + ui::focused(&ring, window)), rgb(0xFFFFFF), window);
        });
        let stage = div()
            .id("photo to crop")
            .role(Role::Image)
            .aria_label("Your photo. Arrow keys move it, plus and minus zoom.")
            .track_focus(&self.focus)
            .mt(px(10.))
            .h(px(tall))
            .overflow_hidden()
            .cursor(if self.held.is_some() { gpui::CursorStyle::ClosedHand } else { gpui::CursorStyle::OpenHand })
            .child(stage.size_full())
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                this.focus.focus(window, cx);
                this.held = Some(event.position);
                if event.click_count == 2 {
                    let to = if this.to.1 > 1. { 1. } else { 2. };
                    this.aim(this.to.0, to, false, cx);
                }
                cx.notify();
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                match event.delta {
                    ScrollDelta::Pixels(by) if !event.modifiers.platform => this.shift(by, true, cx),
                    delta => {
                        let by = f32::from(delta.pixel_delta(px(20.)).y);
                        this.aim(this.to.0, this.to.1 * (by * 0.005).exp(), matches!(delta, ScrollDelta::Pixels(_)), cx);
                    },
                }
                cx.stop_propagation();
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| this.aim(this.to.0, this.to.1 * (1. + event.delta), true, cx)));
        let [cancel, done] = &self.buttons;
        let cancel = button("Cancel", false, cancel, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let done = button("Use photo", true, done, theme).flex_1().when(self.busy, |it| it.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| this.done(cx)));
        let slider = (self.most > 1.).then(|| {
            let (this, most) = (cx.weak_entity(), self.most);
            let set = move |t: f32, _: bool, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| this.aim(this.to.0, most.powf(t), true, cx)).ok();
            };
            div().mt(px(8.)).px(px(4.)).child(kit::slider("Zoom", self.to.1.ln() / most.ln(), 100., None, window, cx, set))
        });
        let error = self.error.then(|| div().mt(px(8.)).text_center().text_size(px(13.)).text_color(theme.danger).child("This photo can't be used. Try another one."));
        div()
            .id("crop")
            .role(Role::Dialog)
            .aria_label("Move and zoom")
            .track_focus(&self.around)
            .w(px(wide - 12.))
            .p(px(6.))
            .on_mouse_down(MouseButton::Left, stay)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some(from) = this.held.filter(|_| event.dragging()) {
                    this.held = Some(event.position);
                    this.shift(event.position - from, true, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .on_action(cx.listener(|this, _: &ui::FocusNext, window, cx| next_within(&this.around, false, window, cx)))
            .on_action(cx.listener(|this, _: &ui::FocusPrevious, window, cx| next_within(&this.around, true, window, cx)))
            .child(div().px(px(4.)).pt(px(4.)).text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child("Move and zoom"))
            .child(stage)
            .children(slider)
            .children(error)
            .child(div().mt(px(10.)).flex().gap(px(8.)).child(cancel).child(done))
    }
}

impl Crop {
    fn release(&mut self, cx: &mut Context<Self>) {
        self.held = None;
        cx.notify();
    }
}
