//! The conversation with core: a code, whoever scans it, their approval.

use std::time::Duration;

use anyhow::Context as _;
use anyhow::Result;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::EventEmitter;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use pz::api;
use pz::chats::conversation::KIND_GROUP;
use ui::Faces;
use ui::Qr;

const DESKTOP: u8 = 2;
/// How long someone is welcomed back.
const WELCOME: Duration = Duration::from_millis(2600);
const RETRY: Duration = Duration::from_secs(3);
/// The app opens without the chats after this. They keep coming in behind it.
const PATIENCE: Duration = Duration::from_secs(20);
/// From the tick to the account's picture in its place.
const UNTIL_CHATS: Duration = Duration::from_millis(1800);
/// For the screen to fade out.
const LEAVE: Duration = Duration::from_millis(350);

#[derive(Clone, PartialEq)]
pub enum Stage {
    GettingCode,
    Offline,
    Code(Vec<bool>),
    /// Somebody scanned the code and their phone asks them to approve.
    Approve(Account),
    GettingChats(Account),
    /// Someone new types their name.
    Naming,
    Making,
    Made(Account),
}

#[derive(Clone, PartialEq)]
pub struct Account {
    pub name: SharedString,
    pub ipk:  Vec<u8>,
}

#[derive(Clone, PartialEq)]
pub struct Chat {
    pub name: SharedString,
    /// What its colour comes from: the other person's key, or the group's id.
    pub key:  Vec<u8>,
}

/// What brings an account back.
pub struct Back {
    pub words:  Vec<String>,
    pub backup: Option<Vec<u8>>,
}

/// This computer now holds the account.
#[derive(Clone, Copy)]
pub struct Linked {
    /// Its owner wants to see the recovery phrase next.
    pub phrase: bool,
}

pub struct Linking {
    pub stage:  Stage,
    /// The last try was scanned but never finished.
    pub failed: bool,
    /// What core said about it.
    pub why:    SharedString,
    pub name:   SharedString,
    /// The most recent ones, once all have arrived.
    pub chats:  Vec<Chat>,
    pub leaving: bool,
    /// A backup is on its way in.
    pub bringing: bool,
    task:       Task<()>,
}

impl EventEmitter<Linked> for Linking {}

impl Linking {
    pub fn new(name: SharedString, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, _| {
            if !matches!(this.stage, Stage::GettingChats(_) | Stage::Making | Stage::Made(_)) {
                api::link::link_cancel();
            }
        })
        .detach();
        let mut this = Self { stage: Stage::GettingCode, failed: false, why: SharedString::default(), name, chats: vec![], leaving: false, bringing: false, task: Task::ready(()) };
        this.restart(cx);
        this
    }

    pub fn rename(&mut self, name: SharedString, cx: &mut Context<Self>) {
        if self.name != name {
            self.name = name;
            // The phone is already approving the old one. The new one goes into the next code.
            if !matches!(self.stage, Stage::Approve(_) | Stage::GettingChats(_)) {
                self.restart(cx);
            }
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Approve(_)) {
            self.restart(cx);
        }
    }

    /// Asks for a new code. Any earlier one stops working.
    fn restart(&mut self, cx: &mut Context<Self>) {
        api::link::link_cancel();
        self.stage = Stage::GettingCode;
        self.failed = false;
        let name = self.name.to_string();
        self.task = cx.spawn(async move |this, cx| {
            // Fails only once the screen is gone.
            run(name, &this, cx).await.ok();
        });
        cx.notify();
    }

    /// Puts the code away for someone who has no account yet.
    pub fn start_new(&mut self, cx: &mut Context<Self>) {
        api::link::link_cancel();
        self.task = Task::ready(());
        self.failed = false;
        self.set(Stage::Naming, cx);
    }

    pub fn back_to_code(&mut self, cx: &mut Context<Self>) {
        self.restart(cx);
    }

    pub fn create(&mut self, name: String, back: Option<Back>, cx: &mut Context<Self>) {
        self.bringing = back.as_ref().is_some_and(|back| back.backup.is_some());
        self.failed = false;
        self.set(Stage::Making, cx);
        let computer = self.name.to_string();
        self.task = cx.spawn(async move |this, cx| {
            // Fails only once the screen is gone.
            create(name, back, computer, &this, cx).await.ok();
        });
    }

    /// From the welcome to the chats.
    pub fn go_on(&mut self, phrase: bool, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Made(_)) && !self.leaving {
            self.task = cx.spawn(async move |this, cx| {
                // Fails only once the screen is gone.
                leave(phrase, &this, cx).await.ok();
            });
        }
    }

    fn fail(&mut self, what: &str, error: impl std::fmt::Display) {
        self.failed = false;
        session::logs::note(format!("{what}: {error}"));
        let mut why = session::logs::scrub(&error.to_string());
        if let Some(first) = why.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        self.why = why.into();
    }

    fn set(&mut self, stage: Stage, cx: &mut Context<Self>) {
        self.stage = stage;
        cx.notify();
    }
}

async fn run(name: String, this: &WeakEntity<Linking>, cx: &mut AsyncApp) -> Result<()> {
    loop {
        // An approval can land just as the person cancels.
        if api::should_launch_app() {
            return this.update(cx, |_, cx| cx.emit(Linked { phrase: false }));
        }
        let code = match api::link::link_offer(name.clone(), DESKTOP).await {
            Ok(code) => code,
            Err(error) => {
                this.update(cx, |this, cx| {
                    this.fail("no link code", error);
                    this.set(Stage::Offline, cx)
                })?;
                cx.background_executor().timer(RETRY).await;
                continue;
            },
        };
        let blocks = Qr::blocks(code.as_bytes()).context("a code too long to show")?;
        this.update(cx, |this, cx| this.set(Stage::Code(blocks), cx))?;

        let shown = cx.background_executor().now();
        let account = match api::link::link_await_main().await {
            Ok(main) => {
                let avatar = main.avatar;
                let photo = cx.background_spawn(async move { session::photo(&avatar?) }).await;
                if let Some(photo) = photo {
                    cx.update(|cx| Faces::give(main.ipk.clone(), photo, cx));
                }
                Account { name: main.name.into(), ipk: main.ipk }
            },
            Err(error) => {
                // Codes last minutes. One that ends at once was turned down.
                let refused = cx.background_executor().now() - shown < RETRY;
                let stage = if refused { Stage::Offline } else { Stage::GettingCode };
                this.update(cx, |this, cx| {
                    if refused {
                        this.fail("the link code ended", error);
                    }
                    this.set(stage, cx)
                })?;
                if refused {
                    cx.background_executor().timer(RETRY).await;
                }
                continue;
            },
        };
        this.update(cx, |this, cx| {
            this.failed = false;
            this.set(Stage::Approve(account.clone()), cx)
        })?;
        if let Err(error) = api::link::link_await_grant().await {
            this.update(cx, |this, cx| {
                this.fail("linking didn't finish", error);
                this.failed = true;
                this.set(Stage::GettingCode, cx)
            })?;
            continue;
        }
        this.update(cx, |this, cx| this.set(Stage::GettingChats(account), cx))?;
        let work = cx.background_executor().clone();
        let start = work.now();
        let chats = loop {
            // Before all have landed, these could be any chats.
            if let Some(chats) = work.spawn(async { api::link::chats_landed().then(recent_chats) }).await {
                break chats;
            }
            if work.now() - start > PATIENCE {
                break vec![];
            }
            work.timer(Duration::from_millis(100)).await;
        };
        let show = crate::show_time(chats.len());
        this.update(cx, |this, cx| {
            this.chats = chats;
            cx.notify();
        })?;
        work.timer(show).await;
        return leave(false, this, cx).await;
    }
}

async fn create(
    name: String, back: Option<Back>, computer: String, this: &WeakEntity<Linking>, cx: &mut AsyncApp,
) -> Result<()> {
    let restored = back.is_some();
    let work = cx.background_executor().clone();
    let made = work.spawn(async move {
        let mut chats = Some(vec![]);
        match back {
            Some(back) => chats = session::restore(back.words, name, &computer, back.backup)?.then(recent_chats),
            None => {
                api::identity::enroll(name)?;
                recovery::set_due();
                session::name_device(&computer);
                api::init::on_foreground();
            },
        }
        let account = Account { name: api::profile::profile_name().into(), ipk: api::profile::profile_identity() };
        anyhow::Ok((account, chats))
    });
    match made.await {
        Ok((account, Some(chats))) if !chats.is_empty() => {
            let show = UNTIL_CHATS + crate::show_time(chats.len());
            this.update(cx, |this, cx| {
                this.chats = chats;
                this.set(Stage::GettingChats(account), cx)
            })?;
            work.timer(show).await;
            return leave(false, this, cx).await;
        },
        Ok((account, chats)) => {
            let lost = chats.is_none();
            this.update(cx, |this, cx| {
                this.failed = lost;
                this.set(Stage::Made(account), cx)
            })?;
            if lost {
                return Ok(());
            }
        },
        // The approval of a code can land just before the code is put away.
        Err(_) if api::should_launch_app() => return this.update(cx, |_, cx| cx.emit(Linked { phrase: false })),
        Err(error) => {
            return this.update(cx, |this, cx| {
                this.fail("no new account", format!("{error:#}"));
                (this.failed, this.bringing) = (true, false);
                this.set(Stage::Naming, cx)
            });
        },
    }
    if restored {
        work.timer(WELCOME).await;
        return leave(false, this, cx).await;
    }
    Ok(())
}

async fn leave(phrase: bool, this: &WeakEntity<Linking>, cx: &mut AsyncApp) -> Result<()> {
    this.update(cx, |this, cx| {
        this.leaving = true;
        cx.notify();
    })?;
    if !cx.update(|cx| cx.reduce_motion()) {
        cx.background_executor().timer(LEAVE).await;
    }
    this.update(cx, |_, cx| cx.emit(Linked { phrase }))
}

fn recent_chats() -> Vec<Chat> {
    api::messaging::get_conversations()
        .into_iter()
        .filter_map(|newest| api::messaging::get_conversation(newest.conversation_id).ok()?)
        .filter(|chat| !chat.request && !chat.locked && !chat.hidden && !chat.display_name.is_empty())
        // Leaves out Saved Messages.
        .filter_map(|chat| {
            let key = chat.peer.or((chat.kind == KIND_GROUP).then_some(chat.id))?;
            Some(Chat { name: chat.display_name.into(), key })
        })
        .take(crate::loose::CHATS)
        .collect()
}
