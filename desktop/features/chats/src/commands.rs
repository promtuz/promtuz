//! What the keyboard and the menu bar can do here, and the page that lists the shortcuts.

use conversation::Save;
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
use gpui::InteractiveElement;
use gpui::IntoElement;
use gpui::Keystroke;
use gpui::Modifiers;
use gpui::ParentElement;
use gpui::Render;
use gpui::Role;
use gpui::ScrollHandle;
use gpui::SharedString;
use gpui::StatefulInteractiveElement;
use gpui::Styled;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui::point;
use gpui::prelude::FluentBuilder;
use gpui::px;
use session::kept::SEND_WITH;
use ui::FieldEvent;
use ui::Motion;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::caps;
use ui::field;
use ui::glide;
use ui::keys_of;
use ui::scrollbar;
use ui::shortcut;
use ui::surface;

use crate::ChatsScreen;
use crate::chat::Id;

actions!(chats, [Find, FindAll, OpenSettings, NewChat, AddSomeone, NewGroup, NextChat, PreviousChat, GroupInfo, Attach, MessageBefore, MessageAfter, Shortcuts]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        shortcut("secondary-f", Find, cx),
        shortcut("secondary-shift-f", FindAll, cx),
        shortcut("secondary-,", OpenSettings, cx),
        shortcut("secondary-n", NewChat, cx),
        shortcut("secondary-shift-n", NewGroup, cx),
        shortcut("secondary-shift-a", AddSomeone, cx),
        shortcut("ctrl-tab", NextChat, cx),
        shortcut("ctrl-shift-tab", PreviousChat, cx),
        shortcut("secondary-i", GroupInfo, cx),
        shortcut("secondary-o", Attach, cx),
        shortcut("secondary-s", Save, cx),
        shortcut("alt-up", MessageBefore, cx),
        shortcut("alt-down", MessageAfter, cx),
        shortcut("secondary-/", Shortcuts, cx),
    ]);
}

/// By the name of an action, or the key itself where no action stands behind it.
type Line = (&'static str, &'static str);

const GROUPS: [(&str, &[Line]); 4] = [
    ("Chats", &[
        ("New message", "chats::NewChat"),
        ("Add someone", "chats::AddSomeone"),
        ("New group", "chats::NewGroup"),
        ("Search all chats", "chats::FindAll"),
        ("Next chat", "chats::NextChat"),
        ("Previous chat", "chats::PreviousChat"),
        ("Close the chat", "escape"),
    ]),
    ("In a chat", &[
        ("Search this chat", "chats::Find"),
        ("About the chat", "chats::GroupInfo"),
        ("Attach files", "chats::Attach"),
        ("Reply to the last message", "shift-up"),
        ("Edit your last message", "up"),
        ("Actions for a message", "chats::MessageBefore"),
        ("Select a message", "secondary-click"),
        ("Scroll back", "pageup"),
        ("Scroll on", "pagedown"),
    ]),
    ("Writing", &[
        ("Send", "enter"),
        ("New line", "shift-enter"),
        ("Undo", "text_field::Undo"),
        ("Redo", "text_field::Redo"),
    ]),
    ("Promtuz", &[
        ("Settings", "chats::OpenSettings"),
        ("Save a photo or video", "conversation::Save"),
        ("Full screen", "promtuz::FullScreen"),
        ("Close the window", "promtuz::CloseWindow"),
        ("Quit", "promtuz::Quit"),
        ("This list", "chats::Shortcuts"),
    ]),
];

const LINE: f32 = 32.;
const HEAD: f32 = 38.;

fn keystroke(keys: &'static str, cx: &App) -> Option<Keystroke> {
    if keys.contains("::") {
        return keys_of(keys, cx);
    }
    let bare = keys.strip_prefix("secondary-");
    let mut stroke = Keystroke::parse(bare.unwrap_or(keys)).ok()?;
    if bare.is_some() {
        stroke.modifiers |= Modifiers::secondary_key(cx);
    }
    Some(stroke)
}

impl ChatsScreen {
    /// Only what can be done now, so that the menu bar greys out the rest.
    pub(crate) fn commands<E: InteractiveElement + FluentBuilder>(&self, page: E, cx: &mut Context<Self>) -> E {
        let known = self.account.is_some();
        let free = known && self.popups.iter().all(|popup| popup.read(cx).closing);
        let here = free && self.settings.is_none();
        let writes = self.chat.as_ref().is_some_and(|chat| chat.read(cx).field().is_some());
        let menu = self.chat.as_ref().is_some_and(|chat| free || chat.read(cx).has_menu(cx));
        page.on_action(cx.listener(Self::open_settings))
            .when(known, |page| page.on_action(cx.listener(Self::toggle_guide)))
            .when(free, |page| page.on_action(cx.listener(Self::find_here)))
            .when(here, |page| {
                page.on_action(cx.listener(|this, _: &FindAll, window, cx| this.search_all(window, cx)))
                    .on_action(cx.listener(|this, _: &NewChat, window, cx| this.directory(window, cx)))
                    .on_action(cx.listener(|this, _: &AddSomeone, window, cx| this.add_someone(window, cx)))
                    .on_action(cx.listener(|this, _: &NewGroup, window, cx| this.gather(None, window, cx)))
                    .on_action(cx.listener(|this, _: &NextChat, window, cx| this.go_by(1, window, cx)))
                    .on_action(cx.listener(|this, _: &PreviousChat, window, cx| this.go_by(-1, window, cx)))
            })
            .when(menu && known && self.settings.is_none() && !self.group.covers, |page| {
                page.on_action(cx.listener(|this, _: &MessageBefore, window, cx| this.step_menu(true, window, cx)))
                    .on_action(cx.listener(|this, _: &MessageAfter, window, cx| this.step_menu(false, window, cx)))
            })
            .when(here && self.group.is_there(), |page| page.on_action(cx.listener(|this, _: &GroupInfo, window, cx| this.toggle_group(window, cx))))
            .when(here && writes && !self.group.covers, |page| {
                page.on_action(cx.listener(|this, _: &Attach, window, cx| {
                    if let Some(chat) = &this.chat {
                        chat.update(cx, |chat, cx| chat.choose_files(false, window, cx));
                    }
                }))
            })
    }

    fn step_menu(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = &self.chat {
            chat.update(cx, |chat, cx| chat.step_menu(up, window, cx));
        }
    }

    fn go_by(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        // A code is only asked for a chat chosen on purpose.
        let shut = |id: &Id| !self.private.allows(id) && self.list.chats.iter().any(|chat| chat.id == *id && chat.locked);
        if let Some(id) = (1..).map_while(|n| self.list.go(by * n)).find(|id| !shut(id)) {
            self.select(id, window, cx);
            self.write(window, cx);
        }
    }

    pub(crate) fn toggle_guide(&mut self, _: &Shortcuts, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.guide.upgrade().is_some_and(|guide| !guide.read(cx).closing);
        self.close_popup(window, cx);
        if !open {
            let guide = cx.new(|cx| Guide::new(window, cx));
            let popup = cx.new(|cx| Popup::view(None, guide, window, cx));
            self.guide = popup.downgrade();
            self.open(popup, cx);
        }
    }
}

struct Guide {
    field:  Entity<TextField>,
    scroll: ScrollHandle,
}

impl EventEmitter<DismissEvent> for Guide {}

impl Focusable for Guide {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Guide {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new("Search shortcuts", 64, window, cx));
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&field, |_, field, event, cx| match event {
            FieldEvent::Cancel if field.read(cx).text().is_empty() => cx.emit(DismissEvent),
            FieldEvent::Cancel => field.update(cx, |field, cx| field.set_text(SharedString::default(), cx)),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        Self { field, scroll: ScrollHandle::new() }
    }

    fn glide(&self, by: f32, cx: &mut Context<Self>) {
        let at = f32::from(self.scroll.offset().y) + by;
        self.scroll.set_offset(point(px(0.), px(at.clamp(-f32::from(self.scroll.max_offset().y), 0.))));
        cx.notify();
    }

    /// A group with the lines that match, and how tall it is.
    fn group(&self, (title, lines): (&'static str, &[Line]), query: &str, theme: Theme, window: &mut Window, cx: &mut App) -> (Div, f32) {
        let whole = title.to_lowercase().contains(query);
        let mut tall = 0.;
        let mut rows = vec![];
        for &(label, keys) in lines {
            let keys = match keys {
                "enter" if SEND_WITH.is_on() => "secondary-enter",
                "shift-enter" if SEND_WITH.is_on() => "enter",
                keys => keys,
            };
            let Some(stroke) = keystroke(keys, cx) else { continue };
            let said = caps(&stroke, true).join(" ");
            let on = whole || label.to_lowercase().contains(query) || said.to_lowercase().contains(query);
            let shown = glide(label, on as u8 as f32, Motion::smooth, 0.25, window, cx).clamp(0., 1.);
            tall += LINE * shown;
            if shown <= 0. {
                continue;
            }
            let (fill, edge) = (theme.card_high, theme.divider);
            let cap = |key: SharedString| {
                div()
                    .relative()
                    .min_w(px(22.))
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.5))
                    .child(surface(7., move |_, _| (fill, edge)))
                    .child(div().relative().child(key))
            };
            rows.push(
                div()
                    .id(label)
                    .role(Role::ListItem)
                    .aria_label(format!("{label}, {said}"))
                    .h(px(LINE * shown))
                    .opacity(shown)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(div().flex_none().flex().gap(px(3.)).children(caps(&stroke, false).into_iter().map(cap))),
            );
        }
        let head = (tall / LINE).min(1.);
        let title = div().h(px(HEAD * head)).opacity(head).overflow_hidden().flex().items_end().pb(px(4.)).text_size(px(13.))
            .font_weight(FontWeight::MEDIUM).text_color(theme.muted).child(title);
        (div().child(title).children(rows), tall + HEAD * head)
    }
}

impl Render for Guide {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, view) = (Theme::of(window), window.viewport_size());
        let two = f32::from(view.width) >= 720.;
        let wide = if two { 640. } else { (f32::from(view.width) - 44.).min(400.) };
        let query = self.field.read(cx).text().trim().to_lowercase();
        let mut columns: Vec<_> = (0..1 + two as usize).map(|_| (div().flex_1().min_w_0(), 0.)).collect();
        for (i, group) in GROUPS.into_iter().enumerate() {
            let (rows, tall) = self.group(group, &query, theme, window, cx);
            let at = if two { [0, 1, 0, 1][i] } else { 0 };
            let (column, before) = columns.remove(at);
            columns.insert(at, (column.child(rows), before + tall));
        }
        let tall = columns.iter().map(|(_, tall)| *tall).fold(0., f32::max);
        let nothing = (tall < 1.).then(|| div().absolute().top(px(28.)).w_full().text_center().text_color(theme.muted).child("Nothing found"));
        let room = (f32::from(view.height) - 150.).max(120.);
        let bar = scrollbar("guide bar", &self.scroll, window, cx);
        div()
            .id("guide")
            .role(Role::Dialog)
            .aria_label("Keyboard shortcuts")
            .w(px(wide))
            .p(px(8.))
            .on_action(cx.listener(|this, _: &ui::Up, _, cx| this.glide(LINE, cx)))
            .on_action(cx.listener(|this, _: &ui::Down, _, cx| this.glide(-LINE, cx)))
            .child(div().px(px(6.)).text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child("Keyboard shortcuts"))
            .child(field(&self.field, theme, window, cx).mt(px(10.)))
            .child(
                div()
                    .relative()
                    .mt(px(4.))
                    .h(px(tall.max(76.).min(room)))
                    .child(
                        div().id("lines").role(Role::List).size_full().overflow_y_scroll().track_scroll(&self.scroll)
                            .child(div().px(px(6.)).flex().gap(px(32.)).children(columns.into_iter().map(|(column, _)| column))),
                    )
                    .children(nothing)
                    .child(div().absolute().top_0().bottom_0().right(px(-6.)).child(bar)),
            )
    }
}
