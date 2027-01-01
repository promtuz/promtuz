//! The page about one person: beside a chat, or in the list of contacts.

use conversation::Answer;
use conversation::has_shared;
use gpui::App;
use gpui::Context;
use gpui::Div;
use gpui::FontWeight;
use gpui::Render;
use gpui::ScrollHandle;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use pz::api::messaging;
use pz::api::profile;
use pz::people::requests::block_message_request;
use pz::people::requests::blocked_people;
use pz::people::requests::unblock;
use session::Change;
use session::Session;
use settings::kit;
use ui::Choice;
use ui::Cue;
use ui::Motion;
use ui::Theme;
use ui::avatar;
use ui::clip;
use ui::glide;
use ui::icon;
use ui::play;
use ui::scrollbar;

use crate::ChatsScreen;
use crate::Find;
use crate::chat::Id;
use crate::group::PHOTO;
use crate::group::card;
use crate::group::line;
use crate::group::shared_line;
use crate::group::tile;
use crate::people::sunk;

struct About {
    /// What they call themselves.
    own:      String,
    nickname: String,
    bio:      String,
    contact:  bool,
    /// We compared keys with them.
    checked:  bool,
    blocked:  bool,
    /// Whether photos or files were sent in the chat it is beside.
    shared:   bool,
}

type Act = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;

pub struct Person {
    pub who: Id,
    /// Where it was opened, until more is known.
    name:    SharedString,
    about:   Option<About>,
    screen:  WeakEntity<ChatsScreen>,
    /// The chat with them, if this is beside it.
    beside:  Option<Id>,
    /// On a dialog, not beside a chat.
    sunk:    bool,
    scroll:  ScrollHandle,
    /// The last one only: an older one would bring back what is gone.
    reading: Task<()>,
}

/// Blocks.
fn read(who: Id, beside: Option<Id>) -> Option<About> {
    let it = profile::person_profile(who.clone()).ok()?;
    let contact = messaging::get_contacts().iter().any(|contact| contact.ipk == who);
    let blocked = blocked_people().iter().any(|person| person.ipk == who);
    Some(About { own: it.name, nickname: it.nickname, bio: it.bio, checked: it.checked, contact, blocked, shared: beside.is_some_and(|chat| has_shared(&chat)) })
}

impl Person {
    pub fn new(who: Id, name: SharedString, (beside, sunk): (Option<Id>, bool), screen: WeakEntity<ChatsScreen>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| match change {
            Change::Data(tables) if tables.iter().any(|table| table != "partials") => this.read(cx),
            Change::Presence { person, .. } if *person == this.who => cx.notify(),
            _ => {},
        })
        .detach();
        let mut this = Self { who, name, about: None, screen, beside, sunk, scroll: ScrollHandle::new(), reading: Task::ready(()) };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let (who, beside) = (self.who.clone(), self.beside.clone());
        let about = cx.background_spawn(async move { read(who, beside) });
        self.reading = cx.spawn(async move |this, cx| {
            let about = about.await;
            this.update(cx, |this, cx| {
                this.about = about;
                cx.notify();
            })
            .ok();
        });
    }

    fn name(&self) -> SharedString {
        let known = self.about.iter().flat_map(|about| [&about.nickname, &about.own]).find(|name| !name.is_empty());
        known.map_or(self.name.clone(), |name| name.clone().into())
    }

    fn act(&self, act: impl Fn(&mut ChatsScreen, Id, &mut Window, &mut Context<ChatsScreen>) + 'static) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        let (screen, who) = (self.screen.clone(), self.who.clone());
        move |_, window, cx| drop(screen.update(cx, |screen, cx| act(screen, who.clone(), window, cx)))
    }

    fn block(&self, contact: bool, window: &mut Window, cx: &mut App) {
        let (who, name) = (self.who.clone(), self.name());
        let gone = if contact { " leaves your contacts and your chat with them is deleted from this device. They" } else { "" };
        let text = format!("{name}{gone} can't write to you or ask to. Groups you share aren't affected.");
        self.screen.update(cx, |screen, cx| {
            let block = ChatsScreen::sure("Block", block_message_request(who), cx);
            screen.dialog("Block this person?", text, vec![Choice::new("Cancel", |_, _| ()), block], window, cx);
        })
        .ok();
    }

    /// What can be done at once, below their name.
    fn tiles(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let screen = self.screen.upgrade()?;
        let chat = screen.read(cx).chat_with(&self.who);
        let shut = chat.as_ref().is_some_and(|(chat, shut)| *shut || chat.request);
        let mut tiles = vec![];
        if self.beside.is_none() && self.about.as_ref().is_some_and(|about| !about.blocked) {
            let write = self.act(|screen, who, window, cx| screen.write_to(who, window, cx));
            tiles.push(tile("write to them", "Message", kit::symbol(icon::chat::outlined::MESSAGE_TEXT, 20., theme.text), theme, window, cx).on_click(write));
        }
        if let Some((chat, _)) = chat.filter(|_| !shut) {
            let mark = play(clip::MUTE, Cue::While(chat.muted), 20., theme.text);
            let label = if chat.muted { "Unmute" } else { "Mute" };
            let mute = self.act(move |screen, _, window, cx| {
                let (id, muted) = (chat.id.clone(), !chat.muted);
                screen.run(async move { messaging::set_conversation_muted(id, muted) }, window, cx);
            });
            tiles.push(tile("mute them", label, mark, theme, window, cx).on_click(mute));
        }
        if self.beside.is_some() && !shut {
            let find = self.act(|screen, _, window, cx| screen.find_here(&Find, window, cx));
            tiles.push(tile("search with them", "Search", kit::symbol(icon::actions::outlined::SEARCH, 20., theme.text), theme, window, cx).on_click(find));
        }
        (!tiles.is_empty()).then(|| div().mt(px(14.)).flex().gap(px(8.)).children(tiles))
    }

    fn cards(&self, about: &About, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<Div> {
        let chat = self.screen.upgrade().and_then(|screen| screen.read(cx).chat_with(&self.who));
        let shut = chat.as_ref().is_some_and(|(_, shut)| *shut);
        let request = chat.as_ref().is_some_and(|(chat, _)| chat.request);
        let mut said = vec![];
        let told = |label: &'static str, text: String| {
            let label = div().text_size(px(12.)).line_height(px(16.)).text_color(theme.muted).child(label);
            div().relative().px(px(12.)).py(px(8.)).child(label).child(div().child(text)).into_any_element()
        };
        if !about.bio.is_empty() {
            said.push(told("About", about.bio.clone()));
        }
        if !about.nickname.is_empty() && !about.own.is_empty() && about.own != about.nickname {
            said.push(told("Their own name", about.own.clone()));
        }
        if about.contact && !shut {
            let label = if about.nickname.is_empty() { "Give them a nickname" } else { "Change the nickname" };
            let ask = self.act(|screen, who, window, cx| screen.ask_nickname(who, window, cx));
            said.push(
                line(label, theme.text, theme, window, cx)
                    .child(div().relative().flex_1().child(label))
                    .child(kit::symbol(icon::actions::outlined::EDIT, 16., theme.muted))
                    .on_click(ask)
                    .into_any_element(),
            );
        }
        if about.contact && !shut {
            let (name, checked) = (self.name(), about.checked);
            let (label, path, color) = match checked {
                true => ("Keys compared", icon::actions::outlined::CHECK, theme.success),
                false => ("Compare keys", icon::privacy::outlined::KEY_PICTURE, theme.muted),
            };
            let compare = self.act(move |screen, who, window, cx| screen.compare(who, name.clone(), checked, window, cx));
            said.push(
                line(label, theme.text, theme, window, cx)
                    .child(div().relative().flex_1().child(label))
                    .child(kit::symbol(path, 16., color))
                    .on_click(compare)
                    .into_any_element(),
            );
        }
        let mut acts = vec![];
        let mut row = |label: &'static str, color, act: Act, window: &mut Window, cx: &mut Context<Self>| {
            acts.push(line(label, color, theme, window, cx).child(div().relative().child(label)).on_click(act).into_any_element());
        };
        let of = chat.as_ref().map(|(chat, _)| chat.id.clone());
        if let Some(id) = of.clone().filter(|_| request) {
            for (label, answer) in [("Accept", Answer::Accept), ("Delete request", Answer::Delete), ("Block", Answer::Block)] {
                let id = id.clone();
                let color = if answer == Answer::Accept { theme.text } else { theme.danger };
                row(label, color, Box::new(self.act(move |screen, _, window, cx| screen.answer(id.clone(), answer, window, cx))), window, cx);
            }
        } else if shut {
            // Not without its code.
        } else if about.blocked {
            let act = self.act(|screen, who, window, cx| screen.run(async move { unblock(who) }, window, cx));
            row("Unblock", theme.text, Box::new(act), window, cx);
        } else {
            let (contact, this) = (about.contact, cx.weak_entity());
            row("Block", theme.danger, Box::new(move |_, window, cx| {
                if let Some(this) = this.upgrade() {
                    this.update(cx, |this, cx| this.block(contact, window, cx));
                }
            }), window, cx);
            if let Some(id) = of.filter(|_| contact) {
                let delete = self.act(move |screen, _, window, cx| screen.ask_about(id.clone(), ChatsScreen::ask_delete, window, cx));
                row("Delete contact", theme.danger, Box::new(delete), window, cx);
            }
        }
        let shared = about.shared.then(|| {
            shared_line(theme, window, cx).on_click(self.act(|screen, _, window, cx| screen.see_shared(window, cx))).into_any_element()
        });
        [shared.into_iter().collect(), said, acts].into_iter().filter(|rows| !rows.is_empty()).map(|rows| div().mt(px(14.)).child(card(theme, rows))).collect()
    }
}

impl Render for Person {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (theme, name) = (if self.sunk { sunk(theme) } else { theme }, self.name());
        let status = self.screen.upgrade().map(|screen| screen.read(cx).status_of_person(&self.who)).unwrap_or_default();
        let (under, color) = match &self.about {
            Some(about) if about.blocked => ("You blocked them".into(), theme.danger),
            Some(about) if !about.contact => ("Not in your contacts".into(), theme.muted),
            _ => (status.text, if status.here { theme.accent } else { theme.muted }),
        };
        let head = div()
            .flex()
            .flex_col()
            .items_center()
            .child(avatar(&name, &self.who, px(PHOTO)))
            .child(div().mt(px(10.)).max_w_full().truncate().text_size(px(18.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(name))
            .child(div().h(px(20.)).text_size(px(13.)).text_color(color).child(under));
        let come = glide(&format!("about {}", cx.entity_id()), self.about.is_some() as u8 as f32, Motion::smooth, 0.2, window, cx);
        let tiles = self.tiles(theme, window, cx);
        let new = self.about.as_ref().is_some_and(|about| !about.contact && !about.blocked)
            && self.screen.upgrade().is_some_and(|screen| screen.read(cx).chat_with(&self.who).is_none());
        let note = new.then(|| {
            div().mt(px(8.)).text_center().text_size(px(12.)).line_height(px(16.)).text_color(theme.muted).child("Your first message reaches them as a request.")
        });
        let cards = self.about.as_ref().map(|about| self.cards(about, theme, window, cx)).unwrap_or_default();
        let content = div().px(px(14.)).pb(px(16.)).child(head).child(div().opacity(come.clamp(0., 1.)).children(tiles).children(note).children(cards))
            .children(self.beside.as_ref().and_then(|chat| kit::known_as("Chat ID", chat, theme, window, cx)))
            .children(kit::known_as("Person ID", &self.who, theme, window, cx));
        div()
            .relative()
            .size_full()
            .child(div().id("person").size_full().overflow_y_scroll().track_scroll(&self.scroll).child(content))
            .child(div().absolute().top_0().bottom_0().w_full().child(scrollbar("person bar", &self.scroll, window, cx)))
    }
}
