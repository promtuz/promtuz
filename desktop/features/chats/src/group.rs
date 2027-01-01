//! The panel beside a chat: who a group is, what they may do and what can be changed, or one person.

mod leave;

use common::proto::mls_wire::GroupChange;
use common::proto::mls_wire::GroupRules;
use conversation::Leaves;
use conversation::Shared;
use conversation::has_shared;
use gpui::AnyElement;
use gpui::ClickEvent;
use gpui::MouseDownEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::ScrollHandle;
use gpui::Stateful;
use pz::api::messaging;
use pz::api::messaging::ConversationRecord;
use pz::api::messaging::GroupRulesRecord;
use pz::api::messaging::MemberRecord;
use pz::api::profile;
use pz::platform::CoreError;
use settings::kit;
use ui::Answer;
use ui::Ask;
use ui::Choice;
use ui::Cue;
use ui::clip;
use ui::field;
use ui::focus;
use ui::focused;
use ui::play;
use ui::segments;

use super::*;
use crate::gather::NAME;
use crate::person::Person;

pub(super) const PANEL: f32 = 300.;
const BAR: f32 = 48.;
pub(crate) const PHOTO: f32 = 88.;
const MEMBER: f32 = 50.;
const TOP: f32 = 264.;
const AROUND: usize = 4;
const SHARED: &str = "Photos and files";
/// Of the members, before the rest is asked for.
const FEW: usize = 8;

pub struct Info {
    chat:    ConversationRecord,
    /// Those in it now, the owners first.
    members: Vec<MemberRecord>,
    waiting: Vec<GroupChange>,
    photo:   bool,
    /// Whether photos or files were sent in it.
    shared:  bool,
}

pub struct Group {
    /// The open chat, if it is a group.
    pub id:   Option<Id>,
    /// Who the open chat is with, if it isn't.
    with:     Option<Id>,
    /// Stays while the panel leaves.
    info:     Option<Info>,
    /// When people last joined through here.
    pub added: Option<Instant>,
    /// Also for the next group.
    pub open: bool,
    /// 1 when the panel is in.
    pub shown: Motion,
    /// What was sent, the person, or else the permissions, is over the group or the person.
    deep:     bool,
    /// 1 when that is in.
    turn:     Motion,
    person:   Option<Entity<Person>>,
    shared:   Option<Entity<Shared>>,
    /// The person without the group below.
    lone:     bool,
    all:      bool,
    /// Looks for one of the members. Stays while it leaves.
    find:     Option<Entity<TextField>>,
    finding:  bool,
    scroll:   ScrollHandle,
    /// Whether the chat is under it.
    pub covers: bool,
    /// The last one only: an older one would bring back what is gone.
    reading:  Task<()>,
}

/// Blocks.
fn read(id: Id) -> Option<Info> {
    let chat = messaging::get_conversation(id.clone()).ok()??;
    let mut members = messaging::conversation_members(id.clone()).ok()?;
    members.retain(|member| member.active);
    members.sort_by_cached_key(|member| (std::cmp::Reverse(member.role), member.name.to_lowercase()));
    let photo = profile::group_picture(id.clone()).ok()?.is_some();
    Some(Info { chat, members, waiting: messaging::waiting_group_changes(id.clone()).ok()?, photo, shared: has_shared(&id) })
}

async fn carry(chat: Id, change: GroupChange) -> Result<(), CoreError> {
    match change {
        GroupChange::Remove { who } => messaging::remove_group_member(chat, who.0.to_vec()).await,
        GroupChange::Role { who, role } => messaging::set_group_role(chat, who.0.to_vec(), role).await,
        GroupChange::Rules(GroupRules { members_add, members_edit, members_send, admins_appoint }) => {
            messaging::set_group_rules(chat, GroupRulesRecord { members_add, members_edit, members_send, admins_appoint }).await
        },
        _ => return Ok(()),
    }
    .map(|_| ())
}

impl Info {
    fn rules(&self) -> Option<GroupRules> {
        let rules = self.chat.rules.as_ref()?;
        let GroupRulesRecord { members_add, members_edit, members_send, admins_appoint } = *rules;
        Some(GroupRules { members_add, members_edit, members_send, admins_appoint })
    }

    fn new_rules(&self) -> Option<GroupRules> {
        self.waiting.iter().find_map(|change| if let GroupChange::Rules(rules) = change { Some(*rules) } else { None })
    }

    /// What is asked for about one of them.
    fn wish(&self, who: &[u8]) -> Option<&GroupChange> {
        self.waiting.iter().find(|change| match change {
            GroupChange::Remove { who: it } | GroupChange::Role { who: it, .. } => it.0 == who,
            _ => false,
        })
    }

    /// Whether we can take them out, which any other change of them needs as well.
    fn removes(&self, member: &MemberRecord) -> bool {
        let ours = self.chat.role;
        self.chat.rules.is_some() && self.wish(&member.ipk).is_none() && ours > 0 && (member.role < 2 || ours == 2)
    }

    fn joining(&self) -> Vec<Id> {
        let adds = self.waiting.iter().filter_map(|change| if let GroupChange::Add { who } = change { Some(who) } else { None });
        let mut who: Vec<Id> = adds.flatten().map(|who| who.0.to_vec()).filter(|who| self.members.iter().all(|it| it.ipk != *who)).collect();
        who.sort();
        who.dedup();
        who
    }
}

impl Group {
    pub fn new() -> Self {
        Self {
            id: None,
            with: None,
            info: None,
            added: None,
            open: false,
            shown: Motion::smooth(0., 0.35),
            deep: false,
            turn: Motion::smooth(0., 0.35),
            person: None,
            shared: None,
            lone: false,
            all: false,
            find: None,
            finding: false,
            scroll: ScrollHandle::new(),
            covers: false,
            reading: Task::ready(()),
        }
    }

    pub fn everyone(&self) -> Vec<Id> {
        let Some(info) = &self.info else { return vec![] };
        info.members.iter().map(|member| member.ipk.clone()).chain(info.joining()).collect()
    }

    /// Whether there is something to tell about the open chat.
    pub fn is_there(&self) -> bool {
        self.id.is_some() || self.with.is_some()
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let moving = self.shown.step((self.open && self.is_there()) as u8 as f32, dt) | self.turn.step(self.deep as u8 as f32, dt);
        // It would go on reading.
        self.shared.take_if(|_| !moving && !self.deep);
        moving
    }

    /// What is looked for among the members, if anything is.
    fn query(&self, cx: &App) -> String {
        let field = self.find.as_ref().filter(|_| self.finding);
        field.map_or(String::new(), |field| field.read(cx).text().trim().to_lowercase())
    }

    fn finds(&self, name: &str, cx: &App) -> bool {
        name.to_lowercase().contains(&self.query(cx))
    }

    /// The group itself, or the permissions over it.
    fn show_group(&mut self, deep: bool) {
        (self.deep, self.lone) = (deep, false);
        if deep {
            (self.person, self.shared) = (None, None);
        }
    }
}

/// Whether the panel fits beside a chat.
pub(super) fn fits(room: f32) -> bool {
    room - PANEL >= 320.
}

fn first(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or("someone")
}

impl ChatsScreen {
    /// The chat that was just opened, or none.
    pub(crate) fn follow_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.list.current().filter(|chat| !chat.saved && (!chat.locked || self.private.allows(&chat.id)));
        let id = chat.filter(|chat| chat.is_group()).map(|chat| chat.id.clone());
        let with = chat.filter(|chat| !chat.is_group()).map(|chat| (chat.key.clone(), chat.name.clone()));
        if self.popups.is_empty() && self.group.covers != self.covered(window) {
            self.group.covers = !self.group.covers;
            self.settle(window, cx);
        }
        if self.group.id == id && self.group.with.as_ref() == with.as_ref().map(|(who, _)| who) {
            return;
        }
        self.group.open &= !self.covers(window);
        self.group.shared = None;
        self.group.deep = false;
        self.group.turn.jump(0.);
        if id.is_some() {
            (self.group.info, self.group.added) = (None, None);
            (self.group.all, self.group.finding) = (false, false);
            self.group.show_group(false);
            self.group.scroll.set_offset(Point::default());
        }
        self.group.id = id;
        self.group.with = with.as_ref().map(|(who, _)| who.clone());
        if let Some((who, name)) = with {
            self.group.person = Some(self.person(who, name, cx));
            self.group.lone = true;
        }
        self.read_group(cx);
    }

    pub(crate) fn read_group(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.group.id.clone() else { return };
        let info = cx.background_spawn(async move { read(id) });
        self.group.reading = cx.spawn(async move |this, cx| {
            let info = info.await;
            this.update(cx, |this, cx| {
                this.group.deep &= this.group.shared.is_some() || this.group.person.is_some() || info.as_ref().is_some_and(|info| info.chat.can_manage && info.chat.rules.is_some());
                this.group.info = info;
                cx.notify();
            })
            .ok();
        });
    }

    pub(crate) fn toggle_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.group.lone && self.group.id.is_some() {
            // From one of them to all.
            self.group.turn.jump(self.group.open as u8 as f32);
            self.group.show_group(false);
            self.group.open = true;
            return cx.notify();
        }
        self.group.open = !self.group.open;
        self.group.deep = false;
        if !self.group.open {
            self.settle(window, cx);
        }
        cx.notify();
    }

    fn person(&self, who: Id, name: SharedString, cx: &mut Context<Self>) -> Entity<Person> {
        let beside = self.list.selected.clone().filter(|_| self.group.with.as_ref() == Some(&who));
        let screen = cx.weak_entity();
        cx.new(|cx| Person::new(who, name, (beside, false), screen, cx))
    }

    /// Over the group if that is open, and else alone.
    pub(crate) fn see_person(&mut self, who: Id, name: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if self.account.as_ref().is_some_and(|account| account.key == who) {
            return;
        }
        self.group.lone |= !self.group.open;
        self.group.shared = None;
        self.group.person = Some(self.person(who, name, cx));
        (self.group.open, self.group.deep) = (true, true);
        self.settle(window, cx);
        cx.notify();
    }

    /// Leaves the permissions or the person, or the panel. `false` when it isn't open.
    pub(crate) fn leave_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let on = self.group.open && self.group.is_there();
        if on {
            self.group.open = std::mem::take(&mut self.group.deep) && (!self.group.lone || self.group.shared.is_some());
            // What had the keyboard may be gone.
            match self.group.find.as_ref().filter(|_| self.group.open && self.group.finding) {
                Some(field) => field.focus_handle(cx).focus(window, cx),
                None => self.settle(window, cx),
            }
            cx.notify();
        }
        on
    }

    /// What was sent here, over who it is.
    pub(crate) fn see_shared(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.clone() else { return };
        let shared = cx.new(|cx| Shared::new(chat, window, cx));
        cx.subscribe_in(&shared, window, |this, _, leaves, window, cx| match leaves {
            Leaves::Page => drop(this.leave_panel(window, cx)),
            Leaves::Panel => {
                this.uncover(window);
                this.settle(window, cx);
                cx.notify();
            },
        })
        .detach();
        if !self.group.lone {
            self.group.person = None;
        }
        (self.group.shared, self.group.deep) = (Some(shared), true);
        self.settle(window, cx);
        cx.notify();
    }

    fn find_member(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.group.finding = on;
        if !on {
            self.settle(window, cx);
            return cx.notify();
        }
        let field = cx.new(|cx| TextField::new("Find a member", 64, window, cx));
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            // Losing the keyboard submits too.
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => {
                let Some(info) = &this.group.info else { return };
                let first = info.members.iter().find(|member| !member.me && this.group.finds(&member.name, cx));
                if let Some((who, name)) = first.map(|member| (member.ipk.clone(), member.name.clone().into())) {
                    this.see_person(who, name, window, cx);
                }
            },
            FieldEvent::Cancel => this.find_member(false, window, cx),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        field.focus_handle(cx).focus(window, cx);
        self.group.find = Some(field);
        cx.notify();
    }

    /// Of the open group, without us.
    pub(crate) fn members_here(&self) -> usize {
        let members = self.group.info.iter().filter(|info| Some(&info.chat.id) == self.group.id.as_ref()).flat_map(|info| &info.members);
        members.filter(|member| !member.me && self.people.is_here(&member.ipk)).count()
    }

    /// Asks for it. Until it is carried, it shows as waiting.
    fn change_group(&mut self, change: GroupChange, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = &mut self.group.info else { return };
        info.waiting.push(change.clone());
        self.group.reading = Task::ready(());
        let act = carry(info.chat.id.clone(), change);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let failed = session::run(act).await;
            this.update_in(cx, |this, window, cx| {
                if let Some(text) = failed {
                    this.failed(text, window, cx);
                }
                this.read_group(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Only one device changes a group, so what we ask for may wait for it.
    fn wait_for(&self, info: &Info, change: &GroupChange) -> String {
        let (now, later) = match change {
            GroupChange::Add { .. } => ("Joining…", "Joins"),
            GroupChange::Remove { .. } => ("Leaving…", "Leaves"),
            GroupChange::Role { role: 0, .. } => ("Changing…", "Becomes a member"),
            GroupChange::Role { role: 1, .. } => ("Changing…", "Becomes an admin"),
            GroupChange::Role { .. } => ("Changing…", "Becomes an owner"),
            _ => ("Changing…", "Changes"),
        };
        let by = info.members.iter().find(|member| Some(&member.ipk) == info.chat.committer.as_ref());
        match by {
            _ if !is_place(self.title.0) => format!("{later} when you're online"),
            Some(by) if !by.me && !self.people.is_here(&by.ipk) => format!("{later} when {} is online", first(&by.name)),
            _ => now.into(),
        }
    }

    fn member_menu(&mut self, who: Id, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = &self.group.info else { return };
        let Some(member) = info.members.iter().find(|member| member.ipk == who && !member.me) else { return };
        let (Ok(key), name) = (<[u8; 32]>::try_from(&*who), first(&member.name).to_string()) else { return };
        let (theirs, free, owner) = (member.role, info.removes(member), info.chat.role == 2);
        let appoints = free && (owner || info.rules().is_some_and(|rules| rules.admins_appoint));
        let change = |change: GroupChange| {
            let screen = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| {
                screen.update(cx, |this, cx| this.change_group(change, window, cx)).ok();
            }
        };
        let role = |role| change(GroupChange::Role { who: key.into(), role });
        let asks = |title: &'static str, text: String, sure: Choice| {
            let screen = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| {
                let choices = vec![Choice::new("Cancel", |_, _| ()), sure];
                screen.update(cx, |this, cx| this.dialog(title, text, choices, window, cx)).ok();
            }
        };
        let mut choices = vec![];
        if self.people.names.contains_key(&who) {
            let screen = cx.weak_entity();
            let write = move |window: &mut Window, cx: &mut App| drop(screen.update(cx, |this, cx| this.write_to(who, window, cx)));
            choices.push(Choice::new("Message", write).icon(icon::chat::outlined::MESSAGE_TEXT));
        }
        if appoints && theirs == 0 {
            choices.push(Choice::new("Make admin", role(1)).icon(icon::people::outlined::USER_SHIELD));
        }
        if free && owner && theirs < 2 {
            let text = format!("{name} will be able to change everything in this group and remove anyone, you too.");
            let sure = asks("Make them an owner?", text, Choice::new("Make owner", role(2)));
            choices.push(Choice::new("Make owner", sure).icon(icon::people::outlined::USER_CROWN));
        }
        if appoints && theirs > 0 {
            choices.push(Choice::new(if theirs == 2 { "Dismiss as owner" } else { "Dismiss as admin" }, role(0)).icon(icon::people::outlined::USER_DOWN));
        }
        if free {
            let text = format!("{name} won't receive new messages from this group.");
            let sure = Choice::new("Remove", change(GroupChange::Remove { who: key.into() })).danger();
            choices.push(Choice::new("Remove from group", asks("Remove them from the group?", text, sure)).icon(icon::people::outlined::USER_MINUS).danger());
        }
        if choices.is_empty() {
            return;
        }
        self.close_popup(window, cx);
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.open(menu, cx);
    }

    fn edit_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = &self.group.info else { return };
        let (id, photo, screen) = (info.chat.id.clone(), info.photo, cx.weak_entity());
        let act = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let screen = screen.clone();
            move |window: &mut Window, cx: &mut App| drop(screen.update(cx, |this, cx| act(this, window, cx)))
        };
        let mut choices = vec![
            Choice::new("Rename", act(Self::rename_group)).icon(icon::actions::outlined::EDIT),
            Choice::new(if photo { "Change photo" } else { "Add a photo" }, act(Self::new_group_photo)).icon(icon::media::outlined::CAMERA),
        ];
        if photo {
            let clear = move |window: &mut Window, cx: &mut App| {
                screen.update(cx, |this, cx| {
                    let remove = Self::sure("Remove", profile::clear_group_picture(id), cx);
                    this.dialog("Remove the photo?", "Everyone in the group sees its letters instead.".into(), vec![Choice::new("Cancel", |_, _| ()), remove], window, cx);
                }).ok();
            };
            choices.push(Choice::new("Remove photo", clear).icon(icon::actions::outlined::TRASH).danger());
        }
        self.close_popup(window, cx);
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.open(menu, cx);
    }

    fn rename_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = &self.group.info else { return };
        let (id, old) = (info.chat.id.clone(), info.chat.title.clone());
        let blank = vec![("Group name", old.into(), NAME)];
        let view = cx.new(|cx| Ask::new("Group name", "Everyone in the group sees it.", false, blank, window, cx));
        cx.subscribe_in(&view, window, move |this, _, Answer(name), window, cx| {
            let (id, name) = (id.clone(), name.concat());
            this.run(async move { messaging::set_conversation_title(id, name) }, window, cx);
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(None, view, window, cx));
        self.open(popup, cx);
    }

    fn new_group_photo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.group.info.as_ref().map(|info| info.chat.id.clone()) else { return };
        self.choose_photo(window, cx, |this, photo, window, cx| this.run(profile::set_group_picture_encoded(id, photo), window, cx)).detach();
    }

    /// `wide` is the panel's width once it is in.
    pub(crate) fn group_panel(&self, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let shown = self.group.shown.get().clamp(0., 1.);
        if shown == 0. {
            return None;
        }
        let info = self.group.info.as_ref();
        let turn = self.group.turn.get().clamp(0., 1.);
        let page = |left: f32, shown: f32| div().absolute().top_0().left(px(left * wide)).w(px(wide)).h_full().opacity(shown);
        let lone = self.group.lone;
        let about = info.filter(|_| (turn < 1. || !self.group.deep) && !lone).map(|info| page(turn * -0.3, 1. - turn).child(self.about(info, theme, window, cx)));
        let person = self.group.person.as_ref().filter(|_| turn > 0. || lone).filter(|_| self.group.shared.is_none() || turn < 1.).map(|person| {
            let (label, path) = if lone { ("Close", icon::morph::outlined::CLOSE) } else { ("Back to the group", icon::morph::outlined::CHEVRON_LEFT) };
            let shut = kit::tool(label, path, theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
                this.leave_panel(window, cx);
            }));
            let page = match lone {
                true if self.group.shared.is_some() => page(turn * -0.3, 1. - turn),
                true => page(0., 1.),
                false => page(1. - turn, turn),
            };
            page.child(div().h(px(BAR)).px(px(10.)).flex().items_center().child(shut)).child(div().absolute().top(px(BAR)).bottom_0().w_full().child(person.clone()))
        });
        let rules = info.filter(|_| turn > 0. && person.is_none() && self.group.shared.is_none()).map(|info| page(1. - turn, turn).child(self.permissions(info, theme, window, cx)));
        let shared = self.group.shared.as_ref().filter(|_| turn > 0.).map(|shared| {
            shared.update(cx, |shared, _| shared.size = (wide, f32::from(window.viewport_size().height) - BAR));
            let back = kit::tool("Back", icon::morph::outlined::CHEVRON_LEFT, theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
                this.leave_panel(window, cx);
            }));
            let title = div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(SHARED);
            let bar = div().h(px(BAR)).px(px(10.)).flex().items_center().gap(px(6.)).child(back).child(title);
            page(1. - turn, turn).child(bar).child(div().absolute().top(px(BAR)).bottom_0().w_full().child(shared.clone()))
        });
        Some(
            div()
                .absolute()
                .top_0()
                .right(px(-wide * (1. - shown)))
                .w(px(wide))
                .h_full()
                .overflow_hidden()
                .bg(theme.grouped_page)
                .border_l_1()
                .border_color(theme.divider)
                // Not to the chat below it, if there is one.
                .occlude()
                .children(about)
                .children(rules)
                .children(person)
                .children(shared),
        )
    }

    fn about(&self, info: &Info, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let chat = &info.chat;
        let bar = div().h(px(BAR)).px(px(10.)).flex().items_center().justify_between();
        let shut = kit::tool("Close", icon::morph::outlined::CLOSE, theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
            this.leave_panel(window, cx);
        }));
        let edit = (chat.can_edit && chat.am_member).then(|| {
            kit::tool("Edit name and photo", icon::actions::outlined::EDIT, theme, window, cx)
                .on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.edit_menu(event.position(), window, cx)))
        });
        let here = self.members_here();
        let count = match (info.members.len(), here) {
            _ if !chat.am_member => "You're no longer in this group".to_string(),
            (1, _) => "Only you".into(),
            (all, 0) => format!("{all} members"),
            (all, here) => format!("{all} members, {} online", here + 1),
        };
        let head = div()
            .flex()
            .flex_col()
            .items_center()
            .child(avatar(&chat.display_name, &chat.id, px(PHOTO)))
            .child(div().mt(px(10.)).max_w_full().truncate().text_size(px(18.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(chat.display_name.clone()))
            .child(div().text_size(px(13.)).text_color(theme.muted).child(count));
        let mut actions = div().mt(px(14.)).flex().gap(px(8.));
        if chat.can_add && chat.rules.is_some() {
            actions = actions.child(tile("add people", "Add", play(clip::USER_ADDED, Cue::Told(self.group.added), 20., theme.text), theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
                let id = this.group.info.as_ref().map(|info| info.chat.id.clone());
                this.gather(id, window, cx);
            })));
        }
        let mark = play(clip::MUTE, Cue::While(chat.muted), 20., theme.text);
        let label = if chat.muted { "Unmute" } else { "Mute" };
        actions = actions.child(tile("mute", label, mark, theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
            let Some(info) = &this.group.info else { return };
            let (id, muted) = (info.chat.id.clone(), !info.chat.muted);
            this.run(async move { messaging::set_conversation_muted(id, muted) }, window, cx);
        })));
        actions = actions.child(tile("search here", "Search", kit::symbol(icon::actions::outlined::SEARCH, 20., theme.text), theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
            this.find_here(&Find, window, cx);
        })));
        let name_of = |who: &Id| self.people.names.get(who).cloned().unwrap_or("Someone".into());
        let mut joining = info.joining();
        let everyone = info.members.len() + joining.len();
        joining.retain(|who| self.group.finds(&name_of(who), cx));
        let found: Vec<_> = info.members.iter().filter(|member| self.group.finds(&member.name, cx)).collect();
        let total = found.len() + joining.len();
        let some = if self.group.all || !self.group.query(cx).is_empty() || total <= FEW + 1 { total } else { FEW };
        let mut rows: Vec<AnyElement> = vec![];
        // Only those in sight, and some around them. The first is about `TOP` down.
        let above = -f32::from(self.group.scroll.offset().y) - TOP;
        let from = ((above / MEMBER) as usize).saturating_sub(AROUND).min(some);
        let to = (from + (f32::from(window.viewport_size().height) / MEMBER) as usize + 2 * AROUND).min(some);
        rows.push(div().h(px(from as f32 * MEMBER)).into_any_element());
        for who in joining.iter().take(to).skip(from) {
            let name = name_of(who);
            let wait = self.wait_for(info, &GroupChange::Add { who: vec![] });
            rows.push(person(&name, &name, who, wait.into(), theme.muted, "", theme).opacity(0.6).into_any_element());
        }
        let skipped = joining.len();
        for member in found.iter().take(to.saturating_sub(skipped)).skip(from.saturating_sub(skipped)) {
            rows.push(self.member(info, member, theme, window, cx));
        }
        if total == 0 {
            rows.push(div().h(px(MEMBER)).flex().items_center().justify_center().text_color(theme.muted).child("No one by that name").into_any_element());
        }
        let tall = glide(&format!("members {:?}", chat.id), some.max(1) as f32 * MEMBER, Motion::smooth, 0.3, window, cx);
        let mut rows = vec![div().h(px(tall)).overflow_hidden().children(rows).into_any_element()];
        if some < total {
            let more = line("Show more", theme.text, theme, window, cx).child(div().relative().child(format!("Show {} more", total - some)));
            rows.push(more.on_click(cx.listener(|this, _, window, cx| {
                this.group.all = true;
                this.settle(window, cx);
                cx.notify();
            })).into_any_element());
        }
        let members = (everyone > 0).then(|| {
            // Among a few it takes longer than looking.
            let find = (everyone > FEW || self.group.finding).then(|| self.find_bar(theme, window, cx));
            div().mt(px(14.)).children(find).child(card(theme, rows))
        });
        let shared = info.shared.then(|| {
            let row = shared_line(theme, window, cx).on_click(cx.listener(|this, _, window, cx| this.see_shared(window, cx)));
            div().mt(px(14.)).child(card(theme, vec![row.into_any_element()]))
        });
        let rules = (chat.can_manage && chat.rules.is_some()).then(|| {
            line("Permissions", theme.text, theme, window, cx)
                .child(div().relative().flex_1().child("Permissions"))
                .child(kit::symbol(icon::morph::outlined::CHEVRON_RIGHT, 16., theme.muted))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.group.show_group(true);
                    this.settle(window, cx);
                    cx.notify();
                }))
                .into_any_element()
        });
        let leave = chat.can_leave.then(|| {
            line("Leave group", theme.danger, theme, window, cx)
                .child(div().relative().child("Leave group"))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(id) = this.group.id.clone() {
                        this.ask_leave(id, false, window, cx);
                    }
                }))
                .into_any_element()
        });
        let rest: Vec<_> = rules.into_iter().chain(leave).collect();
        let rest = (!rest.is_empty()).then(|| div().mt(px(14.)).child(card(theme, rest)));
        let content = div().px(px(14.)).pb(px(16.)).child(head).child(actions).children(shared).children(members).children(rest).children(kit::known_as("Chat ID", &chat.id, theme, window, cx));
        div()
            .size_full()
            .child(bar.child(shut).children(edit))
            .child(div().id("group").absolute().top(px(BAR)).bottom_0().w_full().overflow_y_scroll().track_scroll(&self.group.scroll).child(content))
            .child(div().absolute().top(px(BAR)).bottom_0().w_full().child(scrollbar("group bar", &self.group.scroll, window, cx)))
    }

    /// Says what is below it, until someone is looked for there.
    fn find_bar(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let on = self.group.finding;
        let shown = glide("find a member", on as u8 as f32, Motion::smooth, 0.25, window, cx).clamp(0., 1.);
        let (label, path) = if on { ("Stop looking", icon::morph::outlined::CLOSE) } else { ("Find a member", icon::actions::outlined::SEARCH) };
        let toggle = kit::tool(label, path, theme, window, cx).on_click(cx.listener(move |this, _, window, cx| this.find_member(!on, window, cx)));
        // It lies on what is usually its own colour.
        let mut bright = theme;
        (bright.page, bright.grouped_page) = (theme.card, theme.card);
        let title = div().absolute().left(px(12.)).opacity(1. - shown).text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.muted).child("Members");
        let field = self.group.find.as_ref().filter(|_| on || shown > 0.).map(|it| {
            div().absolute().left(px(24. * (1. - shown))).right(px(38.)).opacity(shown).child(field(it, bright, window, cx))
        });
        div().relative().h(px(36.)).mb(px(4.)).pr(px(4.)).flex().items_center().justify_end().child(title).children(field).child(toggle)
    }

    fn member(&self, info: &Info, member: &MemberRecord, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let wish = info.wish(&member.ipk).map(|change| self.wait_for(info, change));
        let status = self.status_of_person(&member.ipk);
        let (under, color): (SharedString, _) = match wish {
            Some(wish) => (wish.into(), theme.muted),
            None if member.me && is_place(self.title.0) => ("online".into(), theme.accent),
            None => (status.text, if status.here { theme.accent } else { theme.muted }),
        };
        let name = if member.me { "You" } else { &member.name };
        let tag = ["", "Admin", "Owner"][member.role.min(2) as usize];
        let who = member.ipk.clone();
        let menu = !member.me && (self.people.names.contains_key(&who) || info.removes(member));
        let row = person(name, &member.name, &member.ipk, under.clone(), color, tag, theme);
        if member.me {
            return row.pr(px(34.)).into_any_element();
        }
        let id = format!("member {who:?}");
        let more = menu.then(|| {
            let who = who.clone();
            kit::tool(format!("What to do with {}", member.name), icon::actions::outlined::MORE, theme, window, cx).on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.member_menu(who.clone(), event.position(), window, cx);
            }))
        });
        let name = SharedString::from(member.name.clone());
        let (ring, over, accent, at) = (focus(&id, window, cx), theme.card_high, theme.accent, who.clone());
        let edge = ring.clone();
        div()
            .id(SharedString::from(id))
            .role(Role::Button)
            .aria_label(format!("{}, {under}", member.name))
            .track_focus(&ring)
            .relative()
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(16., move |hovered, window| (if hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&edge, window)))))
            .child(row.when(!menu, |it| it.pr(px(48.))).children(more))
            .on_click(cx.listener(move |this, _, window, cx| this.see_person(who.clone(), name.clone(), window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.member_menu(at.clone(), event.position, window, cx);
            }))
            .into_any_element()
    }

    fn permissions(&self, info: &Info, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let back = kit::tool("Back to the group", icon::morph::outlined::CHEVRON_LEFT, theme, window, cx).on_click(cx.listener(|this, _, window, cx| {
            this.leave_panel(window, cx);
        }));
        let title = div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child("Permissions");
        let bar = div().h(px(BAR)).px(px(10.)).flex().items_center().gap(px(6.)).child(back).child(title);
        let new = info.new_rules();
        let Some(rules) = new.or_else(|| info.rules()) else { return bar };
        type Rule = (&'static str, [&'static str; 2], fn(&mut GroupRules) -> &mut bool);
        let all: [Rule; 4] = [
            ("Send messages", ["Everyone", "Admins"], |rules| &mut rules.members_send),
            ("Change name and photo", ["Everyone", "Admins"], |rules| &mut rules.members_edit),
            ("Add people", ["Everyone", "Admins"], |rules| &mut rules.members_add),
            ("Make admins", ["Admins", "Owners"], |rules| &mut rules.admins_appoint),
        ];
        // Only owners change the last one.
        let all = all.into_iter().take(if info.chat.role == 2 { 4 } else { 3 });
        let rows = all.map(|(title, choices, of)| {
            let screen = cx.weak_entity();
            let on = *of(&mut rules.clone());
            let set = move |at: usize, window: &mut Window, cx: &mut App| {
                let mut rules = rules;
                if new.is_none() && std::mem::replace(of(&mut rules), at == 0) != (at == 0) {
                    screen.update(cx, |this, cx| this.change_group(GroupChange::Rules(rules), window, cx)).ok();
                }
            };
            let pick = segments(title, &choices, !on as usize, 117., window, cx, set);
            div().py(px(11.)).child(div().mb(px(7.)).child(title)).child(div().flex().child(pick)).into_any_element()
        });
        let rows: Vec<_> = rows.collect();
        let note = new.map(|rules| self.wait_for(info, &GroupChange::Rules(rules)));
        let cards = kit::section("", rows, note.unwrap_or_default(), theme).mt(px(4.)).mx(px(14.));
        div().size_full().child(bar).child(div().id("permissions").w_full().h_full().pb(px(BAR)).overflow_y_scroll().child(cards))
    }

    /// The chat is to be seen, and whoever asks says where the keyboard goes.
    pub(crate) fn uncover(&mut self, window: &Window) {
        if self.covered(window) {
            (self.group.open, self.group.covers) = (false, false);
        }
    }

    pub(crate) fn covered(&self, window: &Window) -> bool {
        self.group.open && self.group.is_there() && self.covers(window)
    }

    /// Whether the panel would hide the chat.
    fn covers(&self, window: &Window) -> bool {
        !fits(f32::from(window.viewport_size().width) - self.side.as_ref().map_or(0., Motion::get))
    }
}

pub(crate) fn card(theme: Theme, rows: Vec<AnyElement>) -> Div {
    let fill = theme.card;
    div().relative().p(px(4.)).child(surface(20., move |_, _| (fill, clear(fill)))).children(rows)
}

pub(crate) fn tile(id: &'static str, label: &'static str, mark: impl IntoElement, theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let ring = focus(id, window, cx);
    let (fill, over, accent, edge) = (theme.card, theme.card_high, theme.accent, ring.clone());
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .track_focus(&ring)
        .relative()
        .flex_1()
        .h(px(56.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .cursor_pointer()
        .hover(|style| style)
        .child(surface(16., move |hovered, window| (if hovered { over } else { fill }, mix(clear(accent), accent, focused(&edge, window)))))
        .child(div().relative().child(mark))
        .child(div().relative().text_size(px(12.)).line_height(px(16.)).child(label))
}

/// `letters` is whose they are in the picture.
fn person(name: &str, letters: &str, key: &[u8], under: SharedString, color: gpui::Rgba, tag: &'static str, theme: Theme) -> Div {
    let words = div()
        .flex_1()
        .min_w_0()
        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name.to_string()))
        .when(!under.is_empty(), |it| it.child(div().truncate().text_size(px(12.)).line_height(px(16.)).text_color(color).child(under)));
    div()
        .relative()
        .h(px(MEMBER))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(avatar(letters, key, px(34.)))
        .child(words)
        .child(div().flex_none().text_size(px(12.)).text_color(theme.muted).child(tag))
}

/// Opens what was sent in the chat.
pub(crate) fn shared_line(theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    line(SHARED, theme.text, theme, window, cx)
        .gap(px(10.))
        .child(kit::symbol(icon::media::outlined::GALLERY, 18., theme.text).relative())
        .child(div().relative().flex_1().child(SHARED))
        .child(kit::symbol(icon::morph::outlined::CHEVRON_RIGHT, 16., theme.muted))
}

/// A row that does something.
pub(crate) fn line(label: &'static str, color: gpui::Rgba, theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let ring = focus(label, window, cx);
    let (over, accent, edge) = (theme.card_high, theme.accent, ring.clone());
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(label)
        .track_focus(&ring)
        .relative()
        .h(px(42.))
        .px(px(12.))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|style| style)
        .text_color(color)
        .child(surface(16., move |hovered, window| (if hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&edge, window)))))
}
