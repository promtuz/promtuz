//! Where backups go, when the last one was made, and what else can be done with them.

use std::path::Path;
use std::path::PathBuf;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use gpui::App;
use gpui::AsyncApp;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::PathPromptOptions;
use gpui::Render;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::svg;
use platform::DateStyle;
use pz::data::backup::BackupMergeReport;
use session::backup::Backups;
use ui::Face;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Qr;
use ui::Squircle;
use ui::Theme;
use ui::button;
use ui::clear;
use ui::focused;
use ui::frame_time;
use ui::icon;
use ui::mix;
use ui::surface;

const OWN: usize = 7;
const PLATE: f32 = 76.;
const KEY: &str = "Only your recovery phrase opens a backup. Without it, nobody can.";

pub struct Backup {
    qr:    Qr,
    sign:  Option<Vec<f32>>,
    cloud: Option<(&'static str, PathBuf)>,
    /// Whether this computer holds the account, not a phone.
    main:  bool,
    drawn: Option<Instant>,
    /// The buttons shown, in order.
    shown: Vec<Do>,
    /// The most rows so far, so that the panel keeps its height.
    rows:  usize,
    /// The buttons' by what they do, and the panel's own last.
    focus: Vec<FocusHandle>,
}

impl EventEmitter<DismissEvent> for Backup {}

impl Focusable for Backup {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[OWN].clone()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Cloud,
    Choose,
    Now,
    Save,
    Restore,
    Stop,
    Quiet,
}

impl Do {
    fn look(self) -> (&'static str, &'static str) {
        match self {
            Self::Save => ("Save a copy", icon::EXPORT),
            Self::Restore => ("Restore from a file", icon::DOWNLOAD),
            Self::Stop => ("Stop backing up", icon::CLOSE),
            Self::Quiet => ("Don't remind me", icon::VOLUME_OFF),
            Self::Now => ("Back up now", ""),
            Self::Choose => ("Choose a folder", ""),
            Self::Cloud => ("", ""),
        }
    }
}

impl Backup {
    pub fn new(main: bool, cx: &mut Context<Self>) -> Self {
        let backups = Backups::get(cx).clone();
        backups.update(cx, |backups, cx| backups.read(cx));
        cx.observe(&backups, |_, _, cx| cx.notify()).detach();
        cx.on_release(|_, cx| {
            Backups::get(cx).clone().update(cx, |backups, _| {
                if !backups.waiting {
                    backups.note = None;
                }
            })
        })
        .detach();
        Self {
            qr: Qr::default(),
            sign: ui::keep_sign(&cx.svg_renderer()),
            cloud: platform::cloud_folder(),
            main,
            drawn: None,
            shown: vec![],
            rows: 0,
            focus: (0..8).map(|_| cx.focus_handle().tab_stop(true)).collect(),
        }
    }

    fn act(&mut self, act: Do, cx: &mut Context<Self>) {
        let backups = Backups::get(cx).clone();
        // One file at a time.
        if backups.read(cx).waiting {
            return;
        }
        backups.update(cx, |backups, cx| {
            backups.note = None;
            match act {
                Do::Now => backups.make(cx),
                Do::Stop | Do::Quiet => backups.stop(cx),
                _ => cx.notify(),
            }
        });
        match act {
            Do::Cloud => {
                if let Some((_, drive)) = &self.cloud {
                    backups.update(cx, |backups, cx| backups.choose(drive.join("Promtuz"), cx));
                }
            },
            Do::Quiet => cx.emit(DismissEvent),
            Do::Choose => {
                let folder = pick(false, cx);
                wait(cx, async move |backups, cx| {
                    if let Some(folder) = folder.await? {
                        backups.update(cx, |backups, cx| backups.choose(folder, cx));
                    }
                    Ok(None)
                });
            },
            Do::Restore => {
                let file = pick(true, cx);
                wait(cx, async move |backups, cx| {
                    let Some(file) = file.await? else { return Ok(None) };
                    say(&backups, "Adding what's missing here…", cx);
                    let report = cx.background_spawn(async move { session::backup::merge(&file) }).await?;
                    Ok(Some(added(&report)))
                });
            },
            Do::Save => {
                let folder = std::env::home_dir().unwrap_or_default();
                let file = cx.prompt_for_new_path(&folder, Some("Promtuz backup.pzbk"));
                wait(cx, async move |backups, cx| {
                    let Some(file) = chosen(file.await)? else { return Ok(None) };
                    say(&backups, "Saving a copy…", cx);
                    cx.background_spawn(async move { session::backup::write(&file) }).await.map_err(|error| {
                        eprintln!("no copy was saved: {error:#}");
                        "The copy couldn't be saved there."
                    })?;
                    Ok(Some("Copy saved.".into()))
                });
            },
            Do::Now | Do::Stop => {},
        }
    }

    fn place(&self, file: &Path) -> SharedString {
        match &self.cloud {
            Some((name, drive)) if file.starts_with(drive) => (*name).into(),
            _ => {
                let folder = file.parent().unwrap_or(file);
                // A whole drive has no name.
                folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned().into()
            },
        }
    }

    /// The title, what it means, and whether something is wrong.
    fn words(&self, backups: &Backups) -> (SharedString, SharedString, bool) {
        let place = backups.file.as_ref().map(|file| self.place(file));
        match (backups.trouble, place, backups.made, backups.size) {
            _ if backups.is_busy() => ("Backing up…".into(), "A long history takes a moment.".into(), false),
            (Some(trouble), ..) => ("Couldn't back up".into(), trouble.into(), true),
            (_, Some(place), Some(made), Some(bytes)) => {
                let text = format!("{} in {place}, kept up to date while Promtuz is open.", size(bytes));
                (when(made).into(), text.into(), false)
            },
            (_, Some(place), ..) => {
                ("Can't find your backup".into(), format!("It was in {place}. Is its disk connected?").into(), true)
            },
            _ if self.main => {
                let text = "If this computer is lost, so are your chats. Keep a copy somewhere else, and Promtuz keeps it up to date.";
                ("Your chats aren't backed up".into(), text.into(), false)
            },
            _ => {
                let text = "They're on your phone too. A copy somewhere else is there if you lose both.";
                ("Your chats aren't backed up".into(), text.into(), false)
            },
        }
    }

    fn row(&self, act: Do, theme: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ((label, icon), focus) = (act.look(), &self.focus[act as usize]);
        let ring = focus.clone();
        let (over, accent) = (theme.card_high, theme.accent);
        div()
            .id(label)
            .role(Role::Button)
            .aria_label(label)
            .track_focus(focus)
            .relative()
            .h(px(38.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(12., move |hovered, window| {
                (if hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&ring, window)))
            }))
            .child(svg().path(icon).size(px(18.)).flex_none().text_color(theme.text))
            .child(div().relative().child(label))
            .on_click(cx.listener(move |this, _, _, cx| this.act(act, cx)))
    }

    fn next_button(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.shown.len().max(1);
        let at = self.shown.iter().position(|&act| self.focus[act as usize].is_focused(window));
        let next = match at {
            Some(at) => (at + if back { count - 1 } else { 1 }) % count,
            None => if back { count - 1 } else { 0 },
        };
        if let Some(&act) = self.shown.get(next) {
            self.focus[act as usize].focus(window, cx);
        }
    }
}

/// Goes on when the panel is closed.
fn wait(
    cx: &mut App,
    work: impl AsyncFnOnce(Entity<Backups>, &mut AsyncApp) -> Result<Option<SharedString>, &'static str> + 'static,
) {
    let backups = Backups::get(cx).clone();
    backups.update(cx, |backups, _| backups.waiting = true);
    cx.spawn(async move |cx| {
        let note = work(backups.clone(), cx).await;
        backups.update(cx, |backups, cx| {
            backups.waiting = false;
            backups.note = match note {
                Ok(note) => note.map(|note| (note, false)),
                Err(error) => Some((error.into(), true)),
            };
            cx.notify();
        });
    })
    .detach();
}

fn say(backups: &Entity<Backups>, note: &'static str, cx: &mut AsyncApp) {
    backups.update(cx, |backups, cx| {
        backups.note = Some((note.into(), false));
        cx.notify();
    });
}

fn chosen<E>(answer: Result<gpui::Result<Option<PathBuf>>, E>) -> Result<Option<PathBuf>, &'static str> {
    match answer {
        Ok(Err(error)) => {
            eprintln!("no file to choose: {error:#}");
            Err("Your files couldn't be opened.")
        },
        answer => Ok(answer.ok().and_then(Result::ok).flatten()),
    }
}

/// A file or a folder.
fn pick(file: bool, cx: &App) -> impl Future<Output = Result<Option<PathBuf>, &'static str>> + use<> {
    let options = PathPromptOptions { files: file, directories: !file, multiple: false, prompt: Some("Choose".into()) };
    let answer = cx.prompt_for_paths(options);
    async move { chosen(answer.await.map(|answer| answer.map(|paths| paths.and_then(|paths| paths.into_iter().next())))) }
}

fn size(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        mega if mega < 0.1 => format!("{} KB", (mega * 1e3).ceil()),
        mega if mega < 100. => format!("{mega:.1} MB"),
        mega => format!("{mega:.0} MB"),
    }
}

fn when(made: SystemTime) -> String {
    let at = |time: SystemTime| time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let day = |at: i64| (at + platform::offset_at(at) as i64).div_euclid(86_400);
    let (made, now) = (at(made), at(SystemTime::now()));
    match day(made) == day(now) {
        true => format!("Backed up at {}", platform::format_time(made, DateStyle::Clock)),
        false => format!("Backed up on {}", platform::format_time(made, DateStyle::Day)),
    }
}

fn added(report: &BackupMergeReport) -> SharedString {
    let count = |n: u32, one: &str| (n > 0).then(|| format!("{n} {one}{}", if n == 1 { "" } else { "s" }));
    let parts = [
        count(report.conversations_added, "chat"),
        count(report.contacts_added, "contact"),
        count(report.messages_added, "message"),
    ];
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    match parts.split_last() {
        None => "Everything in it is already here.".into(),
        Some((last, [])) => format!("Added {last}.").into(),
        Some((last, rest)) => format!("Added {} and {last}.", rest.join(", ")).into(),
    }
}

impl Render for Backup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let backups = Backups::get(cx).clone();
        let backups = backups.read(cx);
        let (title, text, wrong) = self.words(backups);
        let (kept, busy, waiting) = (backups.file.is_some(), backups.is_busy(), backups.waiting);
        let (note, failed) = backups.note.clone().unwrap_or((KEY.into(), false));
        let rows: &[Do] = match (kept, backups.is_missing()) {
            (true, _) => &[Do::Save, Do::Restore, Do::Stop],
            (_, true) => &[Do::Save, Do::Restore, Do::Quiet],
            _ => &[Do::Save, Do::Restore],
        };
        self.qr.show(match (&self.sign, busy, wrong || !kept) {
            (_, true, _) => Face::Shuffle,
            (_, _, false) => Face::Tick,
            (Some(sign), ..) => Face::Sign(sign.clone()),
            _ => Face::Shuffle,
        });
        let still = cx.reduce_motion();
        let dt = frame_time(self.drawn, cx);
        let moving = self.qr.step(if still { 0. } else { dt }, still);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let view = cx.entity();
        let plate = canvas(|_, _, _| (), move |bounds, _, window, cx| {
            let plate = Squircle::new(bounds, px(20.));
            plate.fill(rgb(0xFFFFFF), window);
            view.read(cx).qr.paint(&plate, bounds.size.width / Qr::PLATE, window);
        });
        let mut shown = vec![];
        let mut main = |act: Do, label: SharedString, main: bool, cx: &mut Context<Self>| {
            shown.push(act);
            button(label, main, &self.focus[act as usize], theme).flex_1().on_click(cx.listener(move |this, _, _, cx| this.act(act, cx)))
        };
        let buttons = match (kept, &self.cloud) {
            (true, _) => vec![
                main(Do::Choose, "Change folder".into(), false, cx),
                main(Do::Now, "Back up now".into(), true, cx).when(busy, |it| it.opacity(0.5)),
            ],
            (_, Some((name, _))) => vec![
                main(Do::Choose, "Choose a folder".into(), false, cx),
                main(Do::Cloud, format!("Use {name}").into(), true, cx),
            ],
            _ => vec![main(Do::Choose, "Choose a folder".into(), true, cx)],
        };
        shown.extend(rows);
        self.rows = self.rows.max(rows.len());
        let rows: Vec<_> = rows.iter().map(|&act| self.row(act, theme, cx)).collect();
        // The keyboard would be nowhere.
        if self.shown.iter().any(|act| !shown.contains(act) && self.focus[*act as usize].is_focused(window)) {
            self.focus[OWN].focus(window, cx);
        }
        self.shown = shown;
        let dim = if waiting { 0.5 } else { 1. };
        let wide = (f32::from(window.viewport_size().width) - 24.).min(420.);
        div()
            .id("backup")
            .role(Role::Dialog)
            .aria_label("Backup")
            .aria_description(format!("{title}. {text}"))
            .track_focus(&self.focus[OWN])
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.next_button(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.next_button(true, window, cx)))
            .relative()
            .w(px(wide - 12.))
            .p(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(plate.size(px(PLATE)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(if wide < 420. { 106. } else { 86. }))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .child(div().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().mt(px(2.)).text_color(if wrong { theme.danger } else { theme.muted }).child(text)),
                    ),
            )
            .child(div().mt(px(16.)).flex().gap(px(8.)).opacity(dim).children(buttons))
            .child(div().mt(px(8.)).min_h(px(38. * self.rows as f32)).flex().flex_col().opacity(dim).children(rows))
            .child(
                div()
                    .mt(px(10.))
                    .px(px(12.))
                    .min_h(px(36.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(if failed { theme.danger } else { theme.muted })
                    .child(note),
            )
    }
}
