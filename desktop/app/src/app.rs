//! Process-wide setup: menus, shortcuts and the main window.

use std::path::PathBuf;
use std::sync::OnceLock;

use async_channel::Sender;
use gpui::App;
use gpui::AppContext as _;
use gpui::AssetSource as _;
use gpui::Bounds;
use gpui::Global;
use gpui::Menu;
use gpui::MenuItem;
use gpui::OsAction;
use gpui::QuitMode;
use gpui::TitlebarOptions;
use gpui::Window;
use gpui::WindowBounds;
use gpui::WindowOptions;
use gpui::actions;
use gpui::point;
use gpui::px;
use gpui::size;

use notices::Notices;
use session::Change;
use session::Session;
use session::backup::Backups;
use session::kept::CLOCK;
use session::kept::LESS_MOTION;
use session::kept::MENU_BAR;
use session::kept::START_HIDDEN;
use session::kept::WHEN_CLOSED;
use session::update::Update;
use settings::AtLogin;
use settings::OpenAtLogin;
use settings::Permits;
use ui::Assets;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::LOGO;
use ui::shortcut;

use crate::faces;
use crate::root::Followed;
use crate::root::Root;

const NAME: &str = "Promtuz";

actions!(promtuz, [Quit, Hide, HideOthers, ShowAll, CloseWindow, Minimize, Zoom, FullScreen]);

pub fn run(dir: PathBuf) {
    let app = gpui_platform::application().with_assets(Assets);
    // macOS keeps the app running without a window; its Dock icon brings one back.
    app.on_reopen(open_window);
    let (follow, links) = async_channel::unbounded();
    app.on_open_urls(move |urls| drop(urls.into_iter().last().map(|url| follow.try_send(url))));
    app.run(|cx| {
        ui::init(cx);
        settings::start(&dir, cx);
        cx.set_app_identity(session::ID, NAME);
        Session::start(dir, cx);
        let (choose, chosen) = async_channel::unbounded();
        CHOSEN.set(choose).ok();
        follow_choices(cx);
        cx.subscribe(&Session::get(cx).clone(), |_, change, cx| {
            if matches!(change, Change::Data(tables) if tables.iter().any(|table| table == "choices")) {
                follow_choices(cx);
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Ok(open) = chosen.recv().await {
                cx.update(|cx| {
                    if !open { return cx.quit() }
                    open_window(cx);
                    // It may be in the Dock.
                    for window in cx.windows() {
                        window.update(cx, |_, window, _| window.activate_window()).ok();
                    }
                    cx.activate(true);
                });
            }
        })
        .detach();
        Backups::start(cx);
        Update::start(cx);
        Notices::start(cx);
        faces::start(cx);
        cx.observe(&Notices::get(cx).clone(), |notices, cx| {
            if notices.read(cx).clicked.is_some() {
                open_window(cx);
                cx.activate(true);
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Ok(link) = links.recv().await {
                cx.update(|cx| {
                    cx.set_global(Followed(Some(link)));
                    open_window(cx);
                    cx.activate(true);
                });
            }
        })
        .detach();
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &CloseWindow, cx| with_active_window(cx, |window, _| window.remove_window()));
        cx.on_action(|_: &Minimize, cx| with_active_window(cx, |window, _| window.minimize_window()));
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(|_: &Zoom, cx| with_active_window(cx, |window, _| window.zoom_window()));
        cx.on_action(|_: &FullScreen, cx| with_active_window(cx, |window, _| window.toggle_fullscreen()));
        cx.on_action(|_: &FocusNext, cx| with_active_window(cx, Window::focus_next));
        cx.on_action(|_: &FocusPrevious, cx| with_active_window(cx, Window::focus_prev));
        cx.bind_keys([shortcut("tab", FocusNext, cx), shortcut("shift-tab", FocusPrevious, cx)]);
        cx.bind_keys([shortcut("secondary-q", Quit, cx), shortcut("secondary-w", CloseWindow, cx)]);
        chats::bind_keys(cx);
        chats::keep_drafts(cx);
        if cfg!(target_os = "macos") {
            cx.bind_keys([shortcut("cmd-h", Hide, cx), shortcut("alt-cmd-h", HideOthers, cx), shortcut("cmd-m", Minimize, cx)]);
        }
        cx.bind_keys([shortcut(if cfg!(target_os = "macos") { "ctrl-cmd-f" } else { "f11" }, FullScreen, cx)]);
        cx.on_action(|_: &OpenAtLogin, cx| {
            let on = AtLogin::get(cx) == Some(false);
            AtLogin::ask(Some(on), cx);
        });
        cx.observe_global::<AtLogin>(set_menus).detach();
        AtLogin::ask(None, cx);
        set_menus(cx);
        if !(platform::was_opened_at_login() && START_HIDDEN.is_on()) && !std::env::args().any(|arg| arg == "--background") {
            open_window(cx);
            cx.activate(true);
        }
    });
}

/// What was picked in the menu bar: to open the app, or to quit it.
static CHOSEN: OnceLock<Sender<bool>> = OnceLock::new();

extern "C" fn choose(open: bool) {
    CHOSEN.get().map(|chosen| chosen.try_send(open));
}

fn follow_choices(cx: &mut App) {
    platform::set_hours([0, 12, 24][CLOCK.get().min(2)]);
    follow_motion(cx);
    cx.set_quit_mode(if WHEN_CLOSED.is_on() { QuitMode::LastWindowClosed } else { QuitMode::Default });
    platform::show_in_menu_bar(MENU_BAR.is_on().then(|| Assets.load(LOGO).ok().flatten()).flatten().as_deref(), choose);
    cx.refresh_windows();
}

fn follow_motion(cx: &mut App) {
    // Linux asks another program for it.
    let still = cx.background_spawn(async { LESS_MOTION.is_on() || platform::reduce_motion() });
    cx.spawn(async move |cx| {
        let still = still.await;
        cx.update(|cx| cx.set_reduce_motion(still))
    })
    .detach();
}

fn set_menus(cx: &mut App) {
    let login = AtLogin::get(cx).map(|on| {
        [MenuItem::action("Open at Login", OpenAtLogin).checked(on), MenuItem::separator()]
    });
    let end = [
        MenuItem::action("Settings…", chats::OpenSettings),
        MenuItem::separator(),
        MenuItem::action("Hide Promtuz", Hide),
        MenuItem::action("Hide Others", HideOthers),
        MenuItem::action("Show All", ShowAll),
        MenuItem::separator(),
        MenuItem::action("Quit Promtuz", Quit),
    ];
    cx.set_menus([
        Menu::new(NAME).items(login.into_iter().flatten().chain(end)),
        Menu::new("File").items([
            MenuItem::action("New Message…", chats::NewChat),
            MenuItem::action("Add Someone…", chats::AddSomeone),
            MenuItem::action("New Group…", chats::NewGroup),
            MenuItem::separator(),
            MenuItem::action("Attach Files…", chats::Attach),
            MenuItem::action("Save Photo or Video…", chats::Save),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", ui::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", ui::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", ui::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", ui::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", ui::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", ui::SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find…", chats::Find),
            MenuItem::action("Search All Chats…", chats::FindAll),
        ]),
        Menu::new("Chat").items([
            MenuItem::action("Next Chat", chats::NextChat),
            MenuItem::action("Previous Chat", chats::PreviousChat),
            MenuItem::separator(),
            MenuItem::action("Chat Info", chats::GroupInfo),
            MenuItem::separator(),
            MenuItem::action("Actions for the Message Before", chats::MessageBefore),
            MenuItem::action("Actions for the Message After", chats::MessageAfter),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::action("Full Screen", FullScreen),
        ]),
        Menu::new("Help").items([MenuItem::action("Keyboard Shortcuts", chats::Shortcuts)]),
    ]);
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
                traffic_light_position: Some(point(px(12.), px(19.))),
            }),
            app_id: Some(session::ID.into()),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                // The person may have been in System Settings.
                cx.observe_window_activation(window, |_, _, cx| {
                    follow_motion(cx);
                    Permits::ask(cx);
                    set_menus(cx);
                })
                .detach();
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
