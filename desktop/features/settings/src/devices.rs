//! The main device's side of linking. Leaving this page declines any unapproved request.

use std::time::Duration;

use gpui::AnyElement;
use gpui::Context;
use gpui::FutureExt as _;
use gpui::PathPromptOptions;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use platform::Owner;
use session::ConnectionState;
use session::Session;
use session::devices::EXPIRED;
use session::devices::Request;
use session::settings::Facts;
use session::settings::remove_other_devices;
use ui::Theme;

use crate::Settings;
use crate::kit::row;
use crate::kit::section;
use crate::kit::small;

#[derive(Default)]
pub(crate) struct Linking {
    step: Step,
    task: Option<Task<()>>,
}

#[derive(Default)]
enum Step {
    #[default]
    Ready,
    Scanning,
    Confirm(Request),
    Checking,
    Granting,
    Failed(&'static str),
}

impl Linking {
    pub fn cancel(&mut self) {
        if !matches!(self.step, Step::Granting) {
            *self = Self::default();
        }
    }

    pub fn busy(&self) -> bool {
        !matches!(self.step, Step::Ready | Step::Failed(_))
    }
}

impl Settings {
    pub(crate) fn link_row(
        &self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>,
    ) -> AnyElement {
        let online = matches!(
            Session::get(cx).read(cx),
            Session::Running(ConnectionState::Connected | ConnectionState::Syncing)
        );
        let mut buttons = div().flex().flex_none().gap(px(8.));
        let mut cancel = || {
            small("Cancel device request", "Cancel", false, theme, window, cx).on_click(
                cx.listener(|this, _, window, cx| {
                    this.linking.cancel();
                    this.focus(window, cx);
                    cx.notify();
                }),
            )
        };
        let (title, note) = match &self.linking.step {
            Step::Ready if facts.devices.len() >= 10 => {
                ("Device limit reached".into(), "Remove a device to link another.")
            },
            Step::Ready if !online => {
                ("Link a device".into(), "Connect to the internet to link another device.")
            },
            Step::Ready | Step::Failed(_) => {
                let choose =
                    small("Choose device QR image", "Choose image", false, theme, window, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_code(cx)));
                buttons = buttons.child(choose);
                let note = match self.linking.step {
                    Step::Failed(note) => note,
                    _ => {
                        "Open Promtuz on your other device and choose a picture of its QR code here."
                    },
                };
                ("Link a device".into(), note)
            },
            Step::Scanning => {
                buttons = buttons.child(cancel());
                ("Looking for your device…".into(), "Keep the code open on the other device.")
            },
            Step::Confirm(request) => {
                buttons = buttons.child(cancel());
                let approve = small("Approve device link", "Link", false, theme, window, cx)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.verify_device(false, window, cx)),
                    );
                buttons = buttons.child(approve);
                let kind = match request.kind {
                    0 => "phone",
                    1 => "tablet",
                    _ => "computer",
                };
                let name: String = request.name.chars().filter(|ch| !ch.is_control()).collect();
                let title = if name.trim().is_empty() {
                    format!("Link this {kind}?")
                } else {
                    format!("Link {name}?")
                };
                (
                    title,
                    "Only link your own device. It will get your chat history and can send messages as you.",
                )
            },
            Step::Checking => {
                buttons = buttons.child(cancel());
                ("Verifying it's you…".into(), "")
            },
            Step::Granting => ("Linking your device…".into(), "Keep Promtuz open on both devices."),
        };
        let mut line = row(title, note, theme);
        if wide < 520. {
            line = line.flex_col().items_start().gap(px(6.));
        }
        section("", vec![line.child(buttons).into_any_element()], "", theme).into_any_element()
    }

    fn choose_code(&mut self, cx: &mut Context<Self>) {
        if self.linking.busy() {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Read QR code".into()),
        });
        self.linking.step = Step::Scanning;
        self.linking.task = Some(cx.spawn(async move |this, cx| {
            let step = match chosen.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    match Request::scan(paths[0].clone())
                        .with_timeout(Duration::from_secs(40), cx.background_executor())
                        .await
                    {
                        Ok(Ok(request)) => Step::Confirm(request),
                        Ok(Err(note)) => Step::Failed(note),
                        Err(_) => Step::Failed("Couldn't reach the device. Try a new code."),
                    }
                },
                Ok(Ok(_)) => Step::Ready,
                _ => Step::Failed("Couldn't open your files. Try again."),
            };
            let remaining =
                if let Step::Confirm(request) = &step { Some(request.time_left()) } else { None };
            if this
                .update(cx, |this, cx| {
                    this.linking.step = step;
                    cx.notify();
                })
                .is_ok()
                && let Some(remaining) = remaining
            {
                cx.background_executor().timer(remaining).await;
                this.update(cx, |this, cx| {
                    this.linking.step = Step::Failed(EXPIRED);
                    cx.notify();
                })
                .ok();
            }
        }));
        cx.notify();
    }

    pub(crate) fn verify_device(
        &mut self, remove_all: bool, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let step = &mut self.linking.step;
        let request = match step {
            Step::Ready | Step::Failed(_) if remove_all => None,
            Step::Confirm(_) if !remove_all => {
                let Step::Confirm(request) = std::mem::take(step) else { return };
                Some(request)
            },
            _ => return,
        };
        let reason = if remove_all { "remove your other devices" } else { "link another device" };
        let owner = platform::confirm_owner(reason, cx);
        self.linking.step = Step::Checking;
        self.linking.task = Some(cx.spawn_in(window, async move |this, cx| {
            let left = request.as_ref().map_or(Duration::MAX, Request::time_left);
            let owner = owner
                .with_timeout(left.min(Duration::from_secs(90)), cx.background_executor())
                .await;
            if matches!(owner, Ok(Owner::Confirmed)) {
                platform::returned(cx).await;
            }
            let grant = this.update_in(cx, |this, window, cx| {
                cx.notify();
                this.linking.step = match owner {
                    _ if request.as_ref().is_some_and(|request| request.time_left().is_zero()) => {
                        Step::Failed(EXPIRED)
                    },
                    Ok(Owner::Cancelled) => Step::Ready,
                    Ok(Owner::Confirmed) if window.is_window_active() => {
                        if remove_all {
                            this.change(|_| (), remove_other_devices(), window, cx);
                            Step::Ready
                        } else {
                            Step::Granting
                        }
                    },
                    _ => Step::Failed(
                        "Couldn't verify it's you. Try again with your computer's sign-in method.",
                    ),
                };
                matches!(this.linking.step, Step::Granting)
            });
            if let (Ok(true), Some(request)) = (grant, request) {
                let result = request.approve().await;
                this.update(cx, |this, cx| {
                    this.linking.step = result.err().map_or(Step::Ready, Step::Failed);
                    this.read(cx);
                    cx.notify();
                })
                .ok();
            }
        }));
        cx.notify();
    }
}
