use std::borrow::Cow;

use gpui::AssetSource;
use gpui::Result;
use gpui::SharedString;

/// The SVGs components and features name by path.
pub struct Assets;

pub const LOGO: &str = "logo.svg";

pub mod icon {
    pub const CHECK: &str = "oi_check.svg";
    pub const EDIT: &str = "oi_edit.svg";
    pub const LAPTOP: &str = "oi_laptop.svg";
}

const FILES: &[(&str, &[u8])] = &[
    (LOGO, include_bytes!("../../../design/logo.svg")),
    (icon::CHECK, include_bytes!("../../../design/icons/outlined/oi_check.svg")),
    (icon::EDIT, include_bytes!("../../../design/icons/outlined/oi_edit.svg")),
    (icon::LAPTOP, include_bytes!("../../../design/icons/outlined/oi_laptop.svg")),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
