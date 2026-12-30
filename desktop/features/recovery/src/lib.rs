//! One authenticated, time-limited view of the recovery phrase and its private key.

use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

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
use pz::sync::app_prefs;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Motion;
use ui::Theme;
use ui::button;
use ui::frame_time;
use ui::noise;
use ui::surface;
use zeroize::Zeroizing;

const WORDS: usize = 24;
const COLUMNS: usize = 3;
/// Set on an account made here, until its owner says the words are written down.
const DUE: &str = "desktop_phrase_due";
const LONGEST: Duration = Duration::from_secs(300);
/// For the window to come back to the front after the system asked.
const RETURN: Duration = Duration::from_secs(2);
const BLINK: Duration = Duration::from_millis(50);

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
    state: State,
    due:   bool,
    clock: f32,
    drawn: Option<Instant>,
    focus: [FocusHandle; 4],
    task:  Task<()>,
}

enum State {
    Hidden(&'static str),
    Asking,
    Reading,
    Shown(Secrets),
}

/// One verified session owns both views. Changing the view never reads the
/// account again, nor does it start another five-minute window.
struct Secrets {
    words: Zeroizing<Vec<String>>,
    hex:   Zeroizing<String>,
    since: SystemTime,
    key:   bool,
}

impl Secrets {
    fn read() -> Result<Self, &'static str> {
        let words = pz::api::recovery::export_recovery_phrase().map_err(|_| "Couldn't read your recovery phrase. Try again.")?;
        let words = Zeroizing::new(words);
        let hex = pz::account::recovery::private_key_hex(&words).map_err(|_| "Couldn't read your private key.")?;
        Ok(Self { words, hex, since: SystemTime::now(), key: false })
    }

    fn expired(&self) -> bool {
        !self.since.elapsed().is_ok_and(|age| age < LONGEST)
    }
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
        let focus = [0; 4].map(|_| cx.focus_handle().tab_stop(true));
        // A system prompt can temporarily deactivate the app. Once it returns,
        // losing focus must also invalidate an export still running in core.
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && matches!(this.state, State::Reading | State::Shown(_)) {
                if this.focus[3].is_focused(window) {
                    this.focus[0].focus(window, cx);
                }
                this.hide(cx);
            }
        })
        .detach();
        cx.on_focus_out(&focus[0], window, |this, _, window, cx| {
            if window.is_window_active() || !matches!(this.state, State::Asking) {
                this.hide(cx);
            }
        })
        .detach();
        Self { state: State::Hidden(""), due, clock: f32::INFINITY, drawn: None, focus, task: Task::ready(()) }
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Hidden(_)) || !window.is_window_active() {
            return;
        }
        // The reveal button leaves the focus order while the OS asks.
        self.focus[0].focus(window, cx);
        self.state = State::Asking;
        self.clock = 0.;
        let owner = platform::confirm_owner("show your recovery phrase", cx);
        self.task = cx.spawn_in(window, async move |this, cx| {
            let answer = owner.await;
            let returned = SystemTime::now();
            while !cx.update(|window, _| window.is_window_active()).unwrap_or(false) && returned.elapsed().is_ok_and(|age| age < RETURN) {
                cx.background_executor().timer(BLINK).await;
            }
            let read = this.update_in(cx, |this, window, cx| {
                let here = window.is_window_active() && this.focus[0].contains_focused(window, cx);
                this.state = match answer {
                    Owner::Confirmed if here && returned.elapsed().is_ok_and(|age| age < RETURN) => State::Reading,
                    Owner::Confirmed | Owner::Cancelled => State::Hidden(""),
                    Owner::NoPassword => State::Hidden("Set a password for this computer first."),
                    Owner::Unavailable => State::Hidden("This computer couldn't verify it's you. Try again."),
                };
                cx.notify();
                matches!(this.state, State::Reading)
            });
            if !read.unwrap_or(false) {
                return;
            }
            let result = cx.background_spawn(async { Secrets::read() }).await;
            let shown = this.update_in(cx, |this, window, cx| {
                let here = window.is_window_active() && this.focus[0].contains_focused(window, cx);
                this.state = match result {
                    Ok(secrets) if here && !secrets.expired() => State::Shown(secrets),
                    Ok(_) => State::Hidden(""),
                    Err(note) => State::Hidden(note),
                };
                this.clock = 0.;
                cx.notify();
                matches!(this.state, State::Shown(_))
            });
            if shown.unwrap_or(false) {
                // One long timer would stand still while the computer sleeps.
                while this.update(cx, |this, _| matches!(&this.state, State::Shown(s) if !s.expired())).unwrap_or(false) {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
                this.update_in(cx, |this, window, cx| {
                    if this.focus[3].is_focused(window) {
                        this.focus[0].focus(window, cx);
                    }
                    this.hide(cx);
                })
                .ok();
            }
        });
        cx.notify();
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.task = Task::ready(());
        self.state = State::Hidden("");
        self.clock = 0.;
        cx.notify();
    }

    fn next_button(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order: &[usize] = match self.state {
            State::Shown(_) => &[3, 1, 2],
            State::Hidden(_) => &[2, 1],
            State::Asking | State::Reading => &[2],
        };
        let at = order.iter().position(|i| self.focus[*i].is_focused(window));
        let next = match (at, back) {
            (Some(i), false) => (i + 1) % order.len(),
            (Some(i), true) => (i + order.len() - 1) % order.len(),
            (None, true) => order.len() - 1,
            (None, false) => 0,
        };
        self.focus[order[next]].focus(window, cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.hide(cx);
        cx.emit(DismissEvent);
    }

    fn saved(&mut self, cx: &mut Context<Self>) {
        if !matches!(&self.state, State::Shown(s) if !s.key && !s.expired()) {
            return;
        }
        self.due = false;
        cx.background_spawn(async { app_prefs::remove(DUE).ok() }).detach();
        cx.emit(Saved);
        self.dismiss(cx);
    }

    /// One word's place. Blocks stand in for the word until it shows.
    fn word(&self, i: usize, high: f32, compact: bool, still: bool, theme: Theme) -> impl IntoElement {
        let late = (i / COLUMNS + i % COLUMNS) as f32 * 0.03;
        let part = |clock: f32| if still { 1. } else { ((clock - late) / 0.25).clamp(0., 1.) };
        let visible = matches!(self.state, State::Shown(_));
        let shown = if visible { part(self.clock) } else { 0. };
        let turn = if matches!(self.state, State::Asking | State::Reading) && !still { (self.clock / 0.22) as usize } else { 0 };
        // Animate the masks back in without keeping any secret text for the fade.
        let restore = if matches!(self.state, State::Hidden(_)) && !still { (self.clock / 0.18).min(1.) } else { 1. };
        let (color, card) = (theme.muted, theme.card_high);
        let blocks = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                const SIDE: f32 = 4.;
                for x in 0..5 + (noise(i, 2) * 5.) as usize {
                    for y in 0..3 {
                        let at = noise(i * 40 + x * 3 + y, turn + 5);
                        let side = SIDE * (0.35 + 0.55 * at) * (1. - shown) * restore;
                        let center = bounds.origin + point(px((x as f32 + 0.5) * SIDE), bounds.size.height / 2. + px((y as f32 - 1.) * SIDE));
                        let block = gpui::Bounds::centered_at(center, size(px(side), px(side)));
                        window.paint_quad(fill(block, color).corner_radii(px(side * 0.3)));
                    }
                }
            },
        );
        let word = match &self.state {
            State::Shown(s) => s.words[i].clone(),
            _ => String::new(),
        };
        div()
            .id(i)
            .when(visible, |chip| chip.role(Role::ListItem).aria_label(format!("Word {}: {word}", i + 1)))
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(high))
            .px(px(if compact { 5. } else { 9. }))
            .text_size(px(if compact { 13. } else { 14. }))
            .flex()
            .items_center()
            .gap(px(if compact { 3. } else { 6. }))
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

    fn buttons(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let row = div().relative().flex().gap(px(8.));
        let close = button(if self.due { "Later" } else { "Close" }, false, &self.focus[2], theme)
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx)));
        match &self.state {
            State::Shown(s) => {
                let hide = button("Hide", false, &self.focus[1], theme).on_click(cx.listener(|this, _, _, cx| this.hide(cx)));
                let last = if self.due && !s.key {
                    button("I've written it down", true, &self.focus[2], theme)
                        .px(px(10.))
                        .on_click(cx.listener(|this, _, _, cx| this.saved(cx)))
                } else {
                    close
                };
                row.child(hide.flex_1()).child(last.flex_1())
            },
            State::Hidden(note) => {
                let label = if note.is_empty() { "Show the phrase" } else { "Try again" };
                let show = button(label, true, &self.focus[1], theme).on_click(cx.listener(|this, _, window, cx| this.show(window, cx)));
                row.child(close.flex_1()).child(show.flex_1())
            },
            State::Asking | State::Reading => {
                let cancel = button("Cancel", false, &self.focus[2], theme).on_click(cx.listener(|this, _, _, cx| this.hide(cx)));
                row.child(cancel.flex_1())
                    .child(div().flex_1().flex().items_center().justify_center().text_color(theme.muted).child("Verifying…"))
            },
        }
    }
}

impl Render for Phrase {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(&self.state, State::Shown(s) if s.expired() || !window.is_window_active()) {
            self.hide(cx);
        }
        let still = cx.reduce_motion();
        self.clock += frame_time(self.drawn, cx);
        let moving = !still && (self.clock < 0.7 || matches!(self.state, State::Asking | State::Reading));
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let viewport = window.viewport_size();
        let wide = (f32::from(viewport.width) - 24.).min(500.);
        let high = ((f32::from(viewport.height) - 224.) / (WORDS / COLUMNS) as f32 - 6.).clamp(20., 36.);
        let revealed = matches!(self.state, State::Shown(_));
        let key = matches!(&self.state, State::Shown(s) if s.key);
        let switch = ui::follow("recovery key", key as u8 as f32, !revealed, Motion::smooth, 0.30, window, cx);
        let title = if key { "Private key" } else { "Recovery phrase" };
        let (line, danger) = match &self.state {
            State::Shown(_) if key => ("Anyone with this key can take over your account. Never share it.", true),
            State::Shown(_) => ("Keep these words private. They hide after 5 minutes or when you leave this window.", false),
            State::Hidden(note) if !note.is_empty() => (*note, true),
            State::Asking | State::Reading => ("Confirm your identity on this computer to see your recovery words.", false),
            _ => ("These 24 words restore your account. You'll need a backup to restore your chats.", false),
        };
        let header = div()
            .relative()
            .h(px(40.))
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .when(revealed, |header| {
                let toggle = button(if key { "24 words" } else { "Key (hex)" }, false, &self.focus[3], theme)
                    .h(px(36.))
                    .w(px(108.))
                    .opacity(if still { 1. } else { (self.clock / 0.2).min(1.) })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let State::Shown(s) = &mut this.state {
                            s.key = !s.key;
                            cx.notify();
                        }
                    }));
                header.child(toggle)
            });
        let mut content = div().relative().mt(px(14.)).h(px((high + 6.) * (WORDS / COLUMNS) as f32 - 6.)).overflow_hidden();
        if switch < 1. {
            let rows = (0..WORDS / COLUMNS).map(|row| {
                let words = (0..COLUMNS).map(|column| self.word(row * COLUMNS + column, high, wide < 425., still, theme));
                div().flex().gap(px(6.)).children(words)
            });
            content = content.child(
                div()
                    .id("words")
                    .role(Role::List)
                    .relative()
                    .left(px(-20. * switch))
                    .opacity(1. - switch)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(rows),
            );
        }
        if let State::Shown(s) = &self.state
            && switch > 0.
        {
            let family = if cfg!(windows) {
                "Consolas"
            } else if cfg!(target_os = "macos") {
                "Menlo"
            } else {
                "monospace"
            };
            let rows = (0..4).map(|i| div().child(s.hex[i * 16..(i + 1) * 16].to_owned()));
            content = content.child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(20. * (1. - switch)))
                    .size_full()
                    .opacity(switch)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .items_center()
                    .justify_center()
                    .font_family(family)
                    .text_size(px(18.))
                    .line_height(px(26.))
                    .children(rows),
            );
        }
        div()
            .id("phrase")
            .role(Role::Dialog)
            .aria_label(title)
            .aria_description(line)
            .track_focus(&self.focus[0])
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.next_button(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.next_button(true, window, cx)))
            .relative()
            .w(px(wide - 12.))
            .p(px(14.))
            .child(header)
            .child(div().mt(px(4.)).h(px(40.)).text_color(if danger { theme.danger } else { theme.muted }).child(line))
            .child(content)
            .child(self.buttons(theme, cx).mt(px(16.)))
    }
}
