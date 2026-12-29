//! Picks the people for a new group, or more for one that exists.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use conversation::stay;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::MouseButton;
use gpui::PathPromptOptions;
use gpui::Render;
use gpui::RenderImage;
use gpui::Role;
use gpui::ScrollHandle;
use gpui::SharedString;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;
use pz::api::messaging;
use pz::api::profile;
use pz::mls::MAX_GROUP_MEMBERS;
use pz::platform::CoreError;
use session::outbox;
use ui::FieldEvent;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Motion;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::avatar_radius;
use ui::button;
use ui::clear;
use ui::field;
use ui::focused;
use ui::frame_time;
use ui::icon;
use ui::mix;
use ui::surface;

use crate::ChatsScreen;
use crate::chat::Chat;
use crate::chat::Id;
use crate::chat::contacts;
use crate::pick::Pick;
use crate::pick::Picker;
use crate::presence::hop;

const WIDE: f32 = 380.;
const PHOTO: f32 = 56.;
const HEAD: f32 = PHOTO + 24.;
const FOOT: f32 = 84.;
const LINE: f32 = 18.;
const FACE: f32 = 30.;
const STEP: f32 = FACE + 8.;
/// Characters of a group's name.
pub const NAME: usize = 64;

/// The new group, if it was to be one, or what went wrong.
pub struct Made(Result<Option<Id>, SharedString>);

pub struct Gather {
    /// The group they join.
    into:   Option<Id>,
    name:   Entity<TextField>,
    /// As core takes it, and as it is drawn.
    photo:  Option<(Vec<u8>, Arc<RenderImage>)>,
    choosing: bool,
    picker: Entity<Picker>,
    /// How far the row of who was picked is open.
    strip:  Motion,
    faces:  ScrollHandle,
    /// Seconds the faces have been hopping.
    beat:   f32,
    error:  Option<SharedString>,
    focus:  [FocusHandle; 2],
    drawn:  Option<Instant>,
}

impl EventEmitter<DismissEvent> for Gather {}
impl EventEmitter<Made> for Gather {}

impl Focusable for Gather {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.into.is_some() { self.picker.focus_handle(cx) } else { self.name.focus_handle(cx) }
    }
}

impl ChatsScreen {
    /// Without a group it makes a new one.
    pub(crate) fn gather(&mut self, into: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let there = if into.is_some() { self.group.everyone() } else { vec![] };
        cx.spawn_in(window, async move |this, cx| {
            let mut people = cx.background_spawn(async { contacts() }).await;
            let most = MAX_GROUP_MEMBERS.saturating_sub(there.len().max(1));
            people.retain(|person| !there.contains(&person.key));
            this.update_in(cx, |this, window, cx| {
                for person in &mut people {
                    let status = this.status_of(person);
                    (person.line, person.here) = (status.text, status.here);
                }
                let gather = cx.new(|cx| Gather::new(into, people, most, window, cx));
                let popup = cx.new(|cx| Popup::view(None, gather.clone(), window, cx));
                let at = popup.downgrade();
                cx.subscribe_in(&gather, window, move |this, _, Made(made), window, cx| {
                    let open = at.upgrade().is_some_and(|popup| !popup.read(cx).closing);
                    match made {
                        Ok(Some(chat)) if open => this.go_to(chat.clone(), cx),
                        // It was closed before it could say so itself.
                        Err(error) if !open => {
                            this.failed(error.to_string(), window, cx);
                        },
                        _ => {},
                    }
                    this.read_group(cx);
                })
                .detach();
                this.open(popup, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// A photo from the disk, as core takes it for a group. `None` when none was chosen.
pub fn choose_photo(cx: &mut App) -> impl Future<Output = Result<Option<Vec<u8>>, &'static str>> + use<> {
    let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) };
    let chosen = cx.prompt_for_paths(options);
    let (chosen, work) = (conversation::choosing(chosen, cx), cx.background_executor().clone());
    async move {
        let paths = match chosen.await {
            Ok(Ok(paths)) => paths,
            Ok(Err(_)) => return Err("Your files couldn't be opened."),
            Err(_) => return Ok(None),
        };
        let Some(path) = paths.and_then(|paths| paths.into_iter().next()) else { return Ok(None) };
        work.spawn(async move { read_photo(path).map(Some) }).await
    }
}

fn read_photo(path: PathBuf) -> Result<Vec<u8>, &'static str> {
    outbox::portrait(path).map_err(|error| {
        eprintln!("no picture from a file: {error:#}");
        "This photo can't be used."
    })
}

impl Gather {
    fn new(into: Option<Id>, people: Vec<Chat>, most: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let picker = cx.new(|cx| {
            let empty = if into.is_some() { "Everyone you know is here" } else { "Add someone first" };
            let mut picker = Picker::new(people, empty, window, cx);
            picker.most = most;
            picker
        });
        cx.subscribe_in(&picker, window, |this, picker, event, _, cx| match event {
            Pick::Changed => {
                this.error = None;
                // The newest one is in view.
                let long = picker.read(cx).picked.len() as f32 * STEP - (f32::from(this.faces.bounds().size.width));
                this.faces.set_offset(point(px(-long.max(0.)), px(0.)));
                cx.notify();
            },
            Pick::Cancel => cx.emit(DismissEvent),
            Pick::One(_) | Pick::About(_) => {},
        })
        .detach();
        let name = cx.new(|cx| TextField::new("Group name", NAME, window, cx));
        cx.subscribe_in(&name, window, |this, name, event, window, cx| match event {
            FieldEvent::Submit if name.focus_handle(cx).is_focused(window) => this.picker.focus_handle(cx).focus(window, cx),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel => cx.emit(DismissEvent),
        })
        .detach();
        Self {
            into,
            name,
            photo: None,
            choosing: false,
            picker,
            strip: Motion::smooth(0., 0.3),
            faces: ScrollHandle::new(),
            beat: 0.,
            error: None,
            focus: [0; 2].map(|_| cx.focus_handle().tab_stop(true)),
            drawn: None,
        }
    }

    fn turn(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let [camera, done] = self.focus.clone();
        let mut all = vec![self.picker.focus_handle(cx), done];
        if self.into.is_none() {
            all.splice(0..0, [camera, self.name.focus_handle(cx)]);
        }
        let at = all.iter().position(|it| it.is_focused(window)).unwrap_or(0);
        all[(at + if back { all.len() - 1 } else { 1 }) % all.len()].focus(window, cx);
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let chosen = choose_photo(cx);
        self.choosing = true;
        cx.spawn(async move |this, cx| {
            let photo = chosen.await;
            let drawn = cx.background_spawn(async move {
                let Some(photo) = photo? else { return Ok(None) };
                let side = PHOTO * 2.;
                let image = session::photo(&photo).and_then(|all| ui::cut(all, (side as u32, side as u32), [avatar_radius(px(side)).into(); 4]));
                image.map(|image| Some((photo, Arc::new(image)))).ok_or("This photo can't be used.")
            });
            let photo = drawn.await;
            this.update(cx, |this, cx| {
                (this.choosing, this.error) = (false, None);
                match photo {
                    Ok(None) => {},
                    Ok(photo) => {
                        if let Some((_, old)) = std::mem::replace(&mut this.photo, photo) {
                            cx.drop_image(old, None);
                        }
                    },
                    Err(error) => this.error = Some(error.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let people = self.picker.read(cx).picked.clone();
        if self.picker.read(cx).busy || people.is_empty() {
            return;
        }
        let name = self.name.read(cx).text().trim().to_string();
        if self.into.is_none() && name.is_empty() {
            self.error = Some("Give it a name first".into());
            self.name.focus_handle(cx).focus(window, cx);
            return cx.notify();
        }
        if self.choosing {
            self.error = Some("The photo isn't ready yet".into());
            return cx.notify();
        }
        self.error = None;
        self.set_busy(true, cx);
        let (into, photo) = (self.into.clone(), self.photo.as_ref().map(|(photo, _)| photo.clone()));
        let made = cx.background_spawn(async move {
            if let Some(chat) = into {
                return messaging::add_group_members(chat, people).await.map(|_| (None, false));
            }
            let chat = messaging::create_group(name, people).await?;
            let bare = match photo {
                Some(photo) => profile::set_group_picture_encoded(chat.clone(), photo).await.is_err(),
                None => false,
            };
            Ok((Some(chat), bare))
        });
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let made = made.await.map_err(|error| match error {
                CoreError::Refused { msg } => msg.into(),
                error => {
                    eprintln!("no change to a group: {error}");
                    SharedString::from("That didn't work. Try again in a moment.")
                },
            });
            this.update(cx, |this, cx| {
                this.set_busy(false, cx);
                this.error = made.as_ref().err().cloned();
                let bare = made.as_ref().ok().map(|(_, bare)| *bare);
                // Still open, so that the new chat is shown.
                cx.emit(Made(made.map(|(chat, _)| chat)));
                if let Some(bare) = bare {
                    cx.emit(DismissEvent);
                    if bare {
                        cx.emit(Made(Err("The group is there, but its photo couldn't be set. Try it again from the group.".into())));
                    }
                }
            });
        })
        .detach();
    }

    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, _| picker.busy = busy);
        cx.notify();
    }

    fn head(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let (page, ring) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, self.focus[0].clone());
        let (over, accent) = (theme.card_high, theme.accent);
        let photo = self.photo.as_ref().map(|(_, image)| {
            let image = image.clone();
            canvas(|_, _, _| (), move |bounds, _, window, _| {
                window.paint_image(bounds, bounds, Default::default(), image, 0, false).ok();
            })
            .absolute()
            .size_full()
        });
        let camera = photo.is_none().then(|| svg().path(icon::media::outlined::CAMERA).relative().size(px(24.)).text_color(theme.muted));
        let photo = div()
            .id("photo")
            .role(Role::Button)
            .aria_label("Choose a photo")
            .track_focus(&self.focus[0])
            .relative()
            .flex_none()
            .size(px(PHOTO))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .children(photo)
            .child(surface(avatar_radius(px(PHOTO)).into(), {
                let photo = self.photo.is_some();
                move |hovered, window| {
                    let fill = if photo { clear(page) } else if hovered { over } else { page };
                    (fill, mix(clear(accent), accent, focused(&ring, window)))
                }
            }))
            .children(camera)
            .on_click(cx.listener(|this, _, _, cx| this.choose(cx)));
        let name = field(&self.name, theme, window, cx).flex_1().min_w_0();
        div().h(px(HEAD)).px(px(6.)).pt(px(8.)).flex().gap(px(12.)).child(photo).child(name.mt(px(10.)))
    }

    /// Those who were picked. While core works they hop one after another.
    fn faces(&self, open: f32, cx: &mut Context<Self>) -> gpui::Div {
        let picker = self.picker.read(cx);
        let faces = picker.marks.iter().enumerate().filter_map(|(i, (id, mark))| {
            let (person, mark) = (picker.list.chats.iter().find(|it| it.id == *id)?, mark.get().max(0.));
            let (side, id) = (px(FACE * mark), id.clone());
            let face = div()
                .id(("face", i))
                .role(Role::Button)
                .aria_label(format!("Leave out {}", person.name))
                .flex_none()
                .w(px(STEP * mark))
                .h(px(FACE))
                .pt(px((FACE - FACE * mark) / 2. - 4. * hop(self.beat, i)))
                .cursor_pointer()
                .child(avatar(&person.name, &person.key, side))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.picker.update(cx, |picker, cx| if picker.picked.contains(&id) { picker.pick(id.clone(), cx) });
                }));
            Some(face)
        });
        let faces: Vec<_> = faces.collect();
        let row = div().id("faces").size_full().pt(px(4.)).flex().overflow_x_scroll().track_scroll(&self.faces).children(faces);
        div().h(px((FACE + 12.) * open)).mx(px(6.)).overflow_hidden().opacity(open).child(row)
    }
}

impl Render for Gather {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (count, busy) = (self.picker.read(cx).picked.len(), self.picker.read(cx).busy);
        let dt = frame_time(self.drawn, cx);
        self.beat = if busy { self.beat + dt.min(0.1) } else { 0. };
        let moving = self.strip.step((count > 0) as u8 as f32, dt) | busy;
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let open = self.strip.get().clamp(0., 1.);
        let height = (f32::from(window.viewport_size().height) - 60.).min(560.);
        let new = self.into.is_none();
        let head = if new { HEAD } else { 38. };
        let foot = if self.error.is_some() { FOOT + LINE } else { FOOT };
        self.picker.update(cx, |picker, _| picker.height = height - head - (FACE + 12.) * open - foot);
        let title = if new { "New group" } else { "Add people" };
        let label: SharedString = match (new, count) {
            (true, _) if busy => "Creating the group".into(),
            (false, _) if busy => "Adding them".into(),
            (_, 0) => "Pick someone first".into(),
            (true, 1) => "Create with 1 person".into(),
            (true, n) => format!("Create with {n} people").into(),
            (false, 1) => "Add 1 person".into(),
            (false, n) => format!("Add {n} people").into(),
        };
        let full = count >= self.picker.read(cx).most;
        let (note, color) = match &self.error {
            Some(error) => (error.clone(), theme.danger),
            _ if full || new => (format!("Up to {MAX_GROUP_MEMBERS} people").into(), theme.muted),
            _ => ("New members won't see earlier messages".into(), theme.muted),
        };
        let done = button(label, true, &self.focus[1], theme).when(count == 0, |it| it.opacity(0.5));
        div()
            .id("gather")
            .role(Role::Dialog)
            .aria_label(title)
            .w(px(WIDE.min(f32::from(window.viewport_size().width) - 40.)))
            .h(px(height))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, stay)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .map(|it| match new {
                true => it.child(self.head(theme, window, cx)),
                false => {
                    let title = div().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(title);
                    it.child(div().h(px(head)).px(px(6.)).pt(px(8.)).child(title))
                },
            })
            .child(self.faces(open, cx))
            .child(self.picker.clone())
            .child(
                div()
                    .h(px(foot))
                    .px(px(6.))
                    .pt(px(8.))
                    .child(div().h(px(foot - FOOT + LINE)).mb(px(8.)).text_center().text_size(px(13.)).line_height(px(LINE)).text_color(color).child(note))
                    .child(done.on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))),
            )
    }
}
