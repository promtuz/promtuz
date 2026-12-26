//! Process-wide setup: menus, shortcuts and the main window.

use std::path::PathBuf;

use gpui::Action;
use gpui::App;
use gpui::AppContext as _;
use gpui::Bounds;
use gpui::Global;
use gpui::KeyBinding;
use gpui::Menu;
use gpui::MenuItem;
use gpui::TitlebarOptions;
use gpui::Window;
use gpui::WindowBounds;
use gpui::WindowOptions;
use gpui::actions;
use gpui::point;
use gpui::px;
use gpui::size;

use notices::Notices;
use session::Session;
use session::backup::Backups;
use settings::AtLogin;
use settings::OpenAtLogin;
use ui::Assets;
use ui::FocusNext;
use ui::FocusPrevious;

use crate::faces;
use crate::root::Root;

const NAME: &str = "Promtuz";

actions!(promtuz, [Quit, Hide, CloseWindow, Minimize]);

pub fn run(dir: PathBuf) {
    let app = gpui_platform::application().with_assets(Assets);
    // macOS keeps the app running without a window; its Dock icon brings one back.
    app.on_reopen(open_window);
    app.run(|cx| {
        ui::init(cx);
        settings::start(&dir, cx);
        cx.set_reduce_motion(platform::reduce_motion());
        cx.set_app_identity(session::ID, NAME);
        Session::start(dir, cx);
        Backups::start(cx);
        Notices::start(cx);
        faces::start(cx);
        cx.observe(&Notices::get(cx).clone(), |notices, cx| {
            if notices.read(cx).clicked.is_some() {
                open_window(cx);
                cx.activate(true);
            }
        })
        .detach();
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &CloseWindow, cx| with_active_window(cx, |window, _| window.remove_window()));
        cx.on_action(|_: &Minimize, cx| with_active_window(cx, |window, _| window.minimize_window()));
        cx.on_action(|_: &FocusNext, cx| with_active_window(cx, Window::focus_next));
        cx.on_action(|_: &FocusPrevious, cx| with_active_window(cx, Window::focus_prev));
        cx.bind_keys([shortcut("tab", FocusNext, cx), shortcut("shift-tab", FocusPrevious, cx)]);
        cx.bind_keys([shortcut("secondary-q", Quit, cx), shortcut("secondary-w", CloseWindow, cx)]);
        cx.bind_keys([shortcut("secondary-f", chats::Find, cx), shortcut("secondary-,", chats::OpenSettings, cx)]);
        if cfg!(target_os = "macos") {
            cx.bind_keys([shortcut("cmd-h", Hide, cx), shortcut("cmd-m", Minimize, cx)]);
        }
        cx.on_action(|_: &OpenAtLogin, cx| {
            let on = AtLogin::get(cx) == Some(false);
            AtLogin::ask(Some(on), cx);
        });
        cx.observe_global::<AtLogin>(set_menus).detach();
        AtLogin::ask(None, cx);
        set_menus(cx);
        if !platform::was_opened_at_login() && !std::env::args().any(|arg| arg == "--background") {
            open_window(cx);
            cx.activate(true);
        }
    });
}

fn set_menus(cx: &mut App) {
    let login = AtLogin::get(cx).map(|on| {
        [MenuItem::action("Open at Login", OpenAtLogin).checked(on), MenuItem::separator()]
    });
    let end = [
        MenuItem::action("Settings…", chats::OpenSettings),
        MenuItem::separator(),
        MenuItem::action("Hide Promtuz", Hide),
        MenuItem::separator(),
        MenuItem::action("Quit Promtuz", Quit),
    ];
    cx.set_menus([
        Menu::new(NAME).items(login.into_iter().flatten().chain(end)),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Close", CloseWindow),
        ]),
    ]);
}

/// `KeyBinding::new` panics on `secondary` (Cmd on macOS, Ctrl elsewhere); only `load` resolves it.
fn shortcut(keys: &str, action: impl Action, cx: &App) -> KeyBinding {
    KeyBinding::load(keys, Box::new(action), None, false, None, cx).expect("valid shortcut")
}

/// Deferred because the window is borrowed while it dispatches the action.
fn with_active_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(|cx| {
        if let Some(window) = cx.active_window() {
            window.update(cx, |_, window, cx| f(window, cx)).ok();
        }
    });
}

/// There until the window is.
struct Opening;

impl Global for Opening {}

/// The only one. Clicking a notification asks for it twice at once.
fn open_window(cx: &mut App) {
    if cx.has_global::<Opening>() || !cx.windows().is_empty() {
        return;
    }
    cx.set_global(Opening);
    let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(380.), px(480.))),
            titlebar: Some(TitlebarOptions {
                title: Some(NAME.into()),
                // Only macOS still draws the window's buttons over our own page.
                appears_transparent: cfg!(target_os = "macos"),
                traffic_light_position: Some(point(px(20.), px(20.))),
            }),
            app_id: Some(session::ID.into()),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                // The person may have been in System Settings.
                cx.observe_window_activation(window, |_, _, cx| set_menus(cx)).detach();
                Root::new(window, cx)
            })
        },
    );
    cx.spawn(async move |cx| {
        let window = window.await;
        cx.update(|cx| {
            platform::hide_new_window();
            cx.remove_global::<Opening>();
            if let Err(error) = window {
                eprintln!("could not open a window: {error:#}");
                cx.quit();
            }
        });
    })
    .detach();
}
