//! The photos of people and groups. Whatever shows an avatar gets them from here.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use gpui::App;
use gpui::AppContext as _;
use gpui::Global;
use gpui::RenderImage;
use gpui::Window;
use image::RgbaImage;

use crate::Motion;
use crate::cut;
use crate::frame_time;

/// How many are kept, some 40 KB each.
const ROOM: usize = 400;
const SIZES: [u32; 4] = [64, 96, 128, 256];

/// The photo behind a person's key or a group's id. May block.
type Read = fn(&[u8]) -> Option<RgbaImage>;

pub struct Faces {
    read: Read,
    all:  HashMap<Vec<u8>, Face>,
}

struct Face {
    image: Option<Arc<RenderImage>>,
    side:  u32,
    /// Over the letters.
    shown: Motion,
    drawn: Option<Instant>,
    seen:  Instant,
    busy:  bool,
    stale: bool,
}

impl Global for Faces {}

impl Faces {
    pub fn start(read: Read, cx: &mut App) {
        cx.set_global(Self { read, all: HashMap::new() });
    }

    /// Someone's changed. The old ones stay until the new ones are read.
    pub fn renew(cx: &mut App) {
        for face in cx.global_mut::<Self>().all.values_mut() {
            face.stale = true;
        }
        cx.refresh_windows();
    }

    /// One that can't be read yet.
    pub fn give(key: Vec<u8>, image: RgbaImage, cx: &mut App) {
        let now = cx.background_executor().now();
        if cx.has_global::<Self>() {
            let face = cx.global_mut::<Self>().all.entry(key.clone()).or_insert_with(|| Face::new(now));
            (face.busy, face.stale, face.side) = (true, false, SIZES[3]);
            face.shown.jump(1.);
            load(key, SIZES[3], move |_| Some(image), cx);
        }
    }
}

impl Face {
    fn new(seen: Instant) -> Self {
        Self { image: None, side: 0, shown: Motion::new(0., 160., 26.), drawn: None, seen, busy: false, stale: true }
    }
}

/// The photo, `side` pixels of the screen wide, and how far it has come in.
pub(crate) fn face(key: &[u8], side: f32, window: &Window, cx: &mut App) -> Option<(Arc<RenderImage>, f32)> {
    if !cx.has_global::<Faces>() {
        return None;
    }
    let side = SIZES.into_iter().find(|it| *it as f32 >= side).unwrap_or(SIZES[3]);
    let now = cx.background_executor().now();
    let drawn = cx.global::<Faces>().all.get(key).and_then(|face| face.drawn);
    let dt = frame_time(drawn, cx);
    let faces = cx.global_mut::<Faces>();
    let face = faces.all.entry(key.to_vec()).or_insert_with(|| Face::new(now));
    face.seen = now;
    let moving = face.image.is_some() && face.shown.step(1., dt);
    face.drawn = moving.then_some(now);
    let shown = face.image.clone().map(|image| (image, face.shown.get().clamp(0., 1.)));
    if (face.stale || face.side < side) && !face.busy {
        (face.busy, face.stale, face.side) = (true, false, side.max(face.side));
        load(key.to_vec(), face.side, faces.read, cx);
    }
    if moving {
        window.request_animation_frame();
    }
    shown
}

fn load(key: Vec<u8>, side: u32, read: impl FnOnce(&[u8]) -> Option<RgbaImage> + Send + 'static, cx: &mut App) {
    let image = cx.background_spawn({
        let key = key.clone();
        async move { cut(read(&key)?, (side, side), [side as f32 / crate::avatar::ROUND; 4]) }
    });
    cx.spawn(async move |cx| {
        let image = image.await.map(Arc::new);
        cx.update(|cx| {
            let Some(face) = cx.global_mut::<Faces>().all.get_mut(&key) else { return };
            face.busy = false;
            if image.is_none() {
                face.shown.jump(0.);
            }
            let changed = image.is_some() || face.image.is_some();
            let gone = std::mem::replace(&mut face.image, image);
            // One that changed while this was read is read again by the next frame.
            if changed || face.stale {
                cx.refresh_windows();
            }
            for image in gone.into_iter().chain(spare(cx)) {
                cx.drop_image(image, None);
            }
        });
    })
    .detach();
}

/// Those not seen for longest, once there are too many.
fn spare(cx: &mut App) -> Vec<Arc<RenderImage>> {
    let all = &mut cx.global_mut::<Faces>().all;
    let mut kept: Vec<_> = all.iter().filter(|(_, face)| face.image.is_some()).map(|(key, face)| (face.seen, key.clone())).collect();
    let over = kept.len().saturating_sub(ROOM);
    if over == 0 {
        return vec![];
    }
    kept.sort();
    kept.into_iter().take(over).filter_map(|(_, key)| all.remove(&key)?.image).collect()
}
