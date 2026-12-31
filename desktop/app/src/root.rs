//! The main window's root view.

use std::time::Duration;

use chats::ChatsScreen;
use gpui::Context;
use gpui::Entity;
use gpui::Global;
use gpui::Render;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use link::HandOver;
use link::LinkScreen;
use link::Linked;
use link::Look;
use link::Removed;
use notices::Notices;
use session::ConnectionState;
use session::Left;
use session::Session;
use ui::Theme;

/// Looking something up in another window isn't leaving.
const AWAY: Duration = Duration::from_secs(60);
/// Nor is reading something long.
const UNTOUCHED: Duration = Duration::from_secs(120);
const BACK: Duration = Duration::from_secs(2);

/// A link that opened the app. It waits until there are chats to open it in.
pub struct Followed(pub Option<String>);

impl Global for Followed {}

pub struct Root {
    link:  Option<Entity<LinkScreen>>,
    chats: Option<Entity<ChatsScreen>>,
    /// Nothing else is shown with it.
    gone:  Option<Entity<Removed>>,
    /// The chats are looked at although this computer is off the account.
    past:  bool,
    /// Until we count as away, or are back.
    away:  Option<Task<()>>,
    /// The color of the title bar.
    #[cfg(windows)]
    painted: Option<gpui::Rgba>,
}

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        cx.observe_in(&Session::get(cx).clone(), window, Self::follow).detach();
        cx.observe_window_activation(window, |root, window, cx| {
            root.used(window, cx);
            root.look(window, cx);
        })
        .detach();
        cx.observe_in(&Notices::get(cx).clone(), window, |root, _, window, cx| root.go(window, cx)).detach();
        cx.observe_global_in::<Followed>(window, Self::go).detach();
        cx.on_release(|_, cx| {
            Notices::get(cx).clone().update(cx, |notices, _| notices.look(false, None));
            Session::in_use(false, cx);
        })
        .detach();
        let mut root = Self { link: None, chats: None, gone: None, past: false, away: None, #[cfg(windows)] painted: None };
        root.follow(Session::get(cx).clone(), window, cx);
        root
    }

    fn follow(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        if self.gone.is_none() && !self.past {
            self.gone = match session.read(cx) {
                Session::Failed(reason) => {
                    let reason = reason.clone();
                    Some(cx.new(|cx| Removed::broken(reason, window, cx)))
                },
                Session::Running(ConnectionState::Removed) => Removed::check(window, cx).or_else(|| {
                    Some(cx.new(|cx| Removed::broken("This device is no longer on the account.".into(), window, cx)))
                }),
                _ => None,
            };
            if let Some(gone) = &self.gone {
                // Discard the old composer, dialogs and pending device approvals immediately.
                self.chats = None;
                self.link = None;
                cx.subscribe_in(gone, window, |root, _, _: &Look, window, cx| {
                    (root.gone, root.past) = (None, true);
                    root.follow(Session::get(cx).clone(), window, cx);
                    root.look(window, cx);
                    cx.notify();
                })
                .detach();
            }
        }
        if self.gone.is_some() || self.link.is_some() || !matches!(session.read(cx), Session::Running(_)) {
            return cx.notify();
        }
        if self.chats.is_none() {
            self.used(window, cx);
        }
        if Session::has_account() {
            if self.chats.is_none() {
                self.chats = Some(cx.new(|cx| ChatsScreen::new(None, window, cx)));
                self.watch(window, cx);
            }
        } else {
            self.chats = None;
            let link = cx.new(|cx| LinkScreen::new(window, cx));
            cx.subscribe_in(&link, window, |root, _, event: &HandOver, window, cx| {
                let HandOver(account, chats) = event;
                let arrival = Some((account.clone(), chats.clone()));
                root.chats = Some(cx.new(|cx| ChatsScreen::new(arrival, window, cx)));
                root.watch(window, cx);
                cx.notify();
            })
            .detach();
            cx.subscribe_in(&link, window, |root, _, event: &Linked, window, cx| {
                root.link = None;
                root.follow(Session::get(cx).clone(), window, cx);
                if let Some(chats) = root.chats.as_ref().filter(|_| event.phrase) {
                    chats.update(cx, |chats, cx| chats.open_phrase(true, window, cx));
                }
                root.go(window, cx);
            })
            .detach();
            self.link = Some(link);
        }
        cx.notify();
    }

    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chats) = &self.chats {
            cx.observe_in(chats, window, |root, _, window, cx| {
                root.look(window, cx);
                root.go(window, cx);
            })
            .detach();
        }
        self.go(window, cx);
    }

    fn used(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            self.away = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(AWAY).await;
                cx.update(|cx| Session::in_use(false, cx));
            }));
            return;
        }
        let left = platform::untouched() >= UNTOUCHED;
        Left::set(left, cx);
        Session::in_use(!left, cx);
        self.away = Some(cx.spawn_in(window, async move |root, cx| {
            loop {
                let still = platform::untouched();
                let left = still >= UNTOUCHED;
                let told = root.update_in(cx, |root, window, cx| {
                    if Left::is(cx) != left {
                        Left::set(left, cx);
                        Session::in_use(!left, cx);
                        root.look(window, cx);
                    }
                });
                if told.is_err() { return }
                cx.background_executor().timer(if left { BACK } else { UNTOUCHED - still }).await;
            }
        }));
    }

    fn look(&self, window: &Window, cx: &mut Context<Self>) {
        let open = self.chats.as_ref().filter(|_| self.gone.is_none()).and_then(|chats| chats.read(cx).open_chat(cx).cloned());
        Notices::get(cx).clone().update(cx, |notices, cx| notices.look(window.is_window_active() && !Left::is(cx), open));
    }

    /// To the chat of the notice that was clicked, or the link that was.
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chats) = &self.chats else { return };
        if let Some(id) = Notices::get(cx).clone().update(cx, |notices, _| notices.clicked.take()) {
            window.activate_window();
            chats.update(cx, |chats, cx| chats.go_to(id, cx));
        }
        // Someone may be in the middle of something, such as a recovery phrase.
        if self.link.is_none()
            && chats.read(cx).is_free()
            && cx.try_global::<Followed>().is_some_and(|it| it.0.is_some())
            && let Some(link) = cx.global_mut::<Followed>().0.take()
        {
            window.activate_window();
            chats.update(cx, |chats, cx| chats.open_link(link, window, cx));
        }
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        #[cfg(windows)]
        if self.painted.replace(theme.card) != Some(theme.card) {
            let hex = |color: gpui::Rgba| u32::from(color) >> 8;
            platform::paint_frame(hex(theme.card), hex(theme.text), hex(theme.divider));
        }
        let page = div().size_full().bg(theme.grouped_page).text_color(theme.text);
        if self.gone.is_some() {
            return page.children(self.gone.clone());
        }
        page.relative().children(self.link.clone()).children(self.chats.clone())
    }
}
