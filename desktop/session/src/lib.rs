//! Starts libcore and carries its events, which arrive on core's threads, to the UI thread.

pub mod backup;
pub mod bring;
pub mod developer;
pub mod devices;
pub mod erase;
mod folder;
pub mod kept;
pub mod logs;
mod photos;
pub mod outbox;
mod restore;
mod secrets;
pub mod settings;
pub mod update;
mod when;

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
use gpui::EventEmitter;
use gpui::Global;
use gpui::SharedString;
use pz::api::init;
use pz::api::link;
use pz::api::messaging;
use pz::sync::app_prefs;
pub use pz::events::connection::ConnectionState;
use call::CallEvent;
use pz::platform::CoreError;
use pz::platform::CoreEvents;
use media::MediaAlert;
use pz::platform::MessageEvent;
pub use pz::platform::Presence;
use pz::people::presence::presence_is_active;

pub use crate::folder::claim;
pub use crate::photos::photo;
pub use crate::photos::photo_of;
pub use crate::restore::restore;
use crate::secrets::Secrets;
pub use crate::when::ago;
pub use crate::when::when;

/// Matches the bundle identifier and the Linux desktop entry's file name.
pub const ID: &str = "com.promtuz.Desktop";

const NAME: &str = "desktop_name";

pub enum Session {
    Starting,
    Running(ConnectionState),
    Failed(SharedString),
}

/// Something in core changed. Views read again what they show.
pub enum Change {
    /// Rows in these tables, or in others core watches with them.
    Data(Vec<String>),
    /// What a person is doing in a chat right now, as `ACTIVITY_*` bits.
    Activity { chat: Vec<u8>, person: Vec<u8>, bits: u16 },
    Presence { person: Vec<u8>, state: Presence },
}

impl EventEmitter<Change> for Session {}

enum Event {
    Connection(ConnectionState),
    Change(Change),
}

struct Shared(Entity<Session>);

impl Global for Shared {}

/// The window is in front, but nobody has touched the computer for a while.
pub struct Left(bool);

impl Global for Left {}

impl Left {
    pub fn is(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|left| left.0)
    }

    pub fn set(left: bool, cx: &mut App) {
        if Self::is(cx) != left {
            cx.set_global(Self(left));
        }
    }
}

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
                let initial = match start_core(dir, tx, cx).await {
                    Ok(state) => state,
                    Err(error) => {
                        logs::note(format!("core did not start: {error:#}"));
                        return set(Self::Failed(error.to_string().into()), cx);
                    },
                };
                let mut removed = initial == ConnectionState::Removed;
                set(Self::Running(initial), cx);
                while let Ok(event) = rx.recv().await {
                    match event {
                        Event::Connection(_) if removed => continue,
                        Event::Connection(state) => {
                            removed = state == ConnectionState::Removed;
                            if state == ConnectionState::Connected {
                                pz::state::core().spawn(give_name());
                            }
                            set(Self::Running(state), cx)
                        },
                        Event::Change(change) => session.update(cx, |_, cx| cx.emit(change)),
                    }
                }
            }
        })
        .detach();

        cx.on_system_wake(|cx| {
            if Self::running(cx) && !restore::is_held() {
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

    /// Something kept outside of core changed, and what shows it reads again.
    pub fn changed(cx: &mut App) {
        Self::get(cx).clone().update(cx, |_, cx| cx.emit(Change::Data(vec!["choices".into()])));
    }

    /// Only once core runs.
    pub fn has_account() -> bool {
        pz::api::should_launch_app()
    }

    /// Whether someone is using the app. Others see it, core reconnects at once for it, and only
    /// then links to our other devices stay up.
    pub fn in_use(used: bool, cx: &App) {
        if Self::running(cx) {
            if used && !restore::is_held() {
                init::on_foreground();
            }
            if presence_is_active() != used {
                messaging::set_presence(!used);
            }
        }
    }

    fn running(cx: &App) -> bool {
        matches!(Self::get(cx).read(cx), Self::Running(state) if *state != ConnectionState::Removed)
    }
}

/// What the account's list of devices will call this computer, once it is online: until then a
/// restore may still replace the list.
pub fn name_device(name: &str) {
    if app_prefs::set(NAME, name).is_err() {
        logs::note("the name of this computer wasn't kept");
    }
}

async fn give_name() {
    let unnamed = link::own_devices().into_iter().find(|device| device.this && device.main && device.name.is_empty());
    let name = app_prefs::get(NAME).or_else(platform::device_name);
    if let (Some(device), Some(name)) = (unnamed, name) {
        match link::rename_device(device.id, name).await {
            Ok(()) => drop(app_prefs::remove(NAME)),
            Err(error) => logs::note(format!("this computer has no name on the account: {error}")),
        }
    }
}

async fn start_core(dir: PathBuf, tx: Sender<Event>, cx: &mut AsyncApp) -> Result<ConnectionState> {
    let secrets = Secrets::load(&dir, cx).await?;
    cx.background_spawn(async move {
        // Core panics when a database can't be opened, and a panic here would end the app wordlessly.
        std::panic::catch_unwind(AssertUnwindSafe(|| {
            let db = &pz::state::core().db;
            db.set_key(secrets.database_key.clone());
            // Core opens it only later, on threads that would fail and retry forever.
            db.identity();
            let version = env!("CARGO_PKG_VERSION");
            link::set_app_info(format!("Promtuz Desktop {version}"), platform::system());
            restore::wait_for_chats();
            init::init(
                Arc::new(secrets),
                Arc::new(Events(tx)),
                env!("RESOLVER_SEEDS").replace("\\n", "\n"),
            )
        }))
        .map_err(|_| anyhow!("Your chats couldn't be opened"))??;
        if link::device_removal().is_some() {
            return Ok(ConnectionState::Removed);
        }
        match std::panic::catch_unwind(restore::finish) {
            Ok(Ok(())) => {},
            Ok(Err(_)) | Err(_) => logs::note("the backup isn't restored yet"),
        }
        platform::watch_network(network_status);
        let watch = netwatcher::watch_interfaces_with_callback(|update| {
            if !update.is_initial {
                init::on_network_changed();
            }
        });
        outbox::resume();
        match watch {
            Ok(handle) => std::mem::forget(handle),
            Err(_) => logs::note("network changes won't be noticed"),
        }
        Ok(ConnectionState::Disconnected)
    })
    .await
}

/// Each event is a no-op until the branch that needs it is built. None may block.
struct Events(Sender<Event>);

impl CoreEvents for Events {
    fn on_connection(&self, state: ConnectionState) {
        self.0.try_send(Event::Connection(state)).ok();
    }
    fn on_message(&self, _: MessageEvent) {}
    fn on_activity(&self, chat: Vec<u8>, person: Vec<u8>, bits: u16) {
        self.0.try_send(Event::Change(Change::Activity { chat, person, bits })).ok();
    }
    fn on_presence(&self, person: Vec<u8>, state: Presence) {
        self.0.try_send(Event::Change(Change::Presence { person, state })).ok();
    }
    fn on_reaction(&self, _: Vec<u8>, _: Vec<u8>, _: Vec<u8>, _: String, _: bool) {}
    fn on_db_changed(&self, tables: Vec<String>) {
        self.0.try_send(Event::Change(Change::Data(tables))).ok();
    }
    fn on_call(&self, _: CallEvent) {}
    fn on_call_video(&self, _: Vec<u8>, _: bool) {}
    fn on_call_video_keyframe(&self) {}
    fn on_call_video_bitrate(&self, _: u32) {}
    fn on_media_alert(&self, _: MediaAlert) {}
}

/// From the platform's network watcher: whether transfers may use the network without a meter.
extern "C" fn network_status(unmetered: bool) {
    pz::api::media::set_attachment_sharing_network(unmetered);
}

/// On core's own runtime: some of it talks to the network. What to say if it failed.
pub async fn run(act: impl Future<Output = Result<(), CoreError>> + Send + 'static) -> Option<String> {
    // `None` is core stopping.
    let error = match pz::state::core().spawn(act).await {
        Ok(Some(Err(error))) => error,
        Err(error) if error.is_panic() => return Some("Try again in a moment.".into()),
        _ => return None,
    };
    // What is refused can name someone.
    logs::note(match &error {
        CoreError::Refused { .. } => "core refused the operation".into(),
        CoreError::Internal { msg } => format!("that didn't work: {msg}"),
    });
    Some(match error {
        CoreError::Refused { msg } => msg,
        CoreError::Internal { .. } => "Try again in a moment.".into(),
    })
}
