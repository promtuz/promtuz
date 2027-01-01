//! Icons that move when something happens, from Lottie files.

use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::IntoElement;
use gpui::RenderImage;
use gpui::RenderOnce;
use gpui::Rgba;
use gpui::Window;
use gpui::canvas;
use gpui::prelude::*;
use gpui::px;
use image::Frame;
use image::RgbaImage;
use rasterlottie::Animation;
use rasterlottie::PreparedAnimation;
use rasterlottie::RenderConfig;
use rasterlottie::Renderer;

use crate::frame_time;

/// How long an icon tells that something is done.
const STAYS: Duration = Duration::from_millis(1600);

macro_rules! clips {
    ($($name:ident = $file:literal,)+) => {
        pub mod clip {
            $(pub const $name: super::Clip = super::Clip($file, include_str!(concat!("../../../design/icons/lottie/", $file, ".json")));)+
        }

        #[cfg(test)]
        const ALL: &[Clip] = &[$(clip::$name,)+];
    };
}

clips! {
    CHAT_LOCK = "chat_lock",
    COPY_DONE = "copy_done",
    MUTE = "mute",
    USER_ADDED = "user_added",
}

#[derive(Clone, Copy)]
pub struct Clip(&'static str, &'static str);

#[derive(Clone, Copy)]
pub enum Cue {
    /// At its end while this is so.
    While(bool),
    /// Went to its end since then, and stays there.
    Since(Option<Instant>),
    /// Went to its end then, and back after a moment.
    Told(Option<Instant>),
}

#[derive(IntoElement)]
pub struct Play {
    clip:  Clip,
    cue:   Cue,
    side:  f32,
    color: Rgba,
}

/// Starts out where it should be: only a change that is seen moves it.
pub fn play(clip: Clip, cue: Cue, side: f32, color: Rgba) -> Play {
    Play { clip, cue, side, color }
}

struct Reel {
    film:  PreparedAnimation,
    last:  f32,
    at:    f32,
    drawn: Option<Instant>,
    /// With what it shows: the place, the pixels it is wide, and the color.
    image: Option<((f32, f32, Rgba), Arc<RenderImage>)>,
}

impl Clip {
    fn film(self) -> Option<(PreparedAnimation, f32)> {
        let film = Animation::from_json_str(self.1).ok()?;
        let last = film.out_point - 1.;
        Some((Renderer::default().prepare(&film).ok()?, last))
    }
}

fn picture(film: &PreparedAnimation, at: f32, wide: f32, color: Rgba) -> Option<RenderImage> {
    let mut config = RenderConfig::default();
    config.scale = wide / 24.;
    let drawn = film.render_frame(at, config).ok()?;
    let mut image = RgbaImage::from_raw(drawn.width, drawn.height, drawn.pixels)?;
    let [b, g, r] = [color.b, color.g, color.r].map(|part| (part * 255.).round() as u8);
    for pixel in image.pixels_mut() {
        pixel.0 = [b, g, r, (pixel.0[3] as f32 * color.a) as u8];
    }
    Some(RenderImage::new([Frame::new(image)]))
}

impl RenderOnce for Play {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { clip, cue, side, color } = self;
        let wide = (side * window.scale_factor()).round();
        let now = cx.background_executor().now();
        let reel = window.use_keyed_state(clip.0, cx, |_, cx| {
            cx.on_release(|reel: &mut Option<Reel>, cx| {
                if let Some((_, image)) = reel.as_mut().and_then(|reel| reel.image.take()) {
                    cx.drop_image(image, None);
                }
            })
            .detach();
            clip.film().map(|(film, last)| Reel { film, last, at: f32::NAN, drawn: None, image: None })
        });
        let (image, old, moving) = reel.update(cx, |reel, cx| {
            let Some(reel) = reel else { return (None, None, false) };
            let since = |at: Option<Instant>| at.map_or(Duration::MAX, |at| now.saturating_duration_since(at));
            let (to, from) = match cue {
                Cue::While(on) => (on, on),
                Cue::Since(at) => (true, since(at) > STAYS),
                Cue::Told(at) => (since(at) < STAYS, false),
            };
            if reel.at.is_nan() {
                reel.at = if from { reel.last } else { 0. };
            }
            let by = frame_time(reel.drawn, cx) * 60.;
            let end = if to { reel.last } else { 0. };
            reel.at = if to { (reel.at + by).min(end) } else { (reel.at - by).max(end) };
            let moving = reel.at != end;
            reel.drawn = moving.then_some(now);
            let what = (reel.at, wide, color);
            let old = reel.image.take_if(|(shown, _)| *shown != what).map(|(_, image)| image);
            if reel.image.is_none() {
                reel.image = picture(&reel.film, reel.at, wide, color).map(|image| (what, Arc::new(image)));
            }
            // It goes back by itself.
            (reel.image.clone().map(|(_, image)| image), old, moving || matches!(cue, Cue::Told(_)) && to)
        });
        if let Some(old) = old {
            window.drop_image(old).ok();
        }
        if moving {
            window.request_animation_frame();
        }
        canvas(|_, _, _| (), move |bounds, _, window, _| {
            if let Some(image) = image {
                window.paint_image(bounds, bounds, Default::default(), image, 0, false).ok();
            }
        })
        .flex_none()
        .size(px(side))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_clip_draws_from_end_to_end() {
        for clip in ALL {
            let (film, last) = clip.film().expect(clip.0);
            for at in 0..=last as u32 {
                let image = picture(&film, at as f32, 48., gpui::rgb(0xFFFFFF)).expect(clip.0);
                let there = image.as_bytes(0).is_some_and(|bytes| bytes.chunks(4).any(|pixel| pixel[3] > 90));
                assert!(there, "{} is empty at {at}", clip.0);
            }
        }
    }
}
