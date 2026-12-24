//! Process-wide setup: menus, shortcuts and the main window.

use std::path::PathBuf;

use gpui::Action;
use gpui::App;
use gpui::AppContext as _;
use gpui::Bounds;
use gpui::KeyBinding;
use gpui::Menu;
use gpui::MenuItem;
use gpui::TitlebarOptions;
use gpui::Window;
use gpui::WindowBounds;
use gpui::WindowOptions;
use gpui::actions;
use gpui::px;
use gpui::size;

use crate::assets::Assets;
use crate::bridge::Bridge;
use crate::root::Root;

const NAME: &str = "Promtuz";

/// Matches the bundle identifier and the Linux desktop entry's file name.
pub const ID: &str = "com.promtuz.Desktop";

actions!(promtuz, [Quit, Hide, CloseWindow, Minimize]);

pub fn run(dir: PathBuf) {
    let app = gpui_platform::application().with_assets(Assets);
    // macOS keeps the app running without a window; its Dock icon brings one back.
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(cx);
        }
    });
    app.run(|cx| {
        Bridge::start(dir, cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &CloseWindow, cx| with_active_window(cx, Window::remove_window));
        cx.on_action(|_: &Minimize, cx| with_active_window(cx, |window| window.minimize_window()));
        cx.bind_keys([shortcut("secondary-q", Quit, cx), shortcut("secondary-w", CloseWindow, cx)]);
        if cfg!(target_os = "macos") {
            cx.bind_keys([shortcut("cmd-h", Hide, cx), shortcut("cmd-m", Minimize, cx)]);
        }
        cx.set_menus([
            Menu::new(NAME).items([
                MenuItem::action("Hide Promtuz", Hide),
                MenuItem::separator(),
                MenuItem::action("Quit Promtuz", Quit),
            ]),
            Menu::new("Window").items([
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Close", CloseWindow),
            ]),
        ]);
        if !std::env::args().any(|arg| arg == "--background") {
            open_window(cx);
            cx.activate(true);
        }
    });
}

/// `KeyBinding::new` panics on `secondary` (Cmd on macOS, Ctrl elsewhere); only `load` resolves it.
fn shortcut(keys: &str, action: impl Action, cx: &App) -> KeyBinding {
    KeyBinding::load(keys, Box::new(action), None, false, None, cx).expect("valid shortcut")
}

/// Deferred because the window is borrowed while it dispatches the action.
fn with_active_window(cx: &mut App, f: impl FnOnce(&mut Window) + 'static) {
    cx.defer(|cx| {
        if let Some(window) = cx.active_window() {
            window.update(cx, |_, window, _| f(window)).ok();
        }
    });
}

fn open_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(380.), px(480.))),
            titlebar: Some(TitlebarOptions { title: Some(NAME.into()), ..Default::default() }),
            app_id: Some(ID.into()),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Root::new(window, cx)),
    );
    cx.spawn(async move |cx| {
        if let Err(error) = window.await {
            eprintln!("could not open a window: {error:#}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}
