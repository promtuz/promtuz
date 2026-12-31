//! The ways to the recovery phrase and the backup, and the card above the chats while either needs care.

use backup::Backup;
use gpui::Action as _;
use gpui::ClickEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Stateful;
use pz::api::messaging;
use recovery::Phrase;
use session::backup::Backups;
use session::update::Update;
use ui::Choice;

use super::*;

/// The card and the space under it.
pub(crate) const REMINDER: f32 = 64.;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Need {
    /// Off by this many seconds. Core runs on the relay's time, so this only asks to set it.
    Clock(u64),
    Phrase,
    Backup,
    Fix,
    /// Whether it is here already.
    Update(bool),
}

impl Need {
    fn words(self) -> (&'static str, SharedString) {
        let (title, text) = match self {
            Self::Clock(off) => return ("This computer's clock is wrong", format!("It's off by {}.", about(off)).into()),
            Self::Phrase => ("Save your recovery phrase", "Without it, this account can be lost."),
            Self::Backup => ("Back up your chats", "They're only on this computer."),
            Self::Fix => ("Your chats aren't being backed up", "See what's wrong."),
            Self::Update(true) => ("A new version is ready", "Restart to use it."),
            Self::Update(false) => ("A new version is out", "Download it."),
        };
        (title, text.into())
    }
}

fn about(secs: u64) -> String {
    match secs {
        ..3000 => format!("about {} minutes", secs / 60),
        3000..5400 => "about an hour".into(),
        5400..129_600 => format!("about {} hours", (secs + 1800) / 3600),
        _ => format!("about {} days", (secs + 43_200) / 86_400),
    }
}

impl ChatsScreen {
    /// `new` right after the account was made, when nobody can have written it down.
    pub fn open_phrase(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        self.due |= new;
        let phrase = cx.new(|cx| Phrase::new(self.due, window, cx));
        cx.subscribe(&phrase, |this, _, _: &recovery::Saved, cx| {
            this.due = false;
            cx.notify();
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(None, phrase, window, cx));
        self.open(popup, cx);
    }

    pub(crate) fn open_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let main = self.account.as_ref().is_some_and(|account| account.main);
        let backup = cx.new(|cx| Backup::new(main, cx));
        let popup = cx.new(|cx| Popup::view(None, backup, window, cx));
        self.open(popup, cx);
    }

    pub(crate) fn needed(&self, cx: &Context<Self>) -> Option<Need> {
        let backups = Backups::get(cx).read(cx);
        if self.list.requests {
            return None;
        }
        let off = messaging::clock_offset_secs().unsigned_abs();
        match self.account.as_ref()? {
            _ if off >= 5 * 60 => Some(Need::Clock(off)),
            account if account.main && self.due => Some(Need::Phrase),
            _ if backups.is_failing() => Some(Need::Fix),
            // A linked computer's chats are on the phone too.
            account if account.main && backups.is_missing() => Some(Need::Backup),
            _ => Some(Update::get(cx).read(cx)).filter(|it| it.version.is_some()).map(|it| Need::Update(it.page.is_none())),
        }
    }

    pub(crate) fn own_picture(&self, account: &Account, frame: &Frame, cx: &mut Context<Self>) -> Stateful<Div> {
        let (ring, accent) = (self.own.clone(), frame.theme.accent);
        let own = frame.own();
        let at = own.bottom_left() + point(px(0.), px(6.));
        let edge = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let shape = ui::Squircle::new(bounds.extend(gpui::Edges::all(px(3.))), ui::avatar_radius(bounds.size.width) + px(3.));
            shape.stroke(px(2.), mix(clear(accent), accent, ui::focused(&ring, window)), window);
        });
        div()
            .id("account")
            .absolute()
            .left(own.left())
            .top(own.top())
            .opacity(1. - self.apart.get().clamp(0., 1.))
            .child(avatar(&account.name, &account.key, px(OWN_PICTURE)))
            .role(Role::Button)
            .aria_label("Your account")
            .track_focus(&self.own)
            .when(self.settings.is_some(), |it| it.opacity(0.))
            .cursor_pointer()
            .child(edge.absolute().top_0().left_0().size_full())
            .on_click(cx.listener(move |this, _, window, cx| this.account_menu(at, window, cx)))
    }

    fn account_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let does = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let screen = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| drop(screen.update(cx, |this, cx| act(this, window, cx)))
        };
        let mut choices = vec![
            Choice::new("Settings", does(|this, window, cx| this.open_settings(&OpenSettings, window, cx)))
                .icon(icon::settings::outlined::GEAR).keys(OpenSettings.name(), cx),
            Choice::new("Keyboard shortcuts", does(|this, window, cx| this.toggle_guide(&Shortcuts, window, cx)))
                .icon(icon::actions::outlined::KEYBOARD).keys(Shortcuts.name(), cx),
        ];
        if self.asks.0 > 0 {
            choices.insert(1, Choice::new(REQUESTS, does(Self::see_requests)).icon(icon::people::outlined::USER_ADD));
        }
        self.close_popup(window, cx);
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.open(menu, cx);
    }

    pub(crate) fn reminder(&self, frame: &Frame, cx: &mut Context<Self>) -> Option<Div> {
        let need = self.need;
        let arrow = svg().path(icon::morph::outlined::CHEVRON_RIGHT).size(px(18.)).flex_none().text_color(frame.theme.muted);
        let (title, text) = need.words();
        let click = cx.listener(move |this, _, window, cx| match need {
            Need::Clock(_) => platform::open_clock_settings(cx),
            Need::Phrase => this.open_phrase(false, window, cx),
            Need::Update(true) => cx.restart(),
            Need::Update(false) => Update::open_page(cx),
            _ => this.open_backup(window, cx),
        });
        self.card((title, text), arrow, &self.reminder, (self.remind.get(), 0.), frame, click)
    }

    /// Above the chats, `shown` of the way in and `below` others.
    pub(crate) fn card(
        &self, (title, text): (&'static str, SharedString), end: impl IntoElement, focus: &FocusHandle,
        (shown, below): (f32, f32), frame: &Frame, click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Option<Div> {
        let shown = shown.clamp(0., 1.) * (1. - frame.shut);
        let (theme, ring) = (frame.theme, focus.clone());
        let (fill, over, accent) = (theme.card_high, theme.divider, theme.accent);
        (shown > 0.).then(|| {
            let card = div()
                .id(title)
                .role(Role::Button)
                .aria_label(format!("{title}, {text}"))
                .track_focus(focus)
                .relative()
                .h(px(REMINDER - 8.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(16., move |hovered, window| {
                    (if hovered { over } else { fill }, mix(clear(accent), accent, ui::focused(&ring, window)))
                }))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).text_color(theme.text).child(title))
                        .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(text)),
                )
                .child(end)
                .on_click(click);
            let opacity = ((shown - 0.4) / 0.6).clamp(0., 1.) * frame.part(0.45, 0.25);
            let top = LIST_TOP + frame.lower + below * (1. - frame.shut) - (1. - shown) * 12.;
            div().absolute().top(px(top)).left(px(12.)).right(px(12.)).opacity(opacity).child(card)
        })
    }
}
