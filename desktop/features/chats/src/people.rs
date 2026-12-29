//! Our contacts, to write to one of them, and the ways to more: a new one, or a group.

use std::time::Instant;

use conversation::stay;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::KeyDownEvent;
use gpui::MouseButton;
use gpui::Render;
use gpui::Role;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::Change;
use session::Session;
use settings::kit;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Motion;
use ui::Popup;
use ui::Theme;
use ui::frame_time;
use ui::icon;

use crate::ChatsScreen;
use crate::GroupInfo;
use crate::chat::Id;
use crate::chat::everyone;
use crate::group::tile;
use crate::person::Person;
use crate::pick::Pick;
use crate::pick::Picker;

const WIDE: f32 = 380.;
const HEAD: f32 = 42.;
/// Of the two ways to more, with the space around them.
const MORE: f32 = 72.;

pub struct Directory {
    screen: WeakEntity<ChatsScreen>,
    picker: Entity<Picker>,
    /// Stays while its page leaves.
    person: Option<Entity<Person>>,
    deep:   bool,
    /// 1 when the person is in.
    turn:   Motion,
    focus:  FocusHandle,
    drawn:  Option<Instant>,
}

impl EventEmitter<DismissEvent> for Directory {}

impl Focusable for Directory {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl ChatsScreen {
    pub(crate) fn directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let screen = cx.weak_entity();
        let directory = cx.new(|cx| Directory::new(screen, window, cx));
        let popup = cx.new(|cx| Popup::view(None, directory, window, cx));
        self.new = popup.downgrade();
        self.open(popup, cx);
    }
}

/// What lies on a dialog is told apart by the page's colour.
pub fn sunk(mut theme: Theme) -> Theme {
    theme.card = if theme.card == theme.page { theme.grouped_page } else { theme.page };
    theme
}

/// Moves the keyboard on without leaving `around`.
pub fn next_within(around: &FocusHandle, back: bool, window: &mut Window, cx: &mut App) {
    for _ in 0..200 {
        if back { window.focus_prev(cx) } else { window.focus_next(cx) }
        if around.contains_focused(window, cx) {
            return;
        }
    }
}

impl Directory {
    fn new(screen: WeakEntity<ChatsScreen>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let picker = cx.new(|cx| {
            let mut picker = Picker::new(vec![], "Nothing here yet", window, cx);
            (picker.one, picker.gap) = (true, MORE);
            picker
        });
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| match event {
            Pick::One(who) => {
                let saved = this.is_saved(who, cx);
                this.screen
                    .update(cx, |screen, cx| if saved { screen.go_to_new(who.clone(), cx) } else { screen.write_to(who.clone(), window, cx) })
                    .ok();
            },
            Pick::About(who) => this.show(who.clone(), window, cx),
            Pick::Cancel => cx.emit(DismissEvent),
            Pick::Changed => {},
        })
        .detach();
        cx.subscribe_in(&Session::get(cx).clone(), window, |this, _, change, window, cx| match change {
            Change::Data(tables) if tables.iter().any(|table| table != "partials") => this.read(window, cx),
            Change::Presence { .. } => {
                let people = this.picker.read(cx).list.chats.clone();
                this.list(people, cx);
            },
            _ => {},
        })
        .detach();
        cx.on_focus_lost(window, |this, window, cx| if this.deep { this.focus.focus(window, cx) }).detach();
        let this = Self { screen, picker, person: None, deep: false, turn: Motion::smooth(0., 0.35), focus: cx.focus_handle(), drawn: None };
        this.read(window, cx);
        this
    }

    fn is_saved(&self, who: &Id, cx: &App) -> bool {
        self.picker.read(cx).list.chats.iter().any(|it| it.saved && it.id == *who)
    }

    fn read(&self, window: &Window, cx: &mut Context<Self>) {
        let people = cx.background_spawn(async { everyone() });
        cx.spawn_in(window, async move |this, cx| {
            let people = people.await;
            this.update_in(cx, |this, window, cx| {
                // Blocked or deleted on their page.
                if this.deep && this.person.as_ref().is_some_and(|it| people.iter().all(|person| person.key != it.read(cx).who)) {
                    this.back(window, cx);
                }
                this.list(people, cx);
            })
            .ok();
        })
        .detach();
    }

    fn list(&self, mut people: Vec<crate::chat::Chat>, cx: &mut Context<Self>) {
        let Some(screen) = self.screen.upgrade() else { return };
        for person in &mut people {
            let status = screen.read(cx).status_of(person);
            (person.line, person.here) = (if person.saved { "Notes, links and files for yourself".into() } else { status.text }, status.here);
        }
        self.picker.update(cx, |picker, cx| picker.show(people, cx));
    }

    fn show(&mut self, who: Id, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.picker.read(cx).list.chats.iter().find(|it| it.key == who).map(|it| it.name.clone()).unwrap_or_default();
        let screen = self.screen.clone();
        self.person = Some(cx.new(|cx| Person::new(who, name, (false, true), screen, cx)));
        self.deep = true;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The list is as it was left.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deep = false;
        self.picker.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn all(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let go = |act: fn(&mut ChatsScreen, &mut Window, &mut Context<ChatsScreen>)| {
            let screen = self.screen.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| drop(screen.update(cx, |screen, cx| act(screen, window, cx)))
        };
        let theme = sunk(theme);
        let add = tile("add someone", "Add someone", icon::people::outlined::USER_ADD, theme, window, cx).on_click(go(ChatsScreen::add_someone));
        let group = tile("new group", "New group", icon::people::outlined::USERS, theme, window, cx).on_click(go(|screen, window, cx| screen.gather(None, window, cx)));
        let title = div().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child("New message");
        let more = div().absolute().top(px(HEAD + 36. + 8.)).left(px(6.)).right(px(6.)).flex().gap(px(8.)).child(add).child(group);
        div().size_full().child(div().h(px(HEAD)).px(px(6.)).pt(px(8.)).child(title)).child(self.picker.clone()).child(more)
    }

    fn page(&self, person: &Entity<Person>, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let back = kit::tool("Back to your contacts", icon::morph::outlined::CHEVRON_LEFT, theme, window, cx)
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        div().size_full().flex().flex_col().child(div().h(px(HEAD)).flex().items_center().child(back)).child(div().flex_1().min_h_0().child(person.clone()))
    }
}

impl Render for Directory {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let moving = self.turn.step(self.deep as u8 as f32, frame_time(self.drawn, cx));
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        } else if !self.deep {
            self.person = None;
        }
        let (theme, view) = (Theme::of(window), window.viewport_size());
        let (wide, height) = (WIDE.min(f32::from(view.width) - 40.), (f32::from(view.height) - 60.).min(560.));
        self.picker.update(cx, |picker, _| picker.height = height - HEAD);
        let turn = self.turn.get().clamp(0., 1.);
        let page = |left: f32, shown: f32| div().absolute().top_0().left(px(left * wide)).w(px(wide)).h_full().opacity(shown);
        let all = (turn < 1.).then(|| page(turn * -0.3, 1. - turn).child(self.all(theme, window, cx)));
        let person = self.person.clone().map(|person| page(1. - turn, turn).child(self.page(&person, theme, window, cx)));
        div()
            .id("directory")
            .role(Role::Dialog)
            .aria_label("New message")
            .track_focus(&self.focus)
            .relative()
            .w(px(wide))
            .h(px(height))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, stay)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| next_within(&this.focus, false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| next_within(&this.focus, true, window, cx)))
            .on_action(cx.listener(|this, _: &GroupInfo, window, cx| match this.picker.read(cx).list.selected.clone() {
                _ if this.deep => this.back(window, cx),
                Some(who) if !this.is_saved(&who, cx) => this.show(who, window, cx),
                _ => {},
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.deep && event.keystroke.key == "escape" {
                    this.back(window, cx);
                    cx.stop_propagation();
                }
            }))
            .children(all)
            .children(person)
    }
}
