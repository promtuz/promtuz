use std::borrow::Cow;

use gpui::AssetSource;
use gpui::Result;
use gpui::SharedString;

/// Shared SVGs embedded in the desktop binary.
pub struct Assets;

pub const LOGO: &str = "logo.svg";

macro_rules! svg_path {
    ($style:ident, $stem:literal) => {
        concat!(stringify!($style), "/", $stem, ".svg")
    };
}

/// Keep GPUI paths and embedded files in sync for each subject and style.
macro_rules! icons {
    ($($group:ident { $($style:ident { $($name:ident = $stem:literal,)+ })+ })+) => {
        pub mod icon {
            $(pub mod $group {
                $(pub mod $style {
                    $(pub const $name: &str = svg_path!($style, $stem);)+
                })+
            })+
        }

        fn embedded(path: &str) -> Option<&'static [u8]> {
            match path {
                LOGO => Some(include_bytes!("../../../design/logo.svg")),
                $($($(
                    icon::$group::$style::$name => Some(include_bytes!(concat!(
                        "../../../design/icons/", svg_path!($style, $stem)
                    ))),
                )+)+)+
                _ => None,
            }
        }
    };
}

icons! {
    actions {
        outlined {
            BROOM = "oi_broom",
            CHECK = "oi_check",
            CHECK_CIRCLE = "oi_check_circle",
            CODE = "oi_code",
            COMPOSE = "oi_compose",
            COPY = "oi_copy",
            DOWNLOAD = "oi_download",
            DOWNLOAD_ARROW = "oi_download_arrow",
            DOWNLOAD_TRAY = "oi_download_tray",
            EDIT = "oi_edit",
            EXPAND = "oi_expand",
            EXPORT = "oi_export",
            EXTERNAL_LINK = "oi_external_link",
            KEYBOARD = "oi_keyboard",
            LINK = "oi_link",
            MIRROR = "oi_mirror",
            MORE = "oi_more_vert",
            REFRESH = "oi_refresh",
            SEARCH = "oi_search",
            TRASH = "oi_trash",
            TURN_LEFT = "oi_turn_left",
            UNDO = "oi_undo",
        }
    }
    chat {
        filled {
            BOOKMARK = "i_bookmark",
            MESSAGE_TEXT = "i_message_text",
            PIN = "i_pin",
            SEND = "i_send",
        }
        outlined {
            CLOCK = "oi_clock",
            FORWARD = "oi_forward",
            MESSAGE_CHECK = "oi_message_check",
            MESSAGE_TEXT = "oi_message_text",
            PIN = "oi_pin",
            REPLY = "oi_reply",
            SMILE = "oi_smile",
            STICKER = "oi_sticker",
            UNPIN = "oi_unpin",
        }
    }
    devices {
        filled {
            ANDROID_PHONE = "i_android_phone",
            ANDROID_TABLET = "i_android_tablet",
            DESKTOP = "i_desktop",
            DEVICES = "i_devices",
            IMAC = "i_imac",
            IPAD = "i_ipad",
            IPHONE = "i_iphone",
            LAPTOP = "i_laptop",
            LINUX_LAPTOP = "i_linux_laptop",
            LINUX_PC = "i_linux_pc",
            MACBOOK = "i_macbook",
            SMARTPHONE = "i_smartphone",
            WINDOWS_LAPTOP = "i_windows_laptop",
            WINDOWS_PC = "i_windows_pc",
        }
        outlined {
            LAPTOP = "oi_laptop",
        }
    }
    media {
        filled {
            PAUSE = "i_pause",
            PLAY = "i_play",
            VIDEO = "i_video",
            VOLUME_OFF = "i_volume_off",
        }
        outlined {
            CAMERA = "oi_camera",
            FILE = "oi_file_attachment",
            GALLERY = "oi_gallery",
            IMAGE = "oi_image",
            MIC = "oi_mic",
            PAPERCLIP = "oi_paperclip",
            SCISSORS = "oi_scissors",
            VOLUME = "oi_volume",
            VOLUME_OFF = "oi_volume_off",
        }
    }
    morph {
        outlined {
            CHEVRON_DOWN = "morph/oi_chevron_down",
            CHEVRON_LEFT = "morph/oi_chevron_left",
            CHEVRON_RIGHT = "morph/oi_chevron_right",
            CHEVRON_UP = "morph/oi_chevron_up",
            CLOSE = "morph/oi_close",
            PLUS = "morph/oi_plus",
        }
    }
    people {
        filled {
            USER = "i_user",
            USERS = "i_users",
        }
        outlined {
            USERS = "oi_users",
            USER = "oi_user",
            USER_ADD = "oi_user_add",
            USER_CROWN = "oi_user_crown",
            USER_DOWN = "oi_user_arrow_down",
            USER_MINUS = "oi_user_minus",
            USER_SHIELD = "oi_user_shield",
            USER_SLASH = "oi_user_slash",
        }
    }
    privacy {
        filled {
            ENCRYPTED = "i_shield_lock",
            EYE = "i_eye",
            KEY = "i_key",
            LOCK = "i_lock",
        }
        outlined {
            HIDDEN_CHAT = "oi_hidden_chat",
            KEY_PICTURE = "oi_key_picture",
            LOCK = "oi_lock",
        }
    }
    settings {
        filled {
            BACKUP = "i_chat_backup",
            BELL = "i_notifications",
            CONNECTIONS = "i_connections",
            GEAR = "i_settings",
            INFO = "i_info",
            LOGS = "i_logs",
            PALETTE = "i_palette",
            RELAY = "i_relay",
            SLIDERS = "i_sliders",
            STORAGE = "i_storage",
        }
        outlined {
            GEAR = "oi_settings",
            INFO = "oi_info",
        }
    }
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(embedded(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
