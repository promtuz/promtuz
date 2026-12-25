use std::borrow::Cow;

use gpui::AssetSource;
use gpui::Result;
use gpui::SharedString;

/// The SVGs components and features name by path.
pub struct Assets;

pub const LOGO: &str = "logo.svg";

macro_rules! icons {
    ($($name:ident = $file:literal,)*) => {
        pub mod icon {
            $(pub const $name: &str = $file;)*
        }

        const FILES: &[(&str, &[u8])] = &[
            (LOGO, include_bytes!("../../../design/logo.svg")),
            $((icon::$name, include_bytes!(concat!("../../../design/icons/", $file))),)*
        ];
    };
}

icons! {
    BOOKMARK_FILLED = "filled/i_bookmark.svg",
    BROOM = "outlined/oi_broom.svg",
    CHECK = "outlined/oi_check.svg",
    CHECK_CIRCLE = "outlined/oi_check_circle.svg",
    CHEVRON_DOWN = "outlined/morph/oi_chevron_down.svg",
    CHEVRON_LEFT = "outlined/morph/oi_chevron_left.svg",
    CHEVRON_RIGHT = "outlined/morph/oi_chevron_right.svg",
    CHEVRON_UP = "outlined/morph/oi_chevron_up.svg",
    CLOCK = "outlined/oi_clock.svg",
    CLOSE = "outlined/morph/oi_close.svg",
    COPY = "outlined/oi_copy.svg",
    DOWNLOAD = "outlined/oi_download.svg",
    EDIT = "outlined/oi_edit.svg",
    EXPORT = "outlined/oi_export.svg",
    EXTERNAL_LINK = "outlined/oi_external_link.svg",
    FILE = "outlined/oi_file_attachment.svg",
    FORWARD = "outlined/oi_forward.svg",
    INFO = "outlined/oi_info.svg",
    LAPTOP = "outlined/oi_laptop.svg",
    LINK = "outlined/oi_link.svg",
    LOCK = "outlined/oi_lock.svg",
    MESSAGE_CHECK = "outlined/oi_message_check.svg",
    PAPERCLIP = "outlined/oi_paperclip.svg",
    PIN = "outlined/oi_pin.svg",
    PIN_FILLED = "filled/i_pin.svg",
    PLUS = "outlined/morph/oi_plus.svg",
    REFRESH = "outlined/oi_refresh.svg",
    REPLY = "outlined/oi_reply.svg",
    SEARCH = "outlined/oi_search.svg",
    SEND = "filled/i_send.svg",
    SMILE = "outlined/oi_smile.svg",
    TRASH = "outlined/oi_trash.svg",
    UNPIN = "outlined/oi_unpin.svg",
    USER_ADD = "outlined/oi_user_add.svg",
    USER_SLASH = "outlined/oi_user_slash.svg",
    VIDEO_FILLED = "filled/i_video.svg",
    VOLUME = "outlined/oi_volume.svg",
    VOLUME_OFF = "outlined/oi_volume_off.svg",
    VOLUME_OFF_FILLED = "filled/i_volume_off.svg",
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
