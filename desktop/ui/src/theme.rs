use gpui::Rgba;
use gpui::Window;
use gpui::WindowAppearance;

/// The same roles and values as Android's `PromtuzColors`.
pub struct Theme {
    pub page: Rgba,
    pub grouped_page: Rgba,
    pub card: Rgba,
    pub card_high: Rgba,
    pub divider: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_fill: Rgba,
    pub switch_off: Rgba,
    pub thumb_off: Rgba,
    pub danger: Rgba,
    pub success: Rgba,
    pub warn: Rgba,
    pub warn_bg: Rgba,
    pub glass_edge: Rgba,
    pub bubble_out: Rgba,
    pub on_bubble_out: Rgba,
    pub bubble_in: Rgba,
    pub wallpaper: Rgba,
}

impl Theme {
    pub fn of(window: &Window) -> &'static Self {
        match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => &DARK,
            WindowAppearance::Light | WindowAppearance::VibrantLight => &LIGHT,
        }
    }
}

const fn argb(hex: u32) -> Rgba {
    let [a, r, g, b] = hex.to_be_bytes();
    Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: a as f32 / 255.0 }
}

static DARK: Theme = Theme {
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

static LIGHT: Theme = Theme {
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
