//! How a message looks: where its parts are, and how they are painted.

use std::ops::Range;
use std::rc::Rc;

use gpui::App;
use gpui::Bounds;
use gpui::ContentMask;
use gpui::Corners;
use gpui::FontWeight;
use gpui::PathBuilder;
use gpui::Pixels;
use gpui::Point;
use gpui::Rgba;
use gpui::SharedString;
use gpui::TextRun;
use gpui::UnderlineStyle;
use gpui::Window;
use gpui::fill;
use gpui::point;
use gpui::px;
use gpui::rgb;
use gpui::size;
use ui::Paragraph;
use ui::Squircle;
use ui::Theme;
use ui::avatar_color;
use ui::clear;
use ui::mix;

use crate::card;
use crate::embed;
use crate::find::found;
use crate::media::EDGE;
use crate::media::FILE;
use crate::media::Sort;
use crate::media::State;
use crate::media::Tile;
use crate::media::place;
use crate::voice;
use crate::message::Kind;
use crate::message::Message;
use crate::message::Sent;

pub const PAD: (f32, f32) = (12., 7.);
/// The picture beside a group's messages, and the space it takes.
pub const PICTURE: f32 = 30.;
const INDENT: f32 = 38.;
const RADIUS: f32 = 16.;
/// Where two messages of one author meet.
const NEAR: f32 = 5.;
const QUOTE: f32 = 42.;
const TICKS: f32 = 20.;
/// A reaction's height.
pub const CHIP: f32 = 25.;

/// Behind what is written on a picture.
pub const SHADE: Rgba = Rgba { r: 0., g: 0., b: 0., a: 0.5 };

/// A message laid out for a width.
pub struct Laid {
    pub within:  f32,
    pub named:   bool,
    pub theme:   Theme,
    pub left:    f32,
    pub size:    (f32, f32),
    pub text:    Paragraph,
    pub fold_at: Option<f32>,
    /// From the bubble's corner, like the others.
    pub at:      Point<Pixels>,
    name:        Option<Paragraph>,
    origin:      Option<(Paragraph, f32)>,
    quote:       Option<(Paragraph, Paragraph, f32)>,
    time:        Option<(Paragraph, Point<Pixels>)>,
    /// The reactions, from the bubble's corner.
    pub chips:   Vec<Bounds<Pixels>>,
    /// What it holds, in the order of its media.
    pub tiles:   Vec<Tile>,
    /// Where its card is.
    pub card:    Option<Bounds<Pixels>>,
    pub link:    Option<embed::Place>,
    /// The time lies on the last picture.
    over:        bool,
    kind:        Kind,
    ours:        bool,
}

/// How large the text is, and how tall a line of it.
pub fn font_size() -> f32 {
    (28. * ui::text_scale()).round() / 2.
}

pub fn row_height() -> f32 {
    (20. * ui::text_scale()).round()
}

fn run(len: usize, color: Rgba, weight: FontWeight, window: &Window) -> TextRun {
    let mut run = window.text_style().to_run(len);
    run.color = color.into();
    run.font.weight = weight;
    run
}

fn words(text: SharedString, font: f32, color: Rgba, weight: FontWeight, window: &Window) -> Paragraph {
    let run = run(text.len(), color, weight, window);
    Paragraph::new(text, px(font), px(16.), &[run], None, window)
}

/// How many rows it takes in this width.
pub fn rows(text: &SharedString, font: f32, weight: FontWeight, width: f32, window: &Window) -> usize {
    let run = run(text.len(), rgb(0), weight, window);
    if text.is_empty() { 0 } else { Paragraph::new(text.clone(), px(font), px(16.), &[run], Some(px(width)), window).rows() }
}

impl Laid {
    pub fn new(message: &Message, named: bool, within: f32, expanded: bool, window: &Window) -> Self {
        let theme = Theme::of(window);
        let kind = message.kind;
        let ink = match kind {
            Kind::Event => theme.muted,
            _ if message.ours => theme.on_bubble_out,
            _ => theme.text,
        };
        let faint = if message.ours && kind != Kind::Emoji { Rgba { a: 0.6, ..ink } } else { theme.muted };
        let indent = if message.from.is_some() { INDENT } else { 0. };
        let widest = ((within - indent) * 0.78).clamp(60., 480.);
        let (media, quiet) = (&message.media, message.text.is_empty() && !message.media.is_empty());
        let time = |color| words(message.time.clone(), 11., color, FontWeight::NORMAL, window);
        let meta = f32::from(time(faint).size().width) + if message.sent.is_some() { TICKS } else { 0. };
        let mut files = 0f32;
        for (i, it) in media.iter().enumerate().filter(|(_, it)| !it.is_picture()) {
            if it.sort == Sort::Voice {
                files = files.max(voice::width(it.secs).max(110. + meta) + 20.);
                continue;
            }
            let wide = |text: String, font, weight| f32::from(words(text.into(), font, ink, weight, window).size().width);
            let last = quiet && i + 1 == media.len();
            // As wide as it ever gets.
            let note = |state| wide(it.note(state), 12., FontWeight::NORMAL);
            let note = note(State::Coming(1.)).max(note(State::Held)) + if last { 12. + meta } else { 0. };
            files = files.max(wide(it.name.to_string(), font_size(), FontWeight::MEDIUM).max(note) + FILE + 30.);
        }
        let files = files.clamp(200f32.min(widest), 340f32.min(widest));
        let (_, wide, _) = place(media, 0., !quiet, files, widest);
        let pictured = media.iter().any(|it| it.is_picture());
        let most = if pictured { wide } else { widest } - 2. * PAD.0;

        let count = message.text.chars().filter(|c| *c as u32 > 0x2000 && *c != '\u{FE0F}' && *c != '\u{200D}').count();
        let (font, row) = match kind {
            Kind::Emoji if count < 2 => (52., 62.),
            Kind::Emoji => (38., 46.),
            Kind::Event => (12., 16.),
            _ => (font_size(), row_height()),
        };
        let weight = if matches!(kind, Kind::File | Kind::Call) { FontWeight::MEDIUM } else { FontWeight::NORMAL };
        let plain = |len| run(len, ink, weight, window);
        let (mut runs, mut from) = (vec![], 0);
        let (said, links) = if message.alone { (SharedString::default(), &[][..]) } else { (message.text.clone(), &message.links[..]) };
        for (link, _) in links {
            runs.push(plain(link.start - from));
            let line = UnderlineStyle { thickness: px(1.), color: None, wavy: false };
            runs.push(TextRun { underline: Some(line), color: theme.accent.into(), ..plain(link.len()) });
            from = link.end;
        }
        runs.push(plain(said.len() - from));
        runs.retain(|run| run.len > 0);
        let mut text = Paragraph::new(said, px(font), px(row), &runs, Some(px(most)), window);
        let fold = matches!(kind, Kind::Text | Kind::Media) && text.rows() > 10;
        if fold && !expanded {
            // Shape just the visible prefix for painting, selection and hit tests.
            // The original stays intact for copy, search, forwarding and editing.
            let end = text.index_at(point(px(0.), px(row * 8.)));
            let prefix = message.text[..end].trim_end_matches('\n');
            let mut left = prefix.len();
            for run in &mut runs {
                run.len = run.len.min(left);
                left -= run.len;
            }
            runs.retain(|it| it.len != 0);
            text = Paragraph::new(prefix.to_owned().into(), px(font), px(row), &runs, Some(px(most)), window);
        }
        let (mut wide, mut tall) = (f32::from(text.size().width), f32::from(text.size().height));
        if let Some(card) = message.card.as_ref().filter(|_| message.alone) {
            (wide, tall) = card::room(card);
            wide = wide.min(most);
        }

        let mut this = Self {
            within, named, theme, fold_at: None, left: 0., size: (0., 0.), text, at: point(px(PAD.0), px(PAD.1)), name: None, origin: None, quote: None,
            time: None, chips: vec![], tiles: vec![], card: None, link: None, over: false, kind, ours: message.ours,
        };
        if kind == Kind::Event {
            this.size = (wide + 2. * PAD.0, tall + 8.);
            this.left = (within - this.size.0) / 2.;
            this.at.y = px(4.);
            return this;
        }
        if kind == Kind::Typing {
            this.size = (54., row_height() + 2. * PAD.1);
            this.left = indent;
            return this;
        }

        let (mut inner, mut top) = (wide, PAD.1);
        if let Some(from) = message.from.as_ref().filter(|_| named && kind != Kind::Emoji) {
            let color = avatar_color(&from.key);
            let color = if theme.text.r > 0.5 { mix(color, rgb(0xFFFFFF), 0.4) } else { color };
            let name = words(from.name.clone(), 12.5, color, FontWeight::SEMIBOLD, window);
            inner = inner.max(f32::from(name.size().width).min(most));
            this.name = Some(name);
            top += 18.;
        }
        if let Some(origin) = &message.origin {
            let origin = words(origin.clone(), 12.5, faint, FontWeight::MEDIUM, window);
            inner = inner.max(f32::from(origin.size().width).min(most));
            this.origin = Some((origin, top));
            top += 18.;
        }
        if let Some(quote) = &message.quote {
            let color = if message.ours { ink } else { theme.accent };
            let name = words(quote.name.clone(), 12.5, color, FontWeight::SEMIBOLD, window);
            let line = words(quote.text.clone(), 12.5, faint, FontWeight::NORMAL, window);
            let wide = f32::from(name.size().width.max(line.size().width)) + 20.;
            inner = inner.max(wide.min(most));
            this.quote = Some((name, line, top + 1.));
            top += QUOTE + 5.;
        }
        let mut end = f32::from(this.text.end()) + 10. + meta;
        let mut bottom = top + tall;
        if message.alone {
            top += 2.;
            bottom = top + tall + 2.;
            this.card = Some(Bounds::new(point(px(PAD.0), px(top)), size(px(inner), px(tall))));
            end = 0.;
        }
        if !media.is_empty() {
            let bare = top == PAD.1;
            let (tiles, wide, below) = place(media, if bare && pictured { EDGE } else if bare { 0. } else { top }, !quiet, files, widest);
            (this.tiles, inner, bottom) = (tiles, inner.max(wide - 2. * PAD.0), below);
            this.over = quiet && message.given.is_empty() && media.last().is_some_and(|it| it.is_picture());
            if quiet {
                // Beside the note of the last file there is room.
                end = if media.last().is_some_and(|it| it.is_picture()) { f32::INFINITY } else { 0. };
            } else {
                top = below + 6.;
                bottom = top + tall;
            }
        }
        if this.over {
            this.size = (inner + 2. * PAD.0, bottom + EDGE);
            let at = point(px(this.size.0 - EDGE - 12. - meta), px(bottom - 21.));
            this.time = Some((time(rgb(0xFFFFFF)), at));
            this.left = if message.ours { within - this.size.0 } else { indent };
            return this;
        }
        if fold {
            this.fold_at = Some(bottom + 2.);
            bottom += 25.;
            inner = inner.max(80.);
            end = 86. + meta;
        }
        if let Some(card) = message.card.as_ref().filter(|_| !message.alone) {
            inner = inner.max(embed::WIDE.min(most));
            let (_, tall) = card::room(card);
            let at = point(px(PAD.0 - 3. + embed::LEFT), px(bottom + 6. + embed::SIDE));
            this.card = Some(Bounds::new(at, size(px(inner + 6. - embed::LEFT - embed::SIDE), px(tall))));
            bottom += 6. + tall + 2. * embed::SIDE;
            end = 0.;
        }
        if let Some(link) = &message.link {
            inner = inner.max(embed::WIDE.min(most));
            let place = embed::Place::new(link, (PAD.0 - 3., bottom + 6.), inner + 6., if message.given.is_empty() { meta } else { 0. }, window);
            bottom = f32::from(place.all.bottom());
            (this.link, end) = (Some(place), 0.);
        }
        if !message.given.is_empty() {
            let mut x = 0.;
            bottom += 6.;
            for it in &message.given {
                let count = if it.names.len() > 1 { 5. + 7.5 * it.names.len().to_string().len() as f32 } else { 0. };
                let wide = 33. + count;
                if x > 0. && x + wide > most {
                    (x, bottom) = (0., bottom + CHIP + 4.);
                }
                this.chips.push(Bounds::new(point(px(PAD.0 + x), px(bottom)), size(px(wide), px(CHIP))));
                x += wide + 4.;
                inner = inner.max(x - 4.);
            }
            bottom += CHIP + 1.;
            end = x + 6. + meta;
        }
        if end <= most {
            inner = inner.max(end);
        } else {
            inner = inner.max(meta);
            bottom += 15.;
        }
        this.at.y = px(top);
        this.size = (inner + 2. * PAD.0, bottom + PAD.1);
        this.time = Some((time(faint), point(px(PAD.0 + inner - meta), px(bottom - 14.))));
        let inside = match (&this.link, &message.card, &this.card) {
            _ if !message.given.is_empty() => None,
            (Some(link), ..) => Some(link.all.bottom_right() - point(px(embed::SIDE), px(embed::SIDE + 15.))),
            (None, Some(card), Some(at)) => {
                let (right, down) = card::time(card, f32::from(at.size.width));
                Some(at.origin + point(px(right), px(down)))
            },
            _ => None,
        };
        if let Some(at) = inside {
            this.time = Some((time(faint), at - point(px(meta), px(0.))));
        }
        this.left = if message.ours { within - this.size.0 } else { indent };
        this
    }

    /// The quote's box, from the bubble's corner.
    pub fn quote(&self) -> Option<Bounds<Pixels>> {
        let (_, _, top) = self.quote.as_ref()?;
        let width = px(self.size.0 - 2. * PAD.0 + 6.);
        Some(Bounds::new(point(px(PAD.0 - 3.), px(*top)), size(width, px(QUOTE))))
    }
}

/// A message as it is in one frame.
#[derive(Clone)]
pub struct Look {
    pub laid:     Rc<Laid>,
    /// The words it shows are of this one.
    pub text:     Rc<Laid>,
    pub near:     [f32; 2],
    /// How far the first and the second tick are drawn, and how blue they are.
    pub ticks:    [f32; 3],
    pub sent:     Option<Sent>,
    pub selected: Range<usize>,
    /// The words a search looks for, and how strongly they are marked.
    pub query:    SharedString,
    pub mark:     f32,
    /// 1 right after it was jumped to.
    pub lit:      f32,
    /// How much it still looks like the text field it came from.
    pub field:    f32,
    /// Seconds, for the dots.
    pub clock:    f32,
    /// 1 when it has fallen apart after it was deleted.
    pub gone:     f32,
}

impl Look {
    pub fn paint_box(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let theme = self.laid.theme;
        let (color, radii) = match self.laid.kind {
            Kind::Emoji => return,
            Kind::Event => (Rgba { a: 0.7, ..theme.bubble_in }, [12.; 4]),
            _ => {
                let [top, bottom] = self.near.map(|near| RADIUS + (NEAR - RADIUS) * near);
                let side = if self.laid.ours { [top, bottom, RADIUS, RADIUS] } else { [RADIUS, RADIUS, bottom, top] };
                (if self.laid.ours { theme.bubble_out } else { theme.bubble_in }, side)
            },
        };
        let color = mix(mix(color, theme.card, self.field), theme.accent, self.lit * 0.25);
        if self.gone > 0. {
            return self.paint_pieces(bounds.origin, color, window);
        }
        Squircle::uneven(bounds, radii).fill(color, window);
    }

    /// It breaks into small squares from its author's side, which drift up and shrink.
    fn paint_pieces(&self, at: Point<Pixels>, color: Rgba, window: &mut Window) {
        let (wide, tall) = self.laid.size;
        let side = (wide * tall / 400.).sqrt().max(9.);
        let (columns, rows) = ((wide / side).round().max(1.) as u32, (tall / side).round().max(1.) as u32);
        let (w, h) = (wide / columns as f32, tall / rows as f32);
        for (x, y) in (0..rows).flat_map(|y| (0..columns).map(move |x| (x, y))) {
            let chance = ui::noise(x as usize, y as usize);
            let along = (x as f32 + 0.5) / columns as f32;
            let late = 0.35 * if self.laid.ours { 1. - along } else { along } + 0.25 * chance;
            let gone = ((self.gone - late) / (1. - late)).clamp(0., 1.);
            if gone < 1. {
                let middle = point(px((x as f32 + 0.5) * w + (chance - 0.5) * 34. * gone), px((y as f32 + 0.5) * h - (14. + 30. * chance) * gone * gone));
                // Together they leave no gaps.
                let side = size(px((w + 0.5) * (1. - gone)), px((h + 0.5) * (1. - gone)));
                let radius = side.width.min(side.height) * 0.36 * (gone * 5.).min(1.);
                // The bubble's corners stay round.
                let (left, right, top, bottom) = (x == 0, x + 1 == columns, y == 0, y + 1 == rows);
                let round = |corner: bool| if corner { side.width.min(side.height) * (1. - 0.64 * gone) } else { radius };
                let radii = Corners {
                    top_left: round(left && top),
                    top_right: round(right && top),
                    bottom_left: round(left && bottom),
                    bottom_right: round(right && bottom),
                };
                window.paint_quad(fill(Bounds::centered_at(at + middle, side), Rgba { a: color.a * (1. - gone), ..color }).corner_radii(radii));
            }
        }
    }

    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let laid = &*self.laid;
        if laid.kind == Kind::Typing {
            return self.paint_dots(bounds, window);
        }
        let origin = bounds.origin;
        let theme = laid.theme;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let inside = Bounds::new(origin + point(px(PAD.0), px(0.)), bounds.size - size(px(2. * PAD.0), px(0.)));
            window.with_content_mask(Some(ContentMask { bounds: inside.dilate(px(4.)) }), |window| {
                if let Some(name) = &laid.name {
                    name.paint(origin + point(px(PAD.0), px(PAD.1)), window, cx);
                }
                if let Some((from, top)) = &laid.origin {
                    from.paint(origin + point(px(PAD.0), px(*top)), window, cx);
                }
                if let (Some((name, line, _)), Some(mut back)) = (&laid.quote, laid.quote()) {
                    back.origin += origin;
                    let tint = if laid.ours { theme.on_bubble_out } else { theme.accent };
                    Squircle::new(back, px(9.)).fill(Rgba { a: 0.1, ..tint }, window);
                    embed::edge(back, 9., tint, window);
                    let mask = ContentMask { bounds: back.inset(px(2.)) };
                    window.with_content_mask(Some(mask), |window| {
                        name.paint(back.origin + point(px(12.), px(5.)), window, cx);
                        line.paint(back.origin + point(px(12.), px(21.)), window, cx);
                    });
                }
            });
            let seen = laid.text.seen(origin + laid.at, window);
            let next = |mark: &Range<usize>| found(&laid.text.text, &self.query, mark.end).filter(|mark| mark.start < seen.end);
            // ponytail: finding each place walks its paragraph from the start, so no more than this.
            let marks = std::iter::successors(next(&(0..seen.start)), next).take(300);
            for mut part in marks.flat_map(|mark| laid.text.boxes(&mark)) {
                part.origin += origin + laid.at;
                let part = part.extend(gpui::Edges { left: px(1.5), right: px(1.5), ..Default::default() });
                window.paint_quad(fill(part, Rgba { a: self.mark, ..theme.accent }).corner_radii(px(5.)));
            }
            for mut part in laid.text.boxes(&self.selected) {
                part.origin += origin + laid.at;
                window.paint_quad(fill(part, Rgba { a: 0.3, ..theme.accent }));
            }
            self.text.text.paint(origin + laid.at, window, cx);
        });
    }

    /// It stays in its corner while the bubble changes size.
    pub fn paint_time(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some((time, at)) = &self.laid.time else { return };
        let moved = point(bounds.size.width - px(self.laid.size.0), bounds.size.height - px(self.laid.size.1));
        let at = bounds.origin + *at + moved;
        if self.laid.over {
            let wide = time.size().width + px(if self.sent.is_some() { TICKS } else { 0. });
            let pill = Bounds::new(at, size(wide, px(16.))).dilate(px(1.)).extend(gpui::Edges { left: px(5.), right: px(5.), ..Default::default() });
            Squircle::new(pill, px(7.)).fill(SHADE, window);
        }
        time.paint(at, window, cx);
        if self.sent.is_some() {
            self.paint_ticks(at + point(time.size().width + px(4.), px(2.)), window);
        }
    }

    fn paint_ticks(&self, at: Point<Pixels>, window: &mut Window) {
        let theme = self.laid.theme;
        let faint = match self.laid.kind {
            _ if self.laid.over => rgb(0xFFFFFF),
            Kind::Emoji => Rgba { a: 0.6, ..theme.muted },
            _ => Rgba { a: 0.6, ..theme.on_bubble_out },
        };
        if self.sent == Some(Sent::Failed) {
            line(&[(4., 2.), (12., 10.)], 1., at, theme.danger, window);
            return line(&[(12., 2.), (4., 10.)], 1., at, theme.danger, window);
        }
        let [first, second, read] = self.ticks.map(|it| it.clamp(0., 1.));
        // The accent of the light theme is too dark on a picture.
        let color = mix(faint, if self.laid.over { rgb(0x6FD3FF) } else { theme.accent }, read);
        if first < 1. {
            // Its hands become the tick.
            let away = mix(faint, clear(faint), first);
            let ring: Vec<_> = (0..=20).map(|i| (i as f32 / 20. * std::f32::consts::TAU).sin_cos()).collect();
            let ring: Vec<_> = ring.iter().map(|(x, y)| (9. + x * 4.8, 6. + y * 4.8)).collect();
            line(&ring, 1., at, away, window);
            line(&[(9., 3.2), (9., 6.), (11., 7.2)], 1., at, away, window);
        }
        let left = -3. * second;
        line(&[(4.5 + left, 6.6), (7.6 + left, 9.7), (13.6 + left, 2.6)], first, at, color, window);
        line(&[(7.6, 9.1), (8.2, 9.7), (14.4, 2.6)], second, at, color, window);
    }

    /// Three small squircles take turns to hop.
    fn paint_dots(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let muted = self.laid.theme.muted;
        for i in 0..3 {
            let wave = ((self.clock * 5.2 - i as f32 * 0.75).sin()).max(0.);
            let side = 6. + wave * 1.5;
            let middle = bounds.origin + point(px(17. + i as f32 * 10.), bounds.size.height / 2. - px(wave * 3.5));
            let dot = Bounds::centered_at(middle, size(px(side), px(side)));
            Squircle::new(dot, px(side / 2.6)).fill(Rgba { a: 0.45 + wave * 0.55, ..muted }, window);
        }
    }
}

/// The first `part` of a line through these points.
pub fn line(points: &[(f32, f32)], part: f32, at: Point<Pixels>, color: Rgba, window: &mut Window) {
    let long = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let mut left = part * points.windows(2).map(|p| long(p[0], p[1])).sum::<f32>();
    if left <= 0.01 {
        return;
    }
    let mut path = vec![points[0]];
    for pair in points.windows(2) {
        let t = (left / long(pair[0], pair[1])).min(1.);
        path.push((pair[0].0 + (pair[1].0 - pair[0].0) * t, pair[0].1 + (pair[1].1 - pair[0].1) * t));
        left -= long(pair[0], pair[1]);
        if left <= 0. {
            break;
        }
    }
    let points: Vec<_> = path.into_iter().map(|(x, y)| at + point(px(x), px(y))).collect();
    let mut stroke = PathBuilder::stroke(px(1.5));
    stroke.add_polygon(&points, false);
    if let Ok(path) = stroke.build() {
        window.paint_path(path, color);
    }
}
