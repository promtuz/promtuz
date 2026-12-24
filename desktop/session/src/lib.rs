//! Starts libcore and carries its events, which arrive on core's threads, to the UI thread.

mod folder;
mod secrets;

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use anyhow::anyhow;
use async_channel::Sender;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Entity;
use gpui::Global;
use gpui::SharedString;
use pz::api::init;
use pz::events::connection::ConnectionState;
use pz::platform::CallEvent;
use pz::platform::CoreEvents;
use pz::platform::MediaAlert;
use pz::platform::MessageEvent;
use pz::platform::Presence;

pub use crate::folder::claim;
use crate::secrets::Secrets;

/// Matches the bundle identifier and the Linux desktop entry's file name.
pub const ID: &str = "com.promtuz.Desktop";

pub enum Session {
    Starting,
    Running(ConnectionState),
    Failed(SharedString),
}

struct Shared(Entity<Session>);

impl Global for Shared {}

impl Session {
    pub fn start(dir: PathBuf, cx: &mut App) {
        let session = cx.new(|_| Self::Starting);
        let (tx, rx) = async_channel::unbounded();
        cx.spawn({
            let session = session.clone();
            async move |cx| {
                let set = |state, cx: &mut AsyncApp| {
                    session.update(cx, |session, cx| {
                        *session = state;
                        cx.notify();
                    });
                };
                if let Err(error) = start_core(dir, tx, cx).await {
                    eprintln!("core did not start: {error:#}");
                    return set(Self::Failed(error.to_string().into()), cx);
                }
                set(Self::Running(ConnectionState::Disconnected), cx);
                while let Ok(state) = rx.recv().await {
                    set(Self::Running(state), cx);
                }
            }
        })
        .detach();

        cx.on_system_wake(|cx| {
            if Self::running(cx) {
                cx.background_spawn(async {
                    init::on_network_changed();
                    init::on_foreground();
                })
                .detach();
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            if Self::running(cx) {
                init::on_task_removed();
            }
            // The goodbye leaves on a core thread, and the relay shows us online until it gets it.
            cx.background_executor().timer(Duration::from_millis(50))
        })
        .detach();
        cx.set_global(Shared(session));
    }

    pub fn get(cx: &App) -> &Entity<Self> {
        &cx.global::<Shared>().0
    }

    /// Only once core runs.
    pub fn has_account() -> bool {
        pz::api::should_launch_app()
    }

    /// The app came to the front, so core reconnects now instead of at its next try.
    pub fn foreground(cx: &App) {
        if Self::running(cx) {
            init::on_foreground();
        }
    }

    fn running(cx: &App) -> bool {
        matches!(Self::get(cx).read(cx), Self::Running(_))
    }
}

async fn start_core(dir: PathBuf, tx: Sender<ConnectionState>, cx: &mut AsyncApp) -> Result<()> {
    let secrets = Secrets::load(&dir, cx).await?;
    cx.background_spawn(async move {
        // Core panics when a database can't be opened, and a panic here would end the app wordlessly.
        std::panic::catch_unwind(AssertUnwindSafe(|| {
            let db = &pz::state::core().db;
            db.set_key(secrets.database_key.clone());
            // Core opens it only later, on threads that would fail and retry forever.
            db.identity();
            let version = env!("CARGO_PKG_VERSION");
            pz::api::link::set_app_info(format!("Promtuz Desktop {version}"), platform::system());
            init::init(
                Arc::new(secrets),
                Arc::new(Events(tx)),
                env!("RESOLVER_SEEDS").replace("\\n", "\n"),
            )
        }))
        .map_err(|_| anyhow!("Your chats couldn't be opened"))??;
        let watch = netwatcher::watch_interfaces_with_callback(|update| {
            if !update.is_initial {
                init::on_network_changed();
            }
        });
        match watch {
            Ok(handle) => std::mem::forget(handle),
            Err(error) => eprintln!("network changes won't be noticed: {error}"),
        }
        Ok(())
    })
    .await
}

/// Each event is a no-op until the branch that needs it is built. None may block.
struct Events(Sender<ConnectionState>);

impl CoreEvents for Events {
    fn on_connection(&self, state: ConnectionState) {
        self.0.try_send(state).ok();
    }
    fn on_message(&self, _: MessageEvent) {}
    fn on_activity(&self, _: Vec<u8>, _: Vec<u8>, _: u16) {}
    fn on_presence(&self, _: Vec<u8>, _: Presence) {}
    fn on_reaction(&self, _: Vec<u8>, _: Vec<u8>, _: Vec<u8>, _: String, _: bool) {}
    fn on_db_changed(&self, _: Vec<String>) {}
    fn on_call(&self, _: CallEvent) {}
    fn on_call_video(&self, _: Vec<u8>, _: bool) {}
    fn on_call_video_keyframe(&self) {}
    fn on_call_video_bitrate(&self, _: u32) {}
    fn on_media_alert(&self, _: MediaAlert) {}
}
