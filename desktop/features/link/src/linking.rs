//! The conversation with core: a code, whoever scans it, their approval.

use std::time::Duration;

use anyhow::Result;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::EventEmitter;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use pz::api;
use pz::data::conversation::KIND_GROUP;
use qrcodegen::QrCode;
use qrcodegen::QrCodeEcc;
use qrcodegen::QrSegment;
use qrcodegen::Version;
use ui::Faces;
use ui::Qr;

const DESKTOP: u8 = 2;
const RETRY: Duration = Duration::from_secs(3);
/// The app opens without the chats after this. They keep coming in behind it.
const PATIENCE: Duration = Duration::from_secs(20);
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
    pub name:   SharedString,
    /// The most recent ones, once all have arrived.
    pub chats:  Vec<Chat>,
    pub leaving: bool,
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
        let mut this = Self { stage: Stage::GettingCode, failed: false, name, chats: vec![], leaving: false, task: Task::ready(()) };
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

    pub fn create(&mut self, name: String, cx: &mut Context<Self>) {
        self.set(Stage::Making, cx);
        let computer = self.name.to_string();
        self.task = cx.spawn(async move |this, cx| {
            // Fails only once the screen is gone.
            create(name, computer, &this, cx).await.ok();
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
                eprintln!("no link code: {error}");
                this.update(cx, |this, cx| this.set(Stage::Offline, cx))?;
                cx.background_executor().timer(RETRY).await;
                continue;
            },
        };
        let blocks = blocks(&code)?;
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
                eprintln!("the link code ended: {error}");
                // Codes last minutes. One that ends at once was turned down.
                let refused = cx.background_executor().now() - shown < RETRY;
                let stage = if refused { Stage::Offline } else { Stage::GettingCode };
                this.update(cx, |this, cx| this.set(stage, cx))?;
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
            eprintln!("linking didn't finish: {error}");
            this.update(cx, |this, cx| {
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

async fn create(name: String, computer: String, this: &WeakEntity<Linking>, cx: &mut AsyncApp) -> Result<()> {
    let work = cx.background_executor().clone();
    let made = work.spawn(async move {
        api::identity::enroll(name)?;
        recovery::set_due();
        for device in api::link::own_devices() {
            if let Err(error) = api::link::rename_device(device.id, computer.clone()).await {
                eprintln!("this computer has no name on the account: {error}");
            }
        }
        api::init::on_foreground();
        anyhow::Ok(Account { name: api::profile::profile_name().into(), ipk: api::profile::profile_identity() })
    });
    match made.await {
        Ok(account) => this.update(cx, |this, cx| this.set(Stage::Made(account), cx))?,
        // The approval of a code can land just before the code is put away.
        Err(_) if api::should_launch_app() => return this.update(cx, |_, cx| cx.emit(Linked { phrase: false })),
        Err(error) => {
            eprintln!("no new account: {error}");
            return this.update(cx, |this, cx| {
                this.failed = true;
                this.set(Stage::Naming, cx)
            });
        },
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
        .filter(|chat| !chat.request && !chat.display_name.is_empty())
        // Leaves out Saved Messages.
        .filter_map(|chat| {
            let key = chat.peer.or((chat.kind == KIND_GROUP).then_some(chat.id))?;
            Some(Chat { name: chat.display_name.into(), key })
        })
        .take(crate::loose::CHATS)
        .collect()
}

/// Always the same number of blocks, so one code can turn into the next.
fn blocks(code: &str) -> Result<Vec<bool>> {
    let version = Version::new((Qr::SIZE as u8 - 17) / 4);
    let segments = [QrSegment::make_bytes(code.as_bytes())];
    let qr = QrCode::encode_segments_advanced(&segments, QrCodeEcc::Low, version, version, None, true)?;
    Ok((0..Qr::SIZE as i32).flat_map(|y| (0..Qr::SIZE as i32).map(move |x| (x, y))).map(|(x, y)| qr.get_module(x, y)).collect())
}
