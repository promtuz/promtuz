use std::borrow::Cow;

use gpui::AssetSource;
use gpui::Result;
use gpui::SharedString;

pub const LOGO: &str = "logo.svg";

const FILES: &[(&str, &[u8])] = &[(LOGO, include_bytes!("../../../design/logo.svg"))];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
