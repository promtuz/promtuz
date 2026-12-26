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
    ANDROID_PHONE = "filled/i_android_phone.svg",
    ANDROID_TABLET = "filled/i_android_tablet.svg",
    BACKUP = "filled/i_chat_backup.svg",
    BELL = "filled/i_notifications.svg",
    BOOKMARK_FILLED = "filled/i_bookmark.svg",
    BROOM = "outlined/oi_broom.svg",
    CAMERA = "outlined/oi_camera.svg",
    CHECK = "outlined/oi_check.svg",
    CHECK_CIRCLE = "outlined/oi_check_circle.svg",
    CHEVRON_DOWN = "outlined/morph/oi_chevron_down.svg",
    CHEVRON_LEFT = "outlined/morph/oi_chevron_left.svg",
    CHEVRON_RIGHT = "outlined/morph/oi_chevron_right.svg",
    CHEVRON_UP = "outlined/morph/oi_chevron_up.svg",
    CLOCK = "outlined/oi_clock.svg",
    CLOSE = "outlined/morph/oi_close.svg",
    CODE = "filled/i_code.svg",
    CONNECTIONS = "filled/i_connections.svg",
    COPY = "outlined/oi_copy.svg",
    DESKTOP = "filled/i_desktop.svg",
    DEVICES = "filled/i_devices.svg",
    DOWNLOAD = "outlined/oi_download.svg",
    EDIT = "outlined/oi_edit.svg",
    ENCRYPTED = "filled/i_shield_lock.svg",
    EXPAND = "outlined/oi_expand.svg",
    EXPORT = "outlined/oi_export.svg",
    EXTERNAL_LINK = "outlined/oi_external_link.svg",
    EYE = "filled/i_eye.svg",
    FILE = "outlined/oi_file_attachment.svg",
    FORWARD = "outlined/oi_forward.svg",
    GEAR = "filled/i_settings.svg",
    IMAC = "filled/i_imac.svg",
    INFO = "outlined/oi_info.svg",
    IPAD = "filled/i_ipad.svg",
    IPHONE = "filled/i_iphone.svg",
    KEY = "filled/i_key.svg",
    LAPTOP = "outlined/oi_laptop.svg",
    LAPTOP_FILLED = "filled/i_laptop.svg",
    LINK = "outlined/oi_link.svg",
    LINUX_LAPTOP = "filled/i_linux_laptop.svg",
    LINUX_PC = "filled/i_linux_pc.svg",
    LOCK = "outlined/oi_lock.svg",
    LOCK_FILLED = "filled/i_lock.svg",
    MACBOOK = "filled/i_macbook.svg",
    MIC = "outlined/oi_mic.svg",
    MORE = "filled/i_more_vert.svg",
    MESSAGE_CHECK = "outlined/oi_message_check.svg",
    MESSAGE_TEXT = "outlined/oi_message_text.svg",
    PALETTE = "filled/i_palette.svg",
    PAPERCLIP = "outlined/oi_paperclip.svg",
    PAUSE = "filled/i_pause.svg",
    PIN = "outlined/oi_pin.svg",
    PIN_FILLED = "filled/i_pin.svg",
    PLAY = "filled/i_play.svg",
    PLUS = "outlined/morph/oi_plus.svg",
    REACH = "filled/i_comment_user.svg",
    REFRESH = "outlined/oi_refresh.svg",
    RELAY = "filled/i_relay.svg",
    REPLY = "outlined/oi_reply.svg",
    SEARCH = "outlined/oi_search.svg",
    SEND = "filled/i_send.svg",
    SMARTPHONE = "filled/i_smartphone.svg",
    SMILE = "outlined/oi_smile.svg",
    STORAGE = "filled/i_storage.svg",
    STICKER = "outlined/oi_sticker.svg",
    TRASH = "outlined/oi_trash.svg",
    UNPIN = "outlined/oi_unpin.svg",
    USERS = "filled/i_users.svg",
    USERS_OUTLINED = "outlined/oi_users.svg",
    USER_ADD = "outlined/oi_user_add.svg",
    USER_CROWN = "outlined/oi_user_crown.svg",
    USER_DOWN = "outlined/oi_user_arrow_down.svg",
    USER_MINUS = "outlined/oi_user_minus.svg",
    USER_SHIELD = "outlined/oi_user_shield.svg",
    USER_SLASH = "outlined/oi_user_slash.svg",
    VIDEO_FILLED = "filled/i_video.svg",
    VOLUME = "outlined/oi_volume.svg",
    VOLUME_OFF = "outlined/oi_volume_off.svg",
    VOLUME_OFF_FILLED = "filled/i_volume_off.svg",
    WINDOWS_LAPTOP = "filled/i_windows_laptop.svg",
    WINDOWS_PC = "filled/i_windows_pc.svg",
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
