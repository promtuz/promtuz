//! A month to pick a day from.

use gpui::App;
use gpui::DismissEvent;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::WeakEntity;
use jiff::ToSpan as _;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use platform::DateStyle;
use ui::clear;
use ui::icon;

use super::*;

const CELL: f32 = 36.;
const TOP: f32 = 32.;
pub const WIDE: f32 = 7. * CELL + 12.;

pub struct Calendar {
    /// The first of the month that is shown, and of the one it replaces.
    month:  Date,
    before: Date,
    turn:   Motion,
    /// What Enter takes.
    at:     Date,
    today:  Date,
    chat:   WeakEntity<Conversation>,
    focus:  FocusHandle,
    drawn:  Option<Instant>,
}

impl EventEmitter<DismissEvent> for Calendar {}

impl Focusable for Calendar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn date(at: u64) -> Date {
    jiff::Timestamp::from_second(at as i64).unwrap_or_default().to_zoned_datetime(TimeZone::system()).date()
}

/// `None` for a date no clock can show.
fn start(date: Date) -> Option<u64> {
    date.to_zoned_datetime(TimeZone::system()).ok()?.timestamp().as_second().try_into().ok()
}

fn name(month: Date) -> String {
    start(month).map_or(String::new(), |at| platform::format_time(at as i64, DateStyle::Month))
}

/// The days before the first of its month in its first week.
fn lead(month: Date, first_weekday: i8) -> i8 {
    (month.weekday().to_sunday_zero_offset() - first_weekday).rem_euclid(7)
}

impl Calendar {
    /// Both in Unix seconds.
    pub fn new(at: u64, now: u64, chat: WeakEntity<Conversation>, cx: &mut Context<Self>) -> Self {
        let at = date(at);
        let month = at.first_of_month();
        let turn = Motion::smooth(1., 0.3);
        Self { month, before: month, turn, at, today: date(now), chat, focus: cx.focus_handle(), drawn: None }
    }

    fn choose(&mut self, day: Date, cx: &mut Context<Self>) {
        if let Some(at) = start(day) {
            self.chat.update(cx, |chat, cx| chat.go_to_day(at, cx)).ok();
            cx.emit(DismissEvent);
        }
    }

    /// Never before 1971, or into days that haven't come.
    fn go(&mut self, to: Option<Date>, cx: &mut Context<Self>) {
        let Some(to) = to.map(|to| to.min(self.today)).filter(|to| to.year() > 1970) else { return };
        self.at = to;
        if to.first_of_month() != self.month {
            self.before = std::mem::replace(&mut self.month, to.first_of_month());
            self.turn.jump(0.);
        }
        cx.notify();
    }

    fn months(&mut self, by: i32, cx: &mut Context<Self>) {
        self.go(self.at.checked_add(by.months()).ok(), cx);
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Frame, cx: &mut Context<Self>) {
        let by = match event.keystroke.key.as_str() {
            "left" => -1,
            "right" => 1,
            "up" => -7,
            "down" => 7,
            "pageup" => return self.months(-1, cx),
            "pagedown" => return self.months(1, cx),
            "enter" | "space" => return self.choose(self.at, cx),
            _ => return,
        };
        self.go(self.at.checked_add(by.days()).ok(), cx);
    }

    fn days(&self, month: Date, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let lead = lead(month, platform::first_weekday());
        let name = name(month);
        let day = |date: Date| {
            let (place, on, ahead) = ((lead + date.day() - 1) as f32, date == self.at, date > self.today);
            let (fill, over) = (theme.accent_fill, theme.card_high);
            let color = match () {
                _ if on => gpui::rgb(0xFFFFFF),
                _ if ahead => Rgba { a: 0.45, ..theme.muted },
                _ if date == self.today => theme.accent,
                _ => theme.text,
            };
            let day = div()
                .id(SharedString::from(date.to_string()))
                .role(Role::Button)
                .aria_label(format!("{} {name}", date.day()))
                .absolute()
                .left(px(place % 7. * CELL))
                .top(px((place / 7.).floor() * CELL))
                .size(px(CELL))
                .flex()
                .items_center()
                .justify_center()
                .text_color(color)
                .when(date == self.today, |day| day.font_weight(FontWeight::SEMIBOLD))
                .child(div().absolute().inset(px(1.)).child(surface(13., move |hovered, _| {
                    (if on { fill } else if hovered && !ahead { over } else { clear(over) }, clear(over))
                })))
                .child(div().relative().child(date.day().to_string()));
            match ahead {
                true => day.into_any_element(),
                false => day
                    .hover(|style| style)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(date, cx)))
                    .into_any_element(),
            }
        };
        month.series(1.day()).take(month.days_in_month() as usize).map(day).collect()
    }
}

impl Render for Calendar {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let moving = self.turn.step(1., frame_time(self.drawn, cx));
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let turn = self.turn.get().clamp(0., 1.);
        let way = if self.month > self.before { 1. } else { -1. };
        let shown = [(self.month, turn, (1. - turn) * way), (self.before, 1. - turn, -turn * way)];
        let shown: Vec<_> = shown.into_iter().filter(|(_, shown, _)| *shown > 0.).collect();
        let title = |(month, shown, aside): &(Date, f32, f32)| {
            div().absolute().left(px(10. + aside * 70.)).opacity((shown * 2. - 1.).max(0.)).font_weight(FontWeight::MEDIUM).child(name(*month))
        };
        let step = |name: &'static str, icon: &'static str, by: i32, cx: &mut Context<Self>| {
            let on = by < 0 || self.month < self.today.first_of_month();
            let high = theme.card_high;
            div()
                .id(name)
                .role(Role::Button)
                .aria_label(name)
                .relative()
                .size(px(TOP))
                .flex()
                .items_center()
                .justify_center()
                .opacity(if on { 1. } else { 0.35 })
                .hover(|style| style)
                .child(surface(11., move |over, _| (if over && on { high } else { clear(high) }, clear(high))))
                .child(gpui::svg().path(icon).relative().size(px(17.)).text_color(theme.text))
                .on_click(cx.listener(move |this, _, _, cx| if on { this.months(by, cx) }))
        };
        let steps = [step("Previous month", icon::morph::outlined::CHEVRON_LEFT, -1, cx), step("Next month", icon::morph::outlined::CHEVRON_RIGHT, 1, cx)];
        // Any week that starts where weeks start here.
        let first = Date::constant(2023, 1, 1).saturating_add((platform::first_weekday() as i32).days());
        let week = first.series(1.day()).take(7).map(|day| {
            let name = start(day).map(|at| platform::format_time(at as i64, DateStyle::Weekday));
            div().w(px(CELL)).flex().justify_center().children(name)
        });
        let grids: Vec<_> = shown
            .iter()
            .map(|(month, shown, aside)| {
                div().absolute().top_0().left(px(aside * 7. * CELL)).size_full().opacity(*shown).children(self.days(*month, theme, cx))
            })
            .collect();
        div()
            .id("calendar")
            .role(Role::Dialog)
            .aria_label("Go to a day")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .relative()
            .w(px(7. * CELL))
            .child(
                div()
                    .h(px(TOP))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(div().relative().flex_1().h(px(20.)).children(shown.iter().map(title)))
                    .children(steps),
            )
            .child(div().flex().mt(px(4.)).text_size(px(11.)).line_height(px(18.)).text_color(theme.muted).children(week))
            .child(div().relative().h(px(6. * CELL)).overflow_hidden().children(grids))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_month_starts_under_its_weekday() {
        let month = Date::constant(2026, 12, 1);
        assert_eq!([0, 1, 6].map(|first| lead(month, first)), [2, 1, 3]);
    }
}
