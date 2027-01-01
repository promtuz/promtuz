//! What each pack holds while stickers are moved around, and how that changes.

use pz::api::stickers::NamedSticker;
use pz::api::stickers::remove_from_sticker_tray;
use pz::api::stickers::sticker_packs;
use pz::api::stickers::sticker_tray;
use pz::api::stickers::named_stickers;
use common::proto::sticker::PACK_MAX_STICKERS;
use ui::emoji_called;

use crate::message::Id;

/// The pack id that stands for what was brought in and is in no pack yet.
pub const TRAY: [u8; 16] = [0; 16];

/// A sticker, and the pack it is in.
pub type Key = (Id, Id);

#[derive(Clone, PartialEq, Debug)]
pub struct Shelf {
    pub id:   Id,
    pub name: String,
    /// It can be changed.
    pub mine: bool,
    /// What is published of it. Nothing is before it has a sticker.
    pub base: Vec<Id>,
    pub all:  Vec<NamedSticker>,
}

impl Shelf {
    pub fn is_tray(&self) -> bool {
        self.id == TRAY
    }

    pub fn is_new(&self) -> bool {
        self.base.is_empty() && !self.is_tray()
    }

    pub fn room(&self) -> usize {
        PACK_MAX_STICKERS.saturating_sub(self.all.len())
    }

    pub fn has(&self, sticker: &Id) -> bool {
        self.all.iter().any(|it| it.sticker.id == *sticker)
    }
}

/// Which of these to publish next. One that loses a sticker waits for the pack that gets it, so that
/// it is always in one of them.
// ponytail: two that swap in the same moment don't wait for each other
pub fn next(shelves: &[Shelf], dirty: &[Id]) -> Option<usize> {
    let of = |id: &Id| shelves.iter().find(|it| it.id == *id);
    let waits = |id: &Id| {
        of(id).is_some_and(|from| {
            let mut gets = dirty.iter().filter(|it| *it != id).filter_map(of);
            gets.any(|to| from.base.iter().any(|it| !from.has(it) && to.has(it) && !to.base.contains(it)))
        })
    };
    dirty.iter().position(|id| !waits(id)).or((!dirty.is_empty()).then_some(0))
}

/// The tray, and the packs after it. Blocks.
pub fn load(first: bool) -> Vec<Shelf> {
    let packs = sticker_packs().into_iter().map(|it| {
        let all = named_stickers(it.pack.clone()).unwrap_or_default();
        Shelf { id: it.pack, name: it.name, mine: it.mine, base: ids(&all), all }
    });
    let packs: Vec<_> = packs.collect();
    // They were moved out, and the app was quit before they left the tray.
    let (out, all): (Vec<_>, Vec<_>) = sticker_tray().into_iter().partition(|it| packs.iter().any(|pack| pack.mine && pack.has(&it.sticker.id)));
    // Later, undo may bring them back.
    if first {
        remove_from_sticker_tray(ids(&out)).ok();
    }
    std::iter::once(Shelf { id: TRAY.to_vec(), name: "Just added".into(), mine: true, base: vec![], all }).chain(packs).collect()
}

pub fn ids(all: &[NamedSticker]) -> Vec<Id> {
    all.iter().map(|it| it.sticker.id.clone()).collect()
}

/// The packs that change when these go to another, which takes only as many as it has room for.
/// They stay where they are in packs of others, and when they are to be copied.
pub fn moved(shelves: &[Shelf], keys: &[Key], to: &Id, copy: bool) -> Vec<Shelf> {
    let Some(mut target) = shelves.iter().find(|it| it.id == *to).cloned() else { return vec![] };
    let mut gone: Vec<&Key> = vec![];
    for key in keys.iter().filter(|key| key.0 != *to) {
        let found = shelves.iter().find(|it| it.id == key.0).and_then(|it| it.all.iter().find(|it| it.sticker.id == key.1));
        let Some(sticker) = found else { continue };
        if !target.has(&key.1) {
            if target.room() == 0 {
                break;
            }
            target.all.push(sticker.clone());
        }
        gone.push(key);
    }
    let left = shelves.iter().filter(|it| it.mine && !copy).filter_map(|shelf| {
        let all: Vec<_> = shelf.all.iter().filter(|it| !gone.iter().any(|key| key.0 == shelf.id && key.1 == it.sticker.id)).cloned().collect();
        (all.len() < shelf.all.len()).then(|| Shelf { all, ..shelf.clone() })
    });
    let left: Vec<_> = left.collect();
    std::iter::once(target).filter(|it| shelves.iter().any(|old| old.id == it.id && old.all.len() < it.all.len())).chain(left).collect()
}

/// Without these.
pub fn without(shelves: &[Shelf], keys: &[Key]) -> Vec<Shelf> {
    let left = shelves.iter().filter(|it| it.mine && keys.iter().any(|key| key.0 == it.id));
    left.map(|it| Shelf { all: it.all.iter().filter(|one| !keys.iter().any(|key| key.0 == it.id && key.1 == one.sticker.id)).cloned().collect(), ..it.clone() }).collect()
}

/// As it is when these are put before what is at `at` of the others.
pub fn placed(all: &[NamedSticker], carried: &[Key], at: usize) -> Vec<NamedSticker> {
    let (held, mut rest): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|it| carried.iter().any(|key| key.1 == it.sticker.id));
    let at = at.min(rest.len());
    rest.splice(at..at, held);
    rest
}

/// Finds stickers by their name or emoji.
#[derive(Default)]
pub struct Query {
    text:  String,
    emoji: Vec<String>,
}

/// Some emoji are written with or without it.
fn bare(emoji: &str) -> String {
    emoji.replace('\u{FE0F}', "")
}

impl Query {
    pub fn new(text: &str) -> Self {
        let text = text.trim().to_lowercase();
        let mut emoji: Vec<_> = emoji_called(&text).into_iter().map(|(_, it)| bare(it)).collect();
        if !text.is_empty() && !text.is_ascii() {
            emoji.push(bare(&text));
        }
        Self { text, emoji }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn finds(&self, it: &NamedSticker) -> bool {
        let said = bare(&it.emoji);
        self.names(&it.name) || self.emoji.iter().any(|one| said.contains(one.as_str()))
    }

    /// Whether a word of the name begins with it, or all of it does.
    pub fn names(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        !self.text.is_empty() && (name.starts_with(&self.text) || name.split_whitespace().any(|word| word.starts_with(&self.text)))
    }
}

#[cfg(test)]
mod tests {
    use pz::api::stickers::StickerRecord;

    use super::*;

    fn shelf(id: u8, mine: bool, all: &[u8]) -> Shelf {
        let one = |&n: &u8| NamedSticker { sticker: StickerRecord { pack: vec![id; 16], id: vec![n], token: vec![], store: 0, width: 1, height: 1 }, name: String::new(), emoji: String::new() };
        Shelf { id: vec![id; 16], name: String::new(), mine, base: all.iter().map(|&n| vec![n]).collect(), all: all.iter().map(one).collect() }
    }

    fn says(shelves: Vec<Shelf>) -> Vec<(u8, Vec<u8>)> {
        shelves.iter().map(|it| (it.id[0], it.all.iter().map(|it| it.sticker.id[0]).collect())).collect()
    }

    #[test]
    fn a_pack_that_gets_one_goes_first() {
        let mut all = [shelf(1, true, &[1, 9]), shelf(2, true, &[2, 9]), shelf(3, true, &[3])];
        let sticker = all[0].all.remove(0);
        all[2].all.push(sticker);
        let dirty: Vec<Id> = [1, 2, 3].map(|n| vec![n; 16]).to_vec();
        assert_eq!(next(&all, &dirty[..1]), Some(0));
        assert_eq!(next(&all, &[dirty[0].clone(), dirty[2].clone()]), Some(1));
        all[2].base.push(vec![1]);
        assert_eq!(next(&all, &[dirty[0].clone(), dirty[2].clone()]), Some(0));
        assert_eq!(next(&all, &[]), None);
    }

    #[test]
    fn nothing_is_lost_on_the_way() {
        let all = [shelf(0, true, &[1, 2]), shelf(1, true, &[3, 4, 5]), shelf(2, true, &[5]), shelf(3, false, &[6, 7])];
        let key = |id: u8, n: u8| (vec![id; 16], vec![n]);
        let go = |keys: &[Key], to: u8, copy| says(moved(&all, keys, &vec![to; 16], copy));
        assert_eq!(go(&[key(1, 4), key(0, 1)], 2, false), [(2, vec![5, 4, 1]), (0, vec![2]), (1, vec![3, 5])]);
        assert_eq!(go(&[key(1, 4)], 2, true), [(2, vec![5, 4])]);
        // Packs of others keep theirs, and one that is there already isn't there twice.
        assert_eq!(go(&[key(3, 6)], 2, false), [(2, vec![5, 6])]);
        assert_eq!(go(&[key(1, 5)], 2, false), [(1, vec![3, 4])]);
        assert_eq!(go(&[key(1, 3)], 1, false), []);
        // What doesn't fit stays.
        let full = [shelf(1, true, &[201, 202]), shelf(2, true, &(0..99).collect::<Vec<_>>())];
        let went = says(moved(&full, &[key(1, 201), key(1, 202)], &vec![2; 16], false));
        assert_eq!((went[0].1.len(), &went[1]), (100, &(1, vec![202])));
        assert_eq!(says(without(&all, &[key(1, 3), key(3, 6)])), [(1, vec![4, 5])]);
    }

    #[test]
    fn carried_ones_go_where_they_are_put() {
        let all = shelf(1, true, &[1, 2, 3, 4, 5]).all;
        let put = |which: &[u8], at| -> Vec<u8> {
            let keys: Vec<_> = which.iter().map(|&n| (vec![1; 16], vec![n])).collect();
            placed(&all, &keys, at).iter().map(|it| it.sticker.id[0]).collect()
        };
        assert_eq!(put(&[1], 2), [2, 3, 1, 4, 5]);
        assert_eq!(put(&[4, 2], 0), [2, 4, 1, 3, 5]);
        assert_eq!(put(&[3], 99), [1, 2, 4, 5, 3]);
    }

    #[test]
    fn stickers_are_found_by_name_and_emoji() {
        let named = |name: &str, emoji: &str| NamedSticker { name: name.into(), emoji: emoji.into(), ..shelf(1, true, &[1]).all.remove(0) };
        let finds = |text: &str, it: &NamedSticker| Query::new(text).finds(it);
        assert!(finds("laugh", &named("Cat laughing", "")));
        assert!(finds("cat lau", &named("Cat laughing", "")));
        assert!(finds("joy", &named("", "🎉😂")));
        assert!(finds("❤", &named("", "❤️")));
        assert!(!finds("aughing", &named("Cat laughing", "")));
        assert!(!finds("", &named("", "")));
    }
}
