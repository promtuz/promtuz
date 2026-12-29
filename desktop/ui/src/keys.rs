//! Shortcuts, and how they are written.

use gpui::Action;
use gpui::App;
use gpui::KeyBinding;
use gpui::Keystroke;
use gpui::SharedString;

const MAC: bool = cfg!(target_os = "macos");

/// `KeyBinding::new` panics on `secondary` (Cmd on macOS, Ctrl elsewhere); only `load` resolves it.
pub fn shortcut(keys: &str, action: impl Action, cx: &App) -> KeyBinding {
    KeyBinding::load(keys, Box::new(action), None, false, None, cx).expect("valid shortcut")
}

/// What to press for the action with this name.
pub fn keys_of(action: &str, cx: &App) -> Option<Keystroke> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings().rev().find(|binding| binding.action().name() == action)?;
    Some(binding.keystrokes().first()?.inner().clone())
}

/// Key by key, in words or as they are printed on the keys.
pub fn caps(stroke: &Keystroke, words: bool) -> Vec<SharedString> {
    let held = stroke.modifiers;
    let held = [
        (held.control, "⌃", if MAC { "Control" } else { "Ctrl" }),
        (held.alt, "⌥", if MAC { "Option" } else { "Alt" }),
        (held.shift, "⇧", "Shift"),
        (held.platform, "⌘", if MAC { "Command" } else { "Super" }),
    ];
    let held = held.into_iter().filter(|(on, ..)| *on).map(|(_, sign, word)| if MAC && !words { sign } else { word }.into());
    let key = match (&*stroke.key, MAC && !words) {
        ("tab", true) => "⇥".into(),
        ("enter", true) => "↩".into(),
        ("backspace", true) => "⌫".into(),
        ("up", false) if words => "Up".into(),
        ("down", false) if words => "Down".into(),
        ("up", _) => "↑".into(),
        ("down", _) => "↓".into(),
        ("escape", _) => "Esc".into(),
        ("pageup", _) => "Page Up".into(),
        ("pagedown", _) => "Page Down".into(),
        (key, _) => {
            let mut letters = key.chars();
            letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
        },
    };
    held.chain([key.into()]).collect()
}
