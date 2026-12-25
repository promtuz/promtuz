//! How the app looks, kept outside of core: the first frame needs it before core is there.

use std::path::Path;
use std::path::PathBuf;

use gpui::App;
use gpui::Global;
use gpui::Rgba;
use gpui::Window;
use gpui::rgb;
use ui::Look;

struct Kept {
    file:   PathBuf,
    hidden: bool,
}

impl Global for Kept {}

/// Before the first window opens.
pub fn start(dir: &Path, cx: &mut App) {
    let file = dir.join("look");
    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    let (look, hidden) = read(&kept);
    look.set(cx);
    if hidden {
        platform::hide_from_capture(true);
    }
    cx.set_global(Kept { file, hidden });
}

/// The theme, the colour, the size of text, and `hidden` when screenshots leave the app out.
fn read(kept: &str) -> (Look, bool) {
    let mut words = kept.split_whitespace();
    let dark = match words.next() {
        Some("dark") => Some(true),
        Some("light") => Some(false),
        _ => None,
    };
    let color = words.next().and_then(|it| u32::from_str_radix(it, 16).ok()).map(rgb);
    let scale = words.next().and_then(|it| it.parse().ok()).filter(|it| (0.5..=2.).contains(it)).unwrap_or(1.);
    (Look { dark, color, scale }, words.next() == Some("hidden"))
}

fn line(look: Look, hidden: bool) -> String {
    let dark = look.dark.map_or("system", |dark| if dark { "dark" } else { "light" });
    let color = look.color.map_or("own".into(), |it| format!("{:06x}", u32::from(it) >> 8));
    format!("{dark} {color} {} {}", look.scale, if hidden { "hidden" } else { "seen" })
}

pub(crate) fn keep(cx: &App) {
    let kept = cx.global::<Kept>();
    if let Err(error) = std::fs::write(&kept.file, line(Look::get(), kept.hidden)) {
        eprintln!("how the app looks wasn't kept: {error}");
    }
}

pub(crate) fn set(look: Look, window: &Window, cx: &mut App) {
    look.fade(window, cx);
    keep(cx);
}

/// While a slider moves, without a fade. `keep` it once it is let go.
pub(crate) fn try_out(look: Look, cx: &mut App) {
    look.set(cx);
    cx.refresh_windows();
}

/// Whether screenshots and shared screens leave the app out.
pub(crate) fn is_hidden(cx: &App) -> bool {
    cx.global::<Kept>().hidden
}

pub(crate) fn set_hidden(hidden: bool, cx: &mut App) {
    if is_hidden(cx) != hidden {
        cx.global_mut::<Kept>().hidden = hidden;
        platform::hide_from_capture(hidden);
        keep(cx);
    }
}

/// The app's own blue, and others that go with nothing in particular.
pub(crate) fn colors() -> [Option<Rgba>; 8] {
    let others = [0x00A896, 0x2FA84F, 0xD99A00, 0xF0702A, 0xE5484D, 0xD6409F, 0x8E4EC6];
    let mut all = [None; 8];
    for (to, color) in all[1..].iter_mut().zip(others) {
        *to = Some(rgb(color));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_reads_back_and_anything_else_is_the_default() {
        for look in [
            Look { dark: None, color: None, scale: 1. },
            Look { dark: Some(true), color: Some(rgb(0x00A896)), scale: 1.25 },
        ] {
            assert!(read(&line(look, true)) == (look, true));
        }
        assert!(read("dark zz 99").0 == Look { dark: Some(true), color: None, scale: 1. });
        assert!(read("") == (Look { dark: None, color: None, scale: 1. }, false));
    }
}
