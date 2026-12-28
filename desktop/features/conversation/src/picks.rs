//! Many messages at once: how they are picked, and what the header offers for them.

use std::collections::BTreeMap;

use gpui::FontWeight;
use platform::DateStyle;
use pz::api::profile;
use ui::Choice;
use ui::icon;

use super::*;
use crate::bubble::line;
use crate::find::button;
use crate::find::number;

/// The most that are picked at once.
const MOST: usize = 100;
const BOX: f32 = 20.;
/// What others wrote makes this much room for the boxes.
pub const ROOM: f32 = 30.;
/// A press that moves less is a click.
const STILL: f32 = 6.;
/// Near the top and the bottom a drag scrolls.
const EDGE: f32 = 40.;

type Chosen = BTreeMap<String, Rc<Message>>;

pub struct Picks {
    chosen: Chosen,
    /// Where a range starts.
    from:   String,
    sweep:  Option<Sweep>,
    /// The last press was about them.
    last:   bool,
    /// How ticked each box is.
    marks:  HashMap<String, Motion>,
    /// 1 while there are any.
    shown:  Motion,
    count:  usize,
    /// The number that `count` replaces, and how far.
    was:    usize,
    turn:   Motion,
    /// Whether there is something to copy, and to forward.
    can:    [Motion; 2],
    /// Swings to 0 after one too many.
    shake:  Motion,
}

/// A press that may go over more messages.
struct Sweep {
    press: Point<Pixels>,
    live:  bool,
    /// It picks, or it lets go.
    add:   bool,
    /// What was picked before.
    base:  Chosen,
    full:  bool,
}

impl Picks {
    pub fn new() -> Self {
        Self {
            chosen: Chosen::new(),
            from: String::new(),
            sweep: None,
            last: false,
            marks: HashMap::new(),
            shown: Motion::smooth(0., 0.35),
            count: 0,
            was: 0,
            turn: Motion::smooth(1., 0.3),
            can: [0, 1].map(|_| Motion::smooth(1., 0.3)),
            shake: Motion::shaky(0.),
        }
    }

    pub fn on(&self) -> bool {
        !self.chosen.is_empty()
    }

    pub fn is_pressed(&self) -> bool {
        self.sweep.is_some()
    }

    pub fn let_go(&mut self) {
        self.sweep = None;
    }

    pub fn shown(&self) -> f32 {
        self.shown.get().clamp(0., 1.)
    }

    pub fn mark(&self, id: &str) -> f32 {
        self.marks.get(id).map_or(0., Motion::get)
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let count = self.chosen.len();
        let changed = count > 0 && count != self.count;
        if changed {
            self.was = self.count;
            self.count = count;
            self.turn.jump((self.shown.get() == 0.) as u8 as f32);
        }
        for id in self.chosen.keys().filter(|id| !self.marks.contains_key(*id)).cloned().collect::<Vec<_>>() {
            self.marks.insert(id, Motion::bouncy(0., 0.3));
        }
        // The header was drawn before this.
        let mut moving = changed | self.shown.step(self.on() as u8 as f32, dt) | self.turn.step(1., dt) | self.shake.step(0., dt);
        if count > 0 {
            let can = [says_something, can_forward].map(|can| self.chosen.values().any(|it| can(it)));
            for (motion, can) in self.can.iter_mut().zip(can) {
                moving |= motion.step(can as u8 as f32, dt);
            }
        }
        self.marks.retain(|id, mark| {
            let on = self.chosen.contains_key(id);
            moving |= mark.step(on as u8 as f32, dt);
            on || mark.get() != 0.
        });
        moving
    }
}

fn can_pick(row: &Row) -> bool {
    !row.leaving && !matches!(row.message.kind, Kind::Event | Kind::Typing)
}

impl Conversation {
    /// Starts at a message. `add` is false to let go of what is gone over.
    fn sweep(&mut self, from: String, add: bool, press: Point<Pixels>) {
        self.picks.sweep = Some(Sweep { press, live: false, add, base: self.picks.chosen.clone(), full: false });
        self.picks.from = from;
    }

    /// Whether the press was about picking.
    pub(crate) fn press_pick(&mut self, event: &MouseDownEvent, window: &mut Frame, cx: &mut Context<Self>) -> bool {
        // The gaps between messages count too.
        let near = [0., -5., 5.].into_iter().find_map(|by| self.message_at(event.position + point(px(0.), px(by)), window));
        let near = near.map(|it| it.id.clone());
        let link = matches!(self.hit(event.position, window), Some(Hit::Text { link: Some(_), .. }));
        // The second of two quick clicks may find none left.
        let again = self.picks.last && event.click_count > 1;
        self.picks.last = false;
        if !self.picks.on() && !again && (!event.modifiers.secondary(cx) || link || near.is_none()) {
            self.picks.sweep = None;
            if let Some(id) = near.filter(|_| event.click_count == 1) {
                self.sweep(id, true, event.position);
            }
            return false;
        }
        self.picks.last = true;
        self.focus.focus(window, cx);
        window.prevent_default();
        let Some(id) = near else { return true };
        let range = event.modifiers.shift && self.stage.rows.iter().any(|row| can_pick(row) && row.message.id == self.picks.from);
        match range {
            true => self.sweep(self.picks.from.clone(), true, event.position),
            false => self.sweep(id.clone(), !self.picks.chosen.contains_key(&id), event.position),
        }
        self.sweep_to(&id, window, cx);
        true
    }

    /// Whether a drag goes over messages, not over the text of one.
    pub(crate) fn drag_pick(&mut self, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) -> bool {
        // Where the messages are isn't known until they are drawn again.
        if self.stage.placed.is_empty() {
            return self.picks.sweep.is_some();
        }
        let to = self.over(self.local(at, window).y);
        let (text, here) = (self.selecting, to == self.picks.from);
        let Some(sweep) = &mut self.picks.sweep else { return false };
        if text && here {
            if std::mem::take(&mut sweep.live) {
                self.picks.chosen = std::mem::take(&mut sweep.base);
            }
            return false;
        }
        let moved = at - sweep.press;
        sweep.live |= f32::from(moved.x).hypot(moved.y.into()) > STILL;
        if sweep.live {
            self.sweep_to(&to, window, cx);
        }
        true
    }

    /// The message a drag has got to at this height.
    fn over(&self, y: Pixels) -> String {
        let (from, y) = (&self.picks.from, y.clamp(px(0.), px(self.height())));
        let rows = self.stage.placed.iter().filter_map(|(i, top)| {
            let row = self.stage.rows.get(*i).filter(|row| can_pick(row))?;
            Some((&row.message.id, row.bounds(*top)))
        });
        let below = rows.clone().rev().find(|(_, bounds)| bounds.top() <= y).filter(|(id, _)| *id > from);
        let above = rows.clone().find(|(_, bounds)| bounds.bottom() >= y).filter(|(id, _)| *id < from);
        below.or(above).map_or(from, |(id, _)| id).clone()
    }

    fn sweep_to(&mut self, to: &str, window: &mut Frame, cx: &mut Context<Self>) {
        let Picks { chosen, from, sweep: Some(sweep), shake, .. } = &mut self.picks else { return };
        let between = |id: &String| (from.as_str().min(to)..=from.as_str().max(to)).contains(&id.as_str());
        let mut next = sweep.base.clone();
        if sweep.add {
            // Some that were gone over may not be loaded any more.
            let mut new: Chosen = chosen.iter().filter(|(id, _)| between(id)).map(|(id, it)| (id.clone(), it.clone())).collect();
            let rows = self.stage.rows.iter().filter(|row| can_pick(row) && between(&row.message.id));
            new.extend(rows.map(|row| (row.message.id.clone(), row.message.clone())));
            new.retain(|id, _| !next.contains_key(id));
            let room = MOST.saturating_sub(next.len());
            let full = new.len() > room;
            if full && !std::mem::replace(&mut sweep.full, full) {
                shake.jump(9.);
            }
            match to < from.as_str() {
                true => next.extend(new.into_iter().rev().take(room)),
                false => next.extend(new.into_iter().take(room)),
            }
        } else {
            next.retain(|id, _| !between(id));
        }
        let had = !std::mem::replace(chosen, next).is_empty();
        if !had && self.picks.on() {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn pick(&mut self, message: &Message, window: &mut Frame, cx: &mut Context<Self>) {
        self.selected = None;
        self.sweep(message.id.clone(), true, Point::default());
        self.sweep_to(&message.id, window, cx);
        self.picks.sweep = None;
    }

    /// Scrolls while a drag is held at the top or the bottom.
    pub(crate) fn pull(&mut self, dt: f32, window: &mut Frame, cx: &mut Context<Self>) -> bool {
        if !self.picks.sweep.as_ref().is_some_and(|sweep| sweep.live) {
            return false;
        }
        let y = f32::from(self.local(window.mouse_position(), window).y);
        let out = (EDGE - y).clamp(0., 60.) - (y - self.height() + EDGE).clamp(0., 60.);
        if out == 0. {
            return false;
        }
        if self.stage.placed.is_empty() {
            return true;
        }
        self.stage.scroll(out * 14. * dt.min(0.02));
        self.scrolled = Some(cx.background_executor().now());
        let to = self.over(px(y));
        self.sweep_to(&to, window, cx);
        true
    }

    /// Whether any were picked.
    pub fn end_picks(&mut self, cx: &mut Context<Self>) -> bool {
        self.picks.sweep = None;
        cx.notify();
        !std::mem::take(&mut self.picks.chosen).is_empty()
    }

    /// Lets go of those that are gone, and takes the others as they are now.
    pub(crate) fn renew_picks(&mut self) {
        let rows = &self.stage.rows;
        let loaded = |id: &String| {
            (self.window.start || rows.first().is_some_and(|row| *id >= row.message.id))
                && (self.window.at_end() || rows.last().is_some_and(|row| *id <= row.message.id))
        };
        let Picks { chosen, sweep, .. } = &mut self.picks;
        for picked in [chosen].into_iter().chain(sweep.as_mut().map(|sweep| &mut sweep.base)) {
            picked.retain(|id, it| match rows.iter().find(|row| can_pick(row) && row.message.id == *id) {
                Some(row) => {
                    // An album at the edge of a page is loaded in parts.
                    let part = row.message.items.len() < it.items.len() && row.message.items.iter().all(|item| it.items.contains(item));
                    if !part {
                        *it = row.message.clone();
                    }
                    true
                },
                None => !loaded(id),
            });
        }
    }

    fn picked(&self) -> Vec<Rc<Message>> {
        self.picks.chosen.values().filter(|_| !self.left).cloned().collect()
    }

    pub(crate) fn copy_picks(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked();
        if !picked.iter().any(|it| says_something(it)) {
            return;
        }
        let me = profile::profile_name();
        let said = |it: &Rc<Message>| {
            let name = match &it.from {
                _ if it.ours => &*me,
                Some(from) => &*from.name,
                None => &*self.name,
            };
            let [day, time] = [DateStyle::Full, DateStyle::Clock].map(|style| platform::format_time(it.at as i64, style));
            format!("{name}, {day} {time}\n{}", it.text)
        };
        let text = match &picked[..] {
            [one] => one.text.to_string(),
            all => all.iter().map(said).collect::<Vec<_>>().join("\n\n"),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.end_picks(cx);
    }

    pub(crate) fn delete_picks(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let picked = self.picked();
        if !picked.is_empty() {
            self.ask_delete(picked, window, cx);
        }
    }

    /// The box beside a message, and what lights up behind it.
    pub(crate) fn pick_box(&self, row: &Row, bounds: Bounds<Pixels>, come: f32) -> Vec<AnyElement> {
        let shown = self.picks.shown();
        let Some(laid) = row.laid.as_ref().filter(|_| shown > 0. && !matches!(row.message.kind, Kind::Event | Kind::Typing)) else { return vec![] };
        let (theme, mark) = (laid.theme, self.picks.mark(&row.message.id));
        let lit = mark.clamp(0., 1.);
        let gap = |joined: bool| px(if joined { 1. } else { 5. });
        let top = bounds.top() - gap(row.joined.0);
        let light = div()
            .absolute()
            .top(top)
            .left(px(-self.left()))
            .w(px(self.size.0))
            .h(bounds.bottom() + gap(row.joined.1) - top)
            .bg(Rgba { a: 0.13 * lit * come, ..theme.accent });
        let box_ = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let edge = ui::Squircle::new(bounds.inset(px(0.75)), px(BOX / 2.6));
            edge.fill(theme.card, window);
            edge.stroke(px(1.5), Rgba { a: 0.6, ..theme.muted }, window);
            if mark > 0. {
                let side = px(BOX * mark);
                ui::Squircle::new(Bounds::centered_at(bounds.center(), gpui::size(side, side)), side / 2.6).fill(theme.accent_fill, window);
                line(&[(5.6, 10.4), (8.7, 13.5), (14.6, 7.2)], lit, bounds.origin, gpui::rgb(0xFFFFFF), window);
            }
        });
        let box_ = div()
            .absolute()
            .top(bounds.bottom() - px(26.))
            .left(px((shown - 1.) * 16.))
            .size(px(BOX))
            .opacity(shown * come)
            .child(box_.size_full());
        vec![light.into_any_element(), box_.into_any_element()]
    }

    /// How many are picked, and what can be done with them.
    pub(crate) fn pick_bar(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picks = &self.picks;
        let shown = picks.shown();
        let turn = picks.turn.get().clamp(0., 1.);
        let wide = |count: usize| count.to_string().len() as f32 * 9.;
        let wide = wide(picks.was.max(1)) * (1. - turn) + wide(picks.count) * turn;
        let count = div()
            .id("count")
            .role(Role::Status)
            .aria_label(format!("{} selected", picks.count))
            .absolute()
            .left(px(16. + picks.shake.get()))
            .right(px(144.))
            .top(px(16. + (1. - shown) * 6.))
            .h(px(20.))
            .flex()
            .overflow_hidden()
            // The name before it has left by then.
            .opacity((shown * 2. - 1.).max(0.))
            .text_size(px(15.))
            .line_height(px(20.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.text)
            .child(number(picks.count, picks.was, turn, wide))
            .child(div().min_w_0().truncate().child(if picks.count == MOST { "\u{a0}selected, the most at once" } else { "\u{a0}selected" }));
        let tool = |name, icon, place| button(name, icon, place, shown, true, theme);
        let [copy, forward] = [0, 1].map(|i: usize| picks.can[i].get().clamp(0., 1.));
        let copy = (copy > 0.).then(|| {
            let copies = tool("Copy", icon::actions::outlined::COPY, 3.).on_click(cx.listener(|this, _, _, cx| this.copy_picks(cx)));
            div().opacity(copy).child(copies)
        });
        let forward = (forward > 0.).then(|| {
            let forwards = tool("Forward", icon::chat::outlined::FORWARD, 2.).on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() < 2 {
                    this.forward(this.picked(), cx);
                }
            }));
            div().opacity(forward).child(forwards)
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .opacity(shown)
            .on_mouse_down(MouseButton::Left, composer::stay)
            .child(count)
            .children(copy)
            .children(forward)
            .child(tool("Delete", icon::actions::outlined::TRASH, 1.).on_click(cx.listener(|this, _, window, cx| this.delete_picks(window, cx))))
            .child(tool("Cancel", icon::morph::outlined::CLOSE, 0.).on_click(cx.listener(|this, _, _, cx| {
                this.end_picks(cx);
            })))
    }

    /// What the header offers, at the pointer.
    pub(crate) fn picks_menu(&mut self, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        type Act = fn(&mut Conversation, &mut Frame, &mut Context<Conversation>);
        let this = cx.weak_entity();
        let choice = |label: &'static str, icon, act: Act| {
            let this = this.clone();
            Choice::new(label, move |window, cx| drop(this.update(cx, |this, cx| act(this, window, cx)))).icon(icon)
        };
        let any = |can: fn(&Message) -> bool| self.picks.chosen.values().any(|it| can(it));
        let mut choices = vec![];
        if any(says_something) {
            choices.push(choice("Copy", icon::actions::outlined::COPY, |this, _, cx| this.copy_picks(cx)));
        }
        if any(can_forward) {
            choices.push(choice("Forward", icon::chat::outlined::FORWARD, |this, _, cx| this.forward(this.picked(), cx)));
        }
        choices.push(choice("Cancel selection", icon::morph::outlined::CLOSE, |this, _, cx| _ = this.end_picks(cx)));
        choices.push(choice("Delete", icon::actions::outlined::TRASH, |this, window, cx| this.delete_picks(window, cx)).danger());
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        cx.emit(Event::Open(menu));
    }
}

pub fn can_forward(message: &Message) -> bool {
    message.kind != Kind::Call
}

fn says_something(message: &Message) -> bool {
    message.says_something()
}
