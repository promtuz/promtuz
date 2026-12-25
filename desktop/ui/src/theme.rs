use std::sync::RwLock;
use std::time::Duration;

use gpui::App;
use gpui::Global;
use gpui::Rgba;
use gpui::Task;
use gpui::Window;
use gpui::WindowAppearance;

use crate::mix;

macro_rules! roles {
    ($($role:ident,)*) => {
        /// The same roles and values as Android's `PromtuzColors`.
        #[derive(Clone, Copy, PartialEq)]
        pub struct Theme {
            pub(crate) scale: f32,
            $(pub $role: Rgba,)*
        }

        impl Theme {
            fn toward(&self, to: &Self, t: f32) -> Self {
                Self { scale: to.scale, $($role: mix(self.$role, to.$role, t),)* }
            }
        }
    };
}

roles! {
    page,
    grouped_page,
    card,
    card_high,
    divider,
    text,
    muted,
    accent,
    accent_fill,
    switch_off,
    thumb_off,
    danger,
    success,
    warn,
    warn_bg,
    glass_edge,
    bubble_out,
    on_bubble_out,
    bubble_in,
    wallpaper,
}

/// What the person chose.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    /// Follows the system without one.
    pub dark:  Option<bool>,
    /// The app's own blue without one.
    pub color: Option<Rgba>,
    /// Of the text in chats.
    pub scale: f32,
}

struct Shown {
    look:   Look,
    themes: [Theme; 2],
    /// Between two themes.
    now:    Option<Theme>,
}

static SHOWN: RwLock<Shown> =
    RwLock::new(Shown { look: Look { dark: None, color: None, scale: 1. }, themes: [LIGHT, DARK], now: None });

struct Fade(#[allow(dead_code)] Task<()>);

impl Global for Fade {}

const FADE: f32 = 0.25;

impl Theme {
    pub fn of(window: &Window) -> Self {
        let shown = SHOWN.read().unwrap();
        let system = match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => true,
            WindowAppearance::Light | WindowAppearance::VibrantLight => false,
        };
        shown.now.unwrap_or(shown.themes[shown.look.dark.unwrap_or(system) as usize])
    }

    /// The light or the dark one, whichever is used.
    pub fn both() -> [Self; 2] {
        SHOWN.read().unwrap().themes
    }
}

impl Look {
    pub fn get() -> Self {
        SHOWN.read().unwrap().look
    }

    pub fn set(self, cx: &mut App) {
        if cx.has_global::<Fade>() {
            cx.remove_global::<Fade>();
        }
        let mut shown = SHOWN.write().unwrap();
        if shown.look.color != self.color {
            shown.themes = [LIGHT, DARK].map(|theme| self.color.map_or(theme, |color| theme.colored(color)));
        }
        // What is laid out for one theme is laid out again for another.
        for theme in &mut shown.themes {
            theme.scale = self.scale;
        }
        (shown.look, shown.now) = (self, None);
    }

    /// The colours of the old one turn into the new ones.
    pub fn fade(self, window: &Window, cx: &mut App) {
        let from = Theme::of(window);
        self.set(cx);
        let to = Theme::of(window);
        cx.refresh_windows();
        if cx.reduce_motion() {
            return;
        }
        SHOWN.write().unwrap().now = Some(from);
        let start = cx.background_executor().now();
        let task = cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let t = (cx.background_executor().now() - start).as_secs_f32() / FADE;
                let now = (t < 1.).then(|| from.toward(&to, t * t * (3. - 2. * t)));
                SHOWN.write().unwrap().now = now;
                cx.update(|cx| cx.refresh_windows());
                if now.is_none() {
                    return;
                }
            }
        });
        cx.set_global(Fade(task));
    }
}

/// How much larger than usual the text in chats is.
pub fn text_scale() -> f32 {
    Look::get().scale
}

const fn argb(hex: u32) -> Rgba {
    let [a, r, g, b] = hex.to_be_bytes();
    Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: a as f32 / 255.0 }
}

const DARK: Theme = Theme {
    scale: 1.,
    page: argb(0xFF101113),
    grouped_page: argb(0xFF101113),
    card: argb(0xFF1A1C1F),
    card_high: argb(0xFF232529),
    divider: argb(0xFF26282C),
    text: argb(0xFFECEDEF),
    muted: argb(0xFF8E9196),
    accent: argb(0xFF3CC8FF),
    accent_fill: argb(0xFF1C93F5),
    switch_off: argb(0xFF383A3F),
    thumb_off: argb(0xFF8E9196),
    danger: argb(0xFFEF6E6A),
    success: argb(0xFF58C08A),
    warn: argb(0xFFF3A35C),
    warn_bg: argb(0xFF3A2A1F),
    glass_edge: argb(0x14FFFFFF),
    bubble_out: argb(0xFF11384F),
    on_bubble_out: argb(0xFFE3F6FF),
    bubble_in: argb(0xFF1E2023),
    wallpaper: argb(0xFF101113),
};

const LIGHT: Theme = Theme {
    scale: 1.,
    page: argb(0xFFFFFFFF),
    grouped_page: argb(0xFFF1F2F4),
    card: argb(0xFFFFFFFF),
    card_high: argb(0xFFEAEBEE),
    divider: argb(0xFFE5E6E9),
    text: argb(0xFF111214),
    muted: argb(0xFF6B6F76),
    accent: argb(0xFF0079C7),
    accent_fill: argb(0xFF0A86E0),
    switch_off: argb(0xFFC9CCD1),
    thumb_off: argb(0xFFFFFFFF),
    danger: argb(0xFFD63B36),
    success: argb(0xFF249A5B),
    warn: argb(0xFFB9600F),
    warn_bg: argb(0xFFFFF1E5),
    glass_edge: argb(0x0F111214),
    bubble_out: argb(0xFFD6F1FF),
    on_bubble_out: argb(0xFF06324A),
    bubble_in: argb(0xFFFFFFFF),
    wallpaper: argb(0xFFE8EBEE),
};
