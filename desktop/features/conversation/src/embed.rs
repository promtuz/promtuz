//! What a link shows: below the message it is in, and above the text before it is sent.

use std::time::Duration;

use common::proto::mls_wire::LinkPreviewP;
use gpui::AnyElement;
use gpui::App;
use gpui::Bounds;
use gpui::Div;
use gpui::ContentMask;
use gpui::Context;
use gpui::FontWeight;
use gpui::MouseButton;
use gpui::Pixels;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::WeakEntity;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;
use pz::api::portable::is_app_link;
use pz::chats::preview;
use pz::chats::preview::Look;
use ui::Squircle;
use ui::Theme;
use ui::clear;
use ui::surface;

use crate::Conversation;
use crate::attach::STRIP;
use crate::bubble::rows;
use crate::composer;
use crate::composer::BANNER;
use crate::composer::Composer;
use crate::composer::cross;
use crate::media::Media;
use crate::media::Sort;
use crate::media::clock;
use crate::media::State;
use crate::message::Id;
use crate::message::links;
use crate::pictures::Pictures;
use crate::stage::Row;
use crate::tiles::picture;

pub const WIDE: f32 = 300.;
/// From its edge to what is in it, with the bar on the left.
pub const LEFT: f32 = 13.;
pub const SIDE: f32 = 8.;
const PICTURE: f32 = 68.;
const ROUND: f32 = 11.;
const GAP: f32 = 10.;
/// While it is written.
const REST: Duration = Duration::from_millis(700);

#[derive(Clone, PartialEq, Debug)]
pub struct Link {
    pub url:   String,
    pub title: SharedString,
    pub text:  SharedString,
    pub host:  SharedString,
    /// How it is looked up again, when it is one that was found here.
    found:     Option<LinkPreviewP>,
    media:     Option<Media>,
    large:     bool,
    color:     Option<Rgba>,
}

impl Link {
    /// One in a message, whose picture is read when it comes into view. `item` is the message with its author.
    pub fn of(it: LinkPreviewP, item: Id) -> Option<Self> {
        let host = preview::host(&it.url)?.into();
        // Anyone can send any numbers.
        let side = |it: u32| it.min(20_000) as f32;
        let media = (it.width > 0 && it.height > 0).then(|| Media {
            item,
            file: None,
            sort: if it.video && it.large { Sort::Video } else { Sort::Photo },
            name: SharedString::default(),
            mime: String::new(),
            bytes: 0,
            size: (side(it.width), side(it.height)),
            secs: it.secs,
            thumb: (!it.image.is_empty()).then(|| it.image.clone().into()),
            sticker: None,
            state: State::Here,
            fresh: false,
            local: None,
            link: true,
        });
        Some(Self { title: it.title.clone().into(), text: it.text.clone().into(), url: it.url.clone(), host, found: None, media, large: it.large, color: it.color.map(|it| rgb(it & 0xFFFFFF)) })
    }

    fn found(it: LinkPreviewP) -> Option<Self> {
        let item = it.url.clone().into_bytes();
        Some(Self { found: Some(it.clone()), ..Self::of(it, item)? })
    }
}

/// Where its parts are, from the bubble's corner.
#[derive(Clone, Copy)]
pub struct Place {
    pub all: Bounds<Pixels>,
    picture: Bounds<Pixels>,
    words:   Bounds<Pixels>,
    radii:   [f32; 4],
    meta:    f32,
}

/// Above the text field.
pub const SMALL: Place = {
    let side = Bounds { origin: gpui::Point { x: px(0.), y: px(0.) }, size: gpui::Size { width: px(32.), height: px(32.) } };
    Place { all: side, picture: side, words: side, radii: [8.; 4], meta: 0. }
};

impl Place {
    /// `meta` is the room the time takes at its end.
    pub fn new(link: &Link, at: (f32, f32), wide: f32, meta: f32, window: &Window) -> Self {
        let inside = wide - LEFT - SIDE;
        let picture = match &link.media {
            None => (0., 0.),
            Some(it) if link.large => (inside, (inside / (it.size.0 / it.size.1).clamp(1.2, 2.4)).round()),
            Some(_) => (PICTURE, PICTURE),
        };
        let (beside, above) = match picture {
            (0., _) => (0., 0.),
            _ if link.large => (0., picture.1 + 7.),
            _ => (PICTURE + GAP, 0.),
        };
        let title = rows(&link.title, 13., FontWeight::SEMIBOLD, inside - beside, window).min(2) as f32 * 17.;
        let text = rows(&link.text, 12., FontWeight::NORMAL, inside - beside, window).min(2) as f32 * 16.;
        let tall = (16. + title + text).max(if beside > 0. { PICTURE } else { 0. });
        Self {
            all: Bounds::new(point(px(at.0), px(at.1)), size(px(wide), px(above + tall + 2. * SIDE))),
            picture: Bounds::new(point(px(LEFT), px(SIDE)), size(px(picture.0), px(picture.1))),
            words: Bounds::new(point(px(LEFT + beside), px(SIDE + above)), size(px(inside - beside), px(tall))),
            radii: [9.; 4],
            meta,
        }
    }
}

/// What sets it apart from the message. Lighter under the mouse where it can be clicked.
pub fn back(bar: Rgba, tint: Rgba, clicks: bool) -> Div {
    let line = canvas(|_, _, _| (), move |bounds, _, window, _| edge(bounds, ROUND, bar, window)).absolute().size_full();
    div().absolute().child(surface(ROUND, move |over, _| (Rgba { a: if over && clicks { 0.15 } else { 0.1 }, ..tint }, clear(tint)))).child(line)
}

/// The bar down the left side of a box, in its corners.
pub fn edge(bounds: Bounds<Pixels>, round: f32, color: Rgba, window: &mut Window) {
    let mask = ContentMask { bounds: Bounds::new(bounds.origin, size(px(3.5), bounds.size.height)) };
    window.with_content_mask(Some(mask), |window| Squircle::new(bounds, px(round)).fill(color, window));
}

/// The site's own color, where it can be seen on this.
fn seen(color: Option<Rgba>, on: Rgba) -> Option<Rgba> {
    let light = |it: Rgba| 0.3 * it.r + 0.59 * it.g + 0.11 * it.b;
    color.filter(|it| (light(*it) - light(on)).abs() > 0.15)
}

/// Reads its picture. Returns whether something still moves.
#[allow(clippy::too_many_arguments)]
pub fn see(
    pictures: &mut Pictures, chat: &Id, link: &Link, place: &Place, scale: f32, dt: f32, this: WeakEntity<Conversation>, cx: &mut App,
) -> bool {
    let Some(media) = &link.media else { return false };
    let side = place.picture.size.map(|side| (f32::from(side) * scale).round() as u32);
    pictures.show(chat, media, ((side.width, side.height), place.radii.map(|radius| radius * scale)), dt, this, cx)
}

impl Composer {
    /// What goes along with the message that is sent now.
    pub fn take_link(&mut self) -> Option<Look> {
        self.search = None;
        let (url, mut links) = (self.link.take()?, std::mem::take(&mut self.links));
        match links.remove(&url) {
            Some(known) => known.and_then(|it| it.found).map(Look::Found),
            None => Some(Look::Later(url)),
        }
    }
}

impl Conversation {
    /// Asks about the first link that is written and has something to show, once nothing is typed for a moment.
    pub(crate) fn look_up(&mut self, cx: &mut Context<Self>) {
        let composer = &mut self.composer;
        let plain = !composer.about.as_ref().is_some_and(|about| about.edit) && !composer.has_items();
        let url = plain.then(|| links(composer.field.read(cx).text()).into_iter().map(|it| it.1).filter(|url| !is_app_link(url)).take(5)
            .find(|url| !matches!(composer.links.get(url), Some(None)))).flatten();
        if url == composer.link {
            return;
        }
        composer.link.clone_from(&url);
        let chat = <[u8; 16]>::try_from(&*self.chat).ok();
        composer.search = url.filter(|url| !composer.links.contains_key(url)).zip(chat).map(|(url, chat)| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REST).await;
                let found = pz::state::core().spawn(preview::look(chat, url.clone())).await.ok().flatten().flatten();
                this.update(cx, |this, cx| {
                    this.composer.links.insert(url, found.and_then(Link::found));
                    this.look_up(cx);
                    cx.notify();
                })
                .ok();
            })
        });
    }

    fn shown(&self, media: &Media, place: &Place, tint: Rgba) -> Option<AnyElement> {
        let known = self.pictures.get(&media.item)?;
        let parts = picture(media, State::Here, place.radii, place.picture.size, known, tint);
        let at = place.picture;
        Some(div().absolute().left(at.left()).top(at.top()).w(at.size.width).h(at.size.height).children(parts).into_any_element())
    }

    pub(crate) fn embed(&self, row: &Row, shown: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (laid, message) = (row.laid.as_ref()?, &row.message);
        let (link, place) = (message.link.as_ref()?, laid.link?);
        let there = if row.leaving { (row.come.get() * 3. - 2.).max(0.) } else { shown };
        let ink = if message.ours { laid.theme.on_bubble_out } else { laid.theme.text };
        let tint = if message.ours { ink } else { laid.theme.accent };
        let line = |text: &SharedString, rows: usize| (!text.is_empty()).then(|| div().line_clamp(rows).text_ellipsis().child(text.clone()));
        let words = div()
            .absolute()
            .left(place.words.left())
            .top(place.words.top())
            .w(place.words.size.width)
            .h(place.words.size.height)
            .flex()
            .flex_col()
            .children(line(&link.title, 2).map(|it| it.text_size(px(13.)).line_height(px(17.)).font_weight(FontWeight::SEMIBOLD).text_color(ink)))
            .children(line(&link.text, 2).map(|it| it.text_size(px(12.)).line_height(px(16.)).text_color(Rgba { a: 0.7, ..ink })))
            .child(div().flex_1())
            .child(div().pr(px(place.meta + 8.)).truncate().text_size(px(12.)).line_height(px(16.)).text_color(tint).child(match &link.media {
                Some(media) if media.secs > 0 && !link.large => format!("{}, {}", link.host, clock(media.secs)).into(),
                _ => link.host.clone(),
            }));
        let on = if message.ours { laid.theme.bubble_out } else { laid.theme.bubble_in };
        let bar = seen(link.color, on).unwrap_or(tint);
        let (url, busy) = (link.url.clone(), row.leaving || self.picks.on());
        let all = div()
            .id("embed")
            .role(Role::Link)
            .aria_label(format!("{}, {}", link.host, link.title))
            .absolute()
            .left(place.all.left())
            .top(place.all.top())
            .w(place.all.size.width)
            .h(place.all.size.height)
            .opacity(there)
            .hover(|style| style)
            .child(back(bar, if message.ours { tint } else { bar }, !busy).size_full())
            .children(link.media.as_ref().and_then(|media| self.shown(media, &place, tint)))
            .child(words);
        Some(all.when(!busy, |all| {
            all.cursor_pointer().on_mouse_down(MouseButton::Left, composer::stay).on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
        })
        .into_any_element())
    }

    /// What the written link will show.
    pub(crate) fn link_strip(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let composer = &self.composer;
        let shown = composer.link_open.get();
        let link = composer.linked.as_ref().filter(|_| shown > 0.01)?;
        let line = |text: SharedString| div().w_full().truncate().line_height(px(16.)).text_size(px(12.5)).child(text);
        let title = if link.title.is_empty() { link.host.clone() } else { link.title.clone() };
        let words = div()
            .flex_1()
            .min_w_0()
            .child(line(title).font_weight(FontWeight::SEMIBOLD))
            .child(line(format!("{}, sent with your message", link.host).into()).text_color(theme.muted));
        let url = link.url.clone();
        let close = cross("no preview", "Send without preview", theme).on_click(cx.listener(move |this, _, _, cx| {
            this.composer.links.insert(url.clone(), None);
            this.look_up(cx);
            cx.notify();
        }));
        let image = link.media.as_ref().and_then(|media| self.shown(&Media { sort: Sort::Photo, ..media.clone() }, &SMALL, theme.accent));
        let image = match image {
            Some(image) => div().relative().flex_none().size(px(32.)).child(image),
            None => div().flex_none().w(px(2.5)).h(px(28.)).rounded(px(1.25)).bg(seen(link.color, theme.card).unwrap_or(theme.accent)),
        };
        let row = div()
            .absolute()
            .top(px(8. - (1. - shown) * 12.))
            .left(px(14.))
            .right(px(8.))
            .h(px(BANNER - 8.))
            .flex()
            .items_center()
            .gap(px(9.))
            .opacity(shown.clamp(0., 1.))
            .child(image)
            .child(words)
            .child(close);
        let top = composer.open.get() * BANNER + composer.strip.get() * STRIP;
        Some(div().absolute().top(px(top)).left_0().right_0().h(px(shown * BANNER + 4.)).overflow_hidden().child(row).into_any_element())
    }
}
