//! The recovery phrase, shown only to who can unlock this computer and only while they look at it.

use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Render;
use gpui::Role;
use gpui::SharedString;
use gpui::Task;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::size;
use platform::Owner;
use pz::data::app_prefs;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Theme;
use ui::button;
use ui::frame_time;
use ui::noise;
use ui::surface;

const WORDS: usize = 24;
const COLUMNS: usize = 3;
/// Set on an account made here, until its owner says the words are written down.
const DUE: &str = "desktop_phrase_due";
const LONGEST: Duration = Duration::from_secs(300);
/// For the window to come back to the front after the system asked.
const RETURN: Duration = Duration::from_secs(2);
const BLINK: Duration = Duration::from_millis(50);
/// Seconds until the last word is there.
const COMING: f32 = 0.52;

pub fn is_due() -> bool {
    app_prefs::get(DUE).is_some()
}

pub fn set_due() {
    if let Err(error) = app_prefs::set(DUE, "1") {
        eprintln!("there won't be a reminder to save the recovery phrase: {error:#}");
    }
}

/// The words are written down.
pub struct Saved;

pub struct Phrase {
    state:  State,
    due:    bool,
    /// Why it isn't shown.
    note:   &'static str,
    /// The system can't ask who is there, and the next press shows the words anyway.
    unasked: bool,
    /// The words on their way out, while they fade.
    words:  Vec<SharedString>,
    /// Seconds since they came or began to leave.
    clock:  f32,
    /// How far they had come when they began to leave.
    came:   f32,
    drawn:  Option<Instant>,
    focus:  [FocusHandle; 3],
    task:   Task<()>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Hidden,
    /// The system asks who this is.
    Asking,
    Shown,
}

impl EventEmitter<DismissEvent> for Phrase {}
impl EventEmitter<Saved> for Phrase {}

impl Focusable for Phrase {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[0].clone()
    }
}

impl Phrase {
    /// `due` while nobody said the words are written down.
    pub fn new(due: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        platform::hide_from_capture(true);
        cx.on_release(|_, _| platform::hide_from_capture(false)).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.state == State::Shown {
                this.hide(cx);
                // No fade: it could stop halfway in a window that isn't drawn.
                this.words.clear();
                this.clock = f32::INFINITY;
            }
        })
        .detach();
        Self {
            state: State::Hidden,
            due,
            unasked: false,
            note: "",
            words: vec![],
            clock: f32::INFINITY,
            came: 0.,
            drawn: None,
            focus: [0; 3].map(|_| cx.focus_handle().tab_stop(true)),
            task: Task::ready(()),
        }
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state != State::Hidden {
            return;
        }
        (self.state, self.note, self.clock) = (State::Asking, "", 0.);
        self.words.clear();
        let owner = match self.unasked {
            true => Task::ready(Owner::Confirmed),
            false => platform::confirm_owner("show your recovery phrase", cx),
        };
        self.task = cx.spawn_in(window, async move |this, cx| {
            let owner = owner.await;
            // The window comes back to the front once the system's is gone, unless its owner went elsewhere.
            let mut waited = Duration::ZERO;
            while !cx.update(|window, _| window.is_window_active()).unwrap_or(false) && waited < RETURN {
                cx.background_executor().timer(BLINK).await;
                waited += BLINK;
            }
            let unasked = matches!(owner, Owner::Unasked);
            let words = match owner {
                Owner::Confirmed if waited >= RETURN => Err(""),
                Owner::Confirmed => cx
                    .background_spawn(async { pz::api::recovery::export_recovery_phrase() })
                    .await
                    .map_err(|_| "Your phrase couldn't be read. Try again."),
                Owner::Cancelled => Err(""),
                Owner::NoPassword if cfg!(windows) => Err("Set up Windows Hello first."),
                Owner::NoPassword => Err("Set a password for this computer first."),
                Owner::Unavailable => Err("This computer couldn't check that it's you."),
                Owner::Unasked => Err("This computer can't check that it's you. Press again to show it anyway."),
            };
            let shown = this.update_in(cx, |this, window, cx| {
                this.clock = 0.;
                this.unasked |= unasked;
                cx.notify();
                let words = words.and_then(|words| if window.is_window_active() { Ok(words) } else { Err("") });
                match words {
                    Ok(words) => {
                        this.words = words.into_iter().map(SharedString::from).collect();
                        this.state = State::Shown;
                    },
                    Err(note) => (this.state, this.note, this.clock) = (State::Hidden, note, f32::INFINITY),
                }
                this.state == State::Shown
            });
            if !shown.unwrap_or(false) {
                return;
            }
            cx.background_executor().timer(LONGEST).await;
            this.update(cx, |this, cx| this.hide(cx)).ok();
        });
        cx.notify();
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        if self.state == State::Shown {
            (self.state, self.came, self.clock) = (State::Hidden, self.clock.min(COMING), 0.);
            self.task = Task::ready(());
            cx.notify();
        }
    }

    /// There are two.
    fn next_button(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus[1 + self.focus[1].is_focused(window) as usize].focus(window, cx);
    }

    fn saved(&mut self, cx: &mut Context<Self>) {
        self.due = false;
        cx.background_spawn(async { app_prefs::remove(DUE).ok() }).detach();
        cx.emit(Saved);
        cx.emit(DismissEvent);
    }

    /// One word's place. Blocks stand in for the word until it shows.
    fn word(&self, i: usize, high: f32, still: bool, theme: &'static Theme) -> impl IntoElement {
        let late = (i / COLUMNS + i % COLUMNS) as f32 * 0.03;
        let part = |clock: f32| if still { 1. } else { ((clock - late) / 0.25).clamp(0., 1.) };
        let shown = match self.state {
            State::Shown => part(self.clock),
            _ if self.words.is_empty() => 0.,
            _ => part(self.came - self.clock),
        };
        let turn = if self.state == State::Asking && !still { (self.clock / 0.22) as usize } else { 0 };
        let (color, card) = (theme.muted, theme.card_high);
        let blocks = canvas(|_, _, _| (), move |bounds, _, window, _| {
            const SIDE: f32 = 4.;
            for x in 0..5 + (noise(i, 2) * 5.) as usize {
                for y in 0..3 {
                    let at = noise(i * 40 + x * 3 + y, turn + 5);
                    let side = SIDE * (0.35 + 0.55 * at) * (1. - shown);
                    let center = bounds.origin + point(px((x as f32 + 0.5) * SIDE), bounds.size.height / 2. + px((y as f32 - 1.) * SIDE));
                    let block = gpui::Bounds::centered_at(center, size(px(side), px(side)));
                    window.paint_quad(fill(block, color).corner_radii(px(side * 0.3)));
                }
            }
        });
        let word = self.words.get(i).cloned().unwrap_or_default();
        div()
            .id(i)
            .when(self.state == State::Shown, |chip| chip.role(Role::ListItem).aria_label(format!("Word {}: {word}", i + 1)))
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(high))
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(surface(11., move |_, _| (card, card)))
            .child(div().relative().w(px(15.)).flex_none().text_size(px(11.)).text_color(theme.muted).child((i + 1).to_string()))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(blocks.absolute().size_full())
                    .child(div().relative().top(px((1. - shown) * 4.)).opacity(shown).child(word)),
            )
    }

    fn buttons(&self, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        let row = div().relative().flex().gap(px(8.));
        let show = match self.state {
            State::Shown => button("Hide", false, &self.focus[1], theme).on_click(cx.listener(|this, _, _, cx| this.hide(cx))),
            _ => button("Show the phrase", true, &self.focus[1], theme).on_click(cx.listener(|this, _, window, cx| this.show(window, cx))),
        };
        let last = match self.state {
            State::Shown if self.due => {
                button("I've written it down", true, &self.focus[2], theme).on_click(cx.listener(|this, _, _, cx| this.saved(cx)))
            },
            _ => button(if self.due { "Later" } else { "Close" }, false, &self.focus[2], theme)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
        };
        match self.state {
            State::Shown => row.child(show.flex_1()).child(last.flex_1()),
            _ => row.child(last.flex_1()).child(show.flex_1()),
        }
    }
}

impl Render for Phrase {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let still = cx.reduce_motion();
        self.clock += frame_time(self.drawn, cx);
        let moving = !still && (self.clock < 0.7 || self.state == State::Asking);
        if self.state == State::Hidden && !moving {
            self.words.clear();
        }
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let viewport = window.viewport_size();
        let wide = (f32::from(viewport.width) - 24.).min(500.);
        let high = ((f32::from(viewport.height) - 270.) / (WORDS / COLUMNS) as f32 - 6.).clamp(20., 36.);
        let rows = (0..WORDS / COLUMNS).map(|row| {
            let words = (0..COLUMNS).map(|column| self.word(row * COLUMNS + column, high, still, theme));
            div().flex().gap(px(6.)).children(words)
        });
        let (line, danger) = match (self.state, self.note) {
            (State::Shown, _) => ("It hides again when you leave this window, or after 5 minutes.", false),
            (_, "") => ("These 24 words, in order, are the only way back into your account. They don't bring back chats.", false),
            (_, note) => (note, true),
        };
        div()
            .id("phrase")
            .role(Role::Dialog)
            .aria_label("Recovery phrase")
            .aria_description(line)
            .track_focus(&self.focus[0])
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.next_button(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.next_button(window, cx)))
            .relative()
            .w(px(wide - 12.))
            .p(px(14.))
            .child(div().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child("Recovery phrase"))
            .child(div().mt(px(4.)).h(px(40.)).text_color(if danger { theme.danger } else { theme.muted }).child(line))
            .child(div().id("words").role(Role::List).mt(px(14.)).flex().flex_col().gap(px(6.)).children(rows))
            .child(self.buttons(theme, cx).mt(px(16.)))
    }
}
