//! Who has a message of ours, and since when.

use gpui::App;
use gpui::DismissEvent;
use gpui::Focusable;
use gpui::FontWeight;
use platform::DateStyle;
use pz::chats::conversation::KIND_GROUP;
use pz::chats::receipts::RecipientReceipt;

use super::*;

const WIDTH: f32 = 320.;

pub struct Info {
    chat:  Id,
    items: Vec<Id>,
    /// `None` until it is read.
    about: Option<Result<About, ()>>,
    /// A newer reading replaces an older one.
    task:  Task<()>,
    focus: FocusHandle,
}

struct About {
    people:   Vec<RecipientReceipt>,
    complete: bool,
    group:    bool,
}

impl EventEmitter<DismissEvent> for Info {}

impl Focusable for Info {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Conversation {
    pub(crate) fn info(&self, message: &Message, window: &mut Frame, cx: &mut Context<Self>) {
        let (chat, items) = (self.chat.clone(), message.items.clone());
        let info = cx.new(|cx| {
            cx.subscribe(&Session::get(cx).clone(), |this: &mut Info, _, change, cx| {
                if matches!(change, Change::Data(tables) if tables.iter().any(|table| table != "partials" && table != "staging")) {
                    this.read(cx);
                }
            })
            .detach();
            let mut info = Info { chat, items, about: None, task: Task::ready(()), focus: cx.focus_handle() };
            info.read(cx);
            info
        });
        let popup = cx.new(|cx| Popup::view(None, info, window, cx));
        cx.emit(Event::Open(popup));
    }
}

impl Info {
    fn read(&mut self, cx: &mut Context<Self>) {
        let (chat, items) = (self.chat.clone(), self.items.clone());
        let read = cx.background_spawn(async move {
            let group = messaging::get_conversation(chat.clone())?.is_some_and(|it| it.kind == KIND_GROUP);
            messaging::message_receipt_info(chat, items).map(|it| About { people: it.recipients, complete: it.complete, group })
        });
        self.task = cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                // The message went, or the chat was locked.
                if read.is_err() && matches!(this.about, Some(Ok(_))) {
                    return cx.emit(DismissEvent);
                }
                this.about = Some(read.map_err(|_| ()));
                cx.notify();
            })
            .ok();
        });
    }
}

/// Which came first, last.
fn times(it: &RecipientReceipt) -> [(Sent, &'static str, Option<u64>); 3] {
    [(Sent::Read, "Read", it.read_at), (Sent::Delivered, "Delivered", it.delivered_at), (Sent::Sent, "Sent", it.sent_at)]
}

fn when(at: u64) -> String {
    format!("{}, {}", day(at), platform::format_time(at as i64, DateStyle::Clock))
}

impl Render for Info {
    fn render(&mut self, window: &mut Frame, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let line = |label: SharedString, time: String| {
            let label = div().flex_1().min_w_0().truncate().child(label);
            div().h(px(32.)).flex().items_center().gap(px(12.)).child(label).child(div().flex_none().text_color(theme.muted).child(time))
        };
        let note = |text: &'static str| div().py(px(6.)).text_color(theme.muted).child(text).into_any_element();
        let mut parts = vec![];
        match &self.about {
            None => {},
            Some(Err(())) => parts.push(note("This couldn't be read.")),
            Some(Ok(About { people, complete, group })) => {
                match &people[..] {
                    [one] if !group => parts.extend(times(one).into_iter().filter_map(|(sent, label, at)| {
                        let time = at.map(when).or_else(|| (Sent::of(one.status) == sent).then(String::new))?;
                        Some(line(label.into(), time).into_any_element())
                    })),
                    _ => {
                        for (sent, title) in [
                            (Sent::Read, "Read"),
                            (Sent::Delivered, "Delivered"),
                            (Sent::Sent, "Sent"),
                            (Sent::Waiting, "Not sent yet"),
                            (Sent::Failed, "Couldn't be sent"),
                        ] {
                            let these: Vec<_> = people.iter().filter(|it| Sent::of(it.status) == sent).collect();
                            if these.is_empty() {
                                continue;
                            }
                            let title = format!("{title} · {}", these.len());
                            let top = if parts.is_empty() { 0. } else { 12. };
                            parts.push(div().mt(px(top)).text_size(px(13.)).text_color(theme.muted).child(title).into_any_element());
                            parts.extend(these.into_iter().map(|it| {
                                let time = times(it).into_iter().find(|(of, ..)| *of == sent).and_then(|(.., at)| at);
                                let row = line(it.name.clone().into(), time.map_or(String::new(), when)).h(px(44.));
                                let face = avatar(&it.name, &it.member, px(32.));
                                div().flex().items_center().gap(px(10.)).child(face).child(row.flex_1().min_w_0()).into_any_element()
                            }));
                        }
                    },
                }
                if parts.is_empty() || !complete {
                    parts.push(note("Nothing more is known about this message."));
                }
            },
        }
        let most = window.viewport_size().height - px(140.);
        div()
            .track_focus(&self.focus)
            .relative()
            .w(px(WIDTH))
            .p(px(12.))
            .child(div().pb(px(8.)).text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Message info"))
            .child(div().id("people").role(Role::List).min_h(px(32.)).max_h(most).overflow_y_scroll().children(parts))
    }
}
