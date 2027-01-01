//! What one sticker is called, and the emoji it stands for.

use std::time::Instant;

use common::proto::sticker::LABEL_NAME_MAX;
use gpui::App;
use gpui::DismissEvent;
use gpui::svg;
use pz::api::stickers::NamedSticker;
use pz::sync::app_prefs;
use ui::EmojiPicker;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Picked;
use ui::button;
use ui::clear;
use ui::field;
use ui::focus;
use ui::focused;
use ui::icon;
use ui::mix;
use ui::next_within;

use super::*;
use crate::pictures::Shows;
use crate::stickers::media;

const WIDE: f32 = 380.;
const PICTURE: f32 = 168.;
const MOST: usize = 6;

pub struct StickerCard {
    sticker:  NamedSticker,
    name:     Entity<TextField>,
    emoji:    Vec<String>,
    pictures: Pictures,
    around:   FocusHandle,
    buttons:  [FocusHandle; 3],
    drawn:    Option<Instant>,
}

impl EventEmitter<DismissEvent> for StickerCard {}
/// Its new name and emoji.
impl EventEmitter<(String, String)> for StickerCard {}
impl EventEmitter<Entity<Popup>> for StickerCard {}
/// Its picture is to be changed.
impl EventEmitter<EditPicture> for StickerCard {}

pub struct EditPicture;

impl gpui::Focusable for StickerCard {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl Shows for StickerCard {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

impl StickerCard {
    pub fn new(sticker: NamedSticker, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.pictures.clear(cx)).detach();
        let name = cx.new(|cx| TextField::new("Laughing cat", LABEL_NAME_MAX, window, cx));
        name.update(cx, |field, cx| field.set_text(sticker.name.clone().into(), cx));
        cx.subscribe_in(&name, window, |this, field, event, window, cx| match event {
            // Losing the keyboard submits too.
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.save(cx),
            FieldEvent::Cancel => cx.emit(DismissEvent),
            _ => {},
        })
        .detach();
        let emoji = sticker.emoji.graphemes(true).map(str::to_owned).collect();
        let buttons = [0; 3].map(|_| cx.focus_handle().tab_stop(true));
        Self { sticker, name, emoji, pictures: Pictures::default(), around: cx.focus_handle(), buttons, drawn: None }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        cx.emit((self.name.read(cx).text().trim().to_string(), self.emoji.concat()));
        cx.emit(DismissEvent);
    }

    fn pick(&mut self, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let recent = app_prefs::get(crate::emoji::RECENT).unwrap_or_default();
        let picker = cx.new(|cx| EmojiPicker::new(recent.split(' ').filter(|it| !it.is_empty()), window, cx));
        cx.subscribe(&picker, |this, picker, Picked(emoji), cx| {
            if this.emoji.len() < MOST && !this.emoji.iter().any(|it| it == emoji) {
                this.emoji.push(emoji.to_string());
                cx.notify();
            }
            picker.update(cx, |_, cx| cx.emit(DismissEvent));
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(Some(at), picker, window, cx));
        cx.emit(popup);
    }
}

impl Render for StickerCard {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, dt) = (Theme::of(window), frame_time(self.drawn, cx));
        let media = media(self.sticker.sticker.clone());
        let scale = PICTURE / media.size.0.max(media.size.1).max(1.);
        let (wide, tall) = ((media.size.0 * scale).max(1.), (media.size.1 * scale).max(1.));
        let pixels = [wide, tall].map(|it| (it * window.scale_factor()).round() as u32);
        self.pictures.begin();
        let moving = self.pictures.show(&vec![], &media, ((pixels[0], pixels[1]), [0.; 4]), dt, cx.weak_entity(), cx);
        self.pictures.end(window);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let image = self.pictures.get(&media.item).and_then(|it| Some((it.image.clone()?, it.shown.get().clamp(0., 1.))));
        let image = image.map(|(image, shown)| gpui::img(image).w(px(wide)).h(px(tall)).opacity(shown));
        let (high, accent) = (theme.card_high, theme.accent);
        let chip = |id: SharedString, ring: FocusHandle| {
            div()
                .id(id)
                .role(Role::Button)
                .track_focus(&ring)
                .relative()
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style)
                .text_size(px(20.))
                .child(surface(13., move |over, window| (if over { mix(high, accent, 0.12) } else { high }, mix(clear(accent), accent, focused(&ring, window)))))
        };
        let mut emoji: Vec<AnyElement> = vec![];
        for (i, it) in self.emoji.iter().enumerate() {
            let id = format!("Remove {it}");
            let ring = focus(&id, window, cx);
            let one = chip(id.clone().into(), ring).aria_label(id).child(div().relative().child(it.clone()));
            emoji.push(one.on_click(cx.listener(move |this, _, _, cx| {
                this.emoji.remove(i);
                cx.notify();
            })).into_any_element());
        }
        if self.emoji.len() < MOST {
            let plus = svg().path(icon::morph::outlined::PLUS).relative().size(px(18.)).text_color(theme.text);
            let add = chip("Add an emoji".into(), focus("Add an emoji", window, cx)).aria_label("Add an emoji").child(plus);
            emoji.push(add.on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.pick(event.position(), window, cx))).into_any_element());
        }
        let label = |text: &'static str| div().mt(px(12.)).mb(px(5.)).px(px(2.)).text_size(px(12.)).line_height(px(16.)).text_color(theme.muted).child(text);
        let word = self.name.read(cx).text().split_whitespace().next().map_or("laughing".into(), str::to_lowercase);
        let [edit, cancel, save] = &self.buttons;
        let edit = button("Edit picture", false, edit, theme).on_click(cx.listener(|this, _, _, cx| {
            this.save(cx);
            cx.emit(EditPicture);
        }));
        let cancel = button("Cancel", false, cancel, theme).on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let save = button("Save", true, save, theme).w(px(96.)).on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        div()
            .id("sticker card")
            .role(Role::Dialog)
            .aria_label("Sticker")
            .track_focus(&self.around)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| next_within(&this.around, false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| next_within(&this.around, true, window, cx)))
            .w(px(WIDE))
            .p(px(10.))
            .child(div().h(px(PICTURE + 16.)).flex().items_center().justify_center().children(image))
            .child(label("Name"))
            .child(field(&self.name, theme, window, cx))
            .child(label("Emoji"))
            .child(div().flex().gap(px(6.)).children(emoji))
            .child(div().mt(px(10.)).px(px(2.)).text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(format!("Typing :{word} or one of these emoji suggests it.")))
            .child(div().mt(px(14.)).flex().gap(px(8.)).child(edit).child(div().flex_1()).child(cancel).child(save))
    }
}
