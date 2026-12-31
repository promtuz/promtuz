//! What a message holds besides its words, and where that goes in its bubble.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::Bounds;
use gpui::Pixels;
use gpui::SharedString;
use gpui::point;
use gpui::px;
use gpui::size;
use pz::api::media::FollowingRecord;
use pz::api::media::MediaRecord;
use pz::api::media::estimated_video_size;
use pz::api::stickers::StickerRecord;
use pz::transfer::is_paused;
use pz::transfer::is_wanted;
use pz::transfer::store;
use session::outbox;
use session::outbox::Source;

use ui::amount;
use crate::message::Id;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sort {
    Photo,
    Video,
    File,
    Voice,
    Sticker,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    /// Its sender is still getting it ready, and how much of it is, when that is us.
    Preparing(f32),
    /// Its sender is still getting it ready, and it can be had as that goes on.
    Growing,
    Away,
    /// By us or by our own network, with how much of it is here.
    Paused(f32),
    Connecting,
    /// Until its sender is online.
    Held,
    /// How much of it is here.
    Coming(f32),
    Failed,
    Here,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Media {
    /// The message it came with. Every picture of an album has its own.
    pub item:  Id,
    /// `None` for one that is inside its message.
    pub file:  Option<[u8; 32]>,
    pub sort:  Sort,
    pub name:  SharedString,
    pub mime:  String,
    pub bytes: u64,
    pub size:  (f32, f32),
    pub secs:  u32,
    /// A small picture of it, or how loud a voice message is from start to end.
    pub thumb: Option<Arc<[u8]>>,
    pub sticker: Option<StickerRecord>,
    pub state: State,
    /// A voice message that wasn’t played yet.
    pub fresh: bool,
    /// Ours, before core has it.
    pub local: Option<Source>,
    /// What a link in the message shows.
    pub link:  bool,
}

/// Around the pictures in a bubble, and between those of an album.
pub const EDGE: f32 = 3.;
const GAP: f32 = 2.;
/// A file's height.
pub const FILE: f32 = 44.;
const WIDEST: f32 = 400.;
const TALLEST: f32 = 430.;
const STICKER: f32 = 176.;

impl Media {
    /// `None` for what has no look of its own yet.
    pub fn of(it: MediaRecord, private: bool) -> Option<Self> {
        let pictured = it.width > 0 && it.height > 0 || it.thumb.is_some();
        let sort = match it.kind {
            1 => Sort::Photo,
            2 if it.mime.starts_with("image/") && pictured => Sort::Photo,
            2 if it.mime.starts_with("video/") && pictured => Sort::Video,
            2 => Sort::File,
            3 => Sort::Voice,
            4 if it.sticker.is_some() => Sort::Sticker,
            _ => return None,
        };
        let out = it.file_id.is_none().then(|| outbox::get(&it.dispatch_id)).flatten();
        let file = it.file_id.as_deref().and_then(|id| id.try_into().ok());
        let have = it.transfer_have as f32 / it.transfer_total.max(1) as f32;
        let state = match it.transfer_state {
            _ if it.kind != 2 => State::Here,
            _ if it.file_id.is_none() => State::Preparing(out.as_ref().map_or(0., |out| out.part)),
            store::DONE if private || it.local_path.is_some() => State::Here,
            store::ACTIVE => State::Coming(have),
            store::FAILED => State::Failed,
            store::HELD if file.as_ref().is_some_and(is_paused) => State::Away,
            store::HELD => State::Held,
            store::CONNECTING => State::Connecting,
            _ if file.as_ref().is_some_and(is_wanted) => State::Connecting,
            _ => State::Away,
        };
        let state = match state {
            State::Away if it.transfer_have > 0 => State::Paused(have),
            state => state,
        };
        // Anyone can send any numbers.
        let (wide, tall) = it.sticker.as_ref().map_or((it.width, it.height), |it| (it.width, it.height));
        let side = |it: u32| if it == 0 { 1200. } else { it.min(20_000) as f32 };
        Some(Self {
            item: it.dispatch_id,
            file,
            sort,
            name: file_name(&it.name).into(),
            mime: it.mime,
            bytes: it.size,
            size: (side(wide), side(tall)),
            secs: if it.kind == 3 { it.duration_ms.div_ceil(1000) } else { it.duration_ms / 1000 },
            thumb: it.thumb.map(Into::into),
            sticker: it.sticker,
            state,
            fresh: false,
            local: out.map(|out| out.source),
            link: false,
        })
    }

    /// What only the chat it came to knows: whether it was played, and how far we follow its sender.
    pub fn arrived(&mut self, unplayed: &HashSet<Id>, following: &[FollowingRecord]) {
        self.fresh = self.sort == Sort::Voice && unplayed.contains(&self.item);
        if self.mime != "video/mp4" || self.sort != Sort::Video || self.file.is_some() || self.local.is_some() {
            return;
        }
        self.state = match following.iter().find(|it| it.dispatch_id == self.item) {
            Some(it) => {
                let (wide, tall) = self.size;
                self.bytes = estimated_video_size(wide as u32, tall as u32, self.secs * 1000).max(1);
                if it.active { State::Coming((it.bytes as f32 / self.bytes as f32).min(0.99)) } else { State::Held }
            },
            None => State::Growing,
        };
    }

    pub fn is_picture(&self) -> bool {
        !matches!(self.sort, Sort::File | Sort::Voice)
    }

    /// In a word, where it isn't shown itself.
    pub fn word(&self) -> &str {
        match self.sort {
            Sort::Photo => "Photo",
            Sort::Video => "Video",
            Sort::Voice => "Voice message",
            Sort::Sticker => "Sticker",
            Sort::File => &self.name,
        }
    }

    /// The line below a file's name.
    pub fn note(&self, state: State) -> String {
        if self.sort == Sort::Voice {
            return clock(self.secs);
        }
        let all = amount(self.bytes);
        match state {
            State::Failed if self.file.is_none() => "Couldn’t send".into(),
            State::Preparing(0.) => "Getting ready".into(),
            State::Growing => "Still being prepared".into(),
            State::Connecting => "Connecting".into(),
            State::Held => "Waiting for the sender".into(),
            State::Failed => "Couldn’t download".into(),
            State::Coming(part) | State::Preparing(part) => format!("{} of {all}", amount((self.bytes as f64 * part as f64) as u64)),
            State::Paused(part) => format!("Paused at {:.0}%", part * 100.),
            State::Away | State::Here => all,
        }
    }
}

/// Without what would make it look like another one, or lead elsewhere when it is saved.
pub fn file_name(name: &str) -> String {
    let hidden = |c: &char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}');
    let name: String = name.chars().filter(|c| !hidden(c)).map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let name = name.trim().trim_start_matches('.').trim_end_matches(['.', ' ']);
    // Systems stop at 255 bytes, and what it is stays at the end.
    let end = name.rfind('.').filter(|at| name.len() - at <= 16).unwrap_or(name.len());
    let start: String = name[..end].char_indices().take_while(|(at, c)| at + c.len_utf8() <= 180).map(|(_, c)| c).collect();
    if name.is_empty() { "File".into() } else { start + &name[end..] }
}

pub fn clock(secs: u32) -> String {
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
}

/// Where one picture or file is, from its bubble's corner.
#[derive(Clone, Copy)]
pub struct Tile {
    pub bounds: Bounds<Pixels>,
    /// Clockwise from the top right.
    pub radii:  [f32; 4],
}

/// The pictures at the top, the files below them, in a bubble at most `most` wide. Returns the
/// bubble's width and where the last of them ends.
pub fn place(media: &[Media], top: f32, words: bool, files: f32, most: f32) -> (Vec<Tile>, f32, f32) {
    let ratios: Vec<f32> = media.iter().filter(|it| it.is_picture()).map(|it| it.size.0 / it.size.1).collect();
    let most = most.min(WIDEST) - 2. * EDGE;
    let sticker = media.iter().any(|it| it.sort == Sort::Sticker);
    let (wide, cells) = match &ratios[..] {
        [] => (0., vec![]),
        [ratio] if sticker => {
            let ratio = ratio.clamp(0.3, 3.);
            ((STICKER * ratio.min(1.)).min(most), vec![[0., 0., 1., 1. / ratio]])
        },
        [ratio] => {
            let ratio = ratio.clamp(0.45, 2.6);
            let own = media.iter().find(|it| it.is_picture()).map_or(most, |it| it.size.0);
            let least = if words || media.len() > 1 { 260. } else { 150. };
            let wide = (TALLEST * ratio).min(own).max(least).min(most);
            (wide, vec![[0., 0., 1., (1. / ratio).min(TALLEST / wide)]])
        },
        _ => (most, album(&ratios)),
    };
    let tall = cells.iter().map(|[_, y, _, h]| y + h).fold(0., f32::max);
    let mut cells = cells.into_iter().map(|[x, y, w, h]| {
        let (right, below) = (x + w > 0.999, y + h > tall - 0.001);
        let (left, above) = (x < 0.001, y < 0.001);
        let round = |outer: bool| if sticker { 0. } else if outer { 13. } else { 4. };
        let gap = |last: bool| if last { 0. } else { GAP };
        let bounds = Bounds::new(point(px(EDGE + x * wide), px(top + y * wide)), size(px(w * wide - gap(right)), px(h * wide - gap(below))));
        Tile { bounds, radii: [round(right && above), round(right && below), round(left && below), round(left && above)] }
    });
    let mut end = top + tall * wide;
    let bubble = if wide > 0. { wide + 2. * EDGE } else { files };
    let tiles = media.iter().filter_map(|it| {
        if it.is_picture() {
            return cells.next();
        }
        end += 8.;
        let bounds = Bounds::new(point(px(10.), px(end)), size(px(bubble - 20.), px(FILE)));
        end += FILE;
        Some(Tile { bounds, radii: [12.; 4] })
    });
    (tiles.collect(), bubble, end)
}

/// Left, top, width and height of each, where the whole is 1 wide. Rows, or the first one large
/// beside the others: whichever is closest to a square without tiny ones.
fn album(ratios: &[f32]) -> Vec<[f32; 4]> {
    let ratios: Vec<f32> = ratios.iter().map(|it| it.clamp(0.6, 2.)).collect();
    let rows = |split: &[usize]| {
        let (mut cells, mut y, mut from) = (vec![], 0., 0);
        for count in split {
            let row = &ratios[from..from + count];
            let (tall, mut x) = (1. / row.iter().sum::<f32>(), 0.);
            for ratio in row {
                cells.push([x, y, ratio * tall, tall]);
                x += ratio * tall;
            }
            (y, from) = (y + tall, from + count);
        }
        cells
    };
    if ratios.len() > 10 {
        let mut split: Vec<usize> = ratios.chunks(3).map(<[f32]>::len).collect();
        if let [.., before, last @ 1] = &mut split[..] {
            (*before, *last) = (2, 2);
        }
        return rows(&split);
    }
    let mut splits = vec![vec![]];
    let mut all = vec![];
    while let Some(split) = splits.pop() {
        let left = ratios.len() - split.iter().sum::<usize>();
        if left == 0 {
            all.push(rows(&split));
        }
        splits.extend((1..=left.min(3)).map(|next| [&split[..], &[next]].concat()));
    }
    if (3..=4).contains(&ratios.len()) {
        let stack: f32 = ratios[1..].iter().map(|it| 1. / it).sum();
        let wide = 1. / (1. + ratios[0] * stack);
        let mut y = 0.;
        let beside = ratios[1..].iter().map(|it| {
            y += wide / it;
            [1. - wide, y - wide / it, wide, wide / it]
        });
        all.push([[0., 0., 1. - wide, wide * stack]].into_iter().chain(beside).collect());
    }
    let cost = |cells: &Vec<[f32; 4]>| {
        let tall = cells.iter().map(|it| it[1] + it[3]).fold(0., f32::max);
        let least = cells.iter().map(|it| it[2].min(it[3])).fold(1., f32::min);
        (tall - 1.).abs() + (0.24 - least).max(0.) * 6.
    };
    all.into_iter().min_by(|a, b| cost(a).total_cmp(&cost(b))).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn albums_fill_their_box_without_overlaps() {
        for n in 2..=25 {
            for ratio in [0.1, 0.7, 1., 1.6, 9.] {
                let ratios: Vec<f32> = (0..n).map(|i| if i % 3 == 0 { ratio } else { 1.3 }).collect();
                let cells = album(&ratios);
                assert_eq!(cells.len(), n);
                let tall = cells.iter().map(|it| it[1] + it[3]).fold(0., f32::max);
                let area: f32 = cells.iter().map(|it| it[2] * it[3]).sum();
                assert!((area - tall).abs() < 0.001, "{n} {ratio}: {area} of {tall}");
                assert!(cells.iter().all(|it| it[2].min(it[3]) > 0.12), "{n} {ratio}: {cells:?}");
            }
        }
    }

    #[test]
    fn names_from_others_are_safe_to_save() {
        assert_eq!(file_name("../../.ssh/config"), "_.._.ssh_config");
        assert_eq!(file_name("cv\u{202E}fdp.exe"), "cvfdp.exe");
        assert_eq!(file_name(" ... "), "File");
        let long = file_name(&("ä".repeat(400) + ".pdf"));
        assert!(long.len() < 200 && long.ends_with("ä.pdf"));
        assert_eq!([0, 999, 1000, 9_960, 2_400_000, 5_000_000_000].map(amount), ["0 B", "999 B", "1.0 KB", "10 KB", "2.4 MB", "5.0 GB"]);
    }
}
