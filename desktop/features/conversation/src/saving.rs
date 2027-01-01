//! Files leave the app: into Downloads or another folder, to a chosen place, or a picture to the clipboard.

use std::fs::File;
use std::io::BufWriter;
use std::io::Cursor;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::bail;
use anyhow::ensure;
use gpui::App;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::Global;
use gpui::Image;
use gpui::ImageFormat;
use gpui::PathPromptOptions;
use gpui::Task;
use gpui::Window as Frame;
use gpui::prelude::*;
use image::DynamicImage;
use image::RgbaImage;
use pz::api::media::get_message_media;
use session::kept::SaveTo;
use ui::Choice;
use ui::Popup;
use ui::icon;

use crate::Conversation;
use crate::Event;
use crate::Id;
use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::pictures::pixels;

const REVEAL: &str = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" };

impl Conversation {
    pub(crate) fn media_choices(&self, all: &[Media], under: Option<&Media>, cx: &mut Context<Self>) -> Vec<Choice> {
        let this = cx.weak_entity();
        let act = |act: fn(&mut Self, Vec<Media>, &mut Frame, &mut Context<Self>), media: Vec<Media>| {
            let this = this.clone();
            move |window: &mut Frame, cx: &mut gpui::App| {
                this.update(cx, |this, cx| act(this, media, window, cx)).ok();
            }
        };
        let here: Vec<_> = all.iter().filter(|it| it.state == State::Here && it.sort != Sort::Sticker).cloned().collect();
        let one = under.or(all.first().filter(|_| all.len() == 1)).filter(|it| it.state == State::Here && it.sort != Sort::Sticker).cloned();
        let (mut choices, place) = (vec![], SaveTo::get());
        if let Some(one) = one {
            if one.sort == Sort::Photo {
                choices.push(Choice::new("Copy photo", act(|this, media, window, cx| this.copy_photo(&media[0], window, cx).detach(), vec![one.clone()])).icon(icon::actions::outlined::COPY));
            }
            match self.saved_at(&one) {
                Some(_) => choices.push(Choice::new(REVEAL, act(Self::save, vec![one.clone()])).icon(icon::actions::outlined::EXTERNAL_LINK)),
                None if matches!(place, SaveTo::Ask) => {},
                None => choices.push(Choice::new(format!("Save to {}", place.name()), act(Self::save, vec![one.clone()])).icon(icon::actions::outlined::DOWNLOAD)),
            }
            choices.push(Choice::new("Save as…", act(|this, media, window, cx| this.save_as(&media[0], window, cx), vec![one])).icon(icon::actions::outlined::EXPORT));
        }
        if here.len() > 1 {
            let all = if matches!(place, SaveTo::Ask) { "Save all…".into() } else { format!("Save all to {}", place.name()) };
            choices.push(Choice::new(all, act(Self::save, here)).icon(icon::actions::outlined::DOWNLOAD));
        }
        choices
    }

    /// Where it was saved, while it is still there.
    fn saved_at(&self, media: &Media) -> Option<&PathBuf> {
        self.saved.get(&media.item).filter(|path| path.exists())
    }

    /// To where the person wants files, and the last one is shown. One that is there already is only shown.
    pub(crate) fn save(&mut self, media: Vec<Media>, window: &mut Frame, cx: &mut Context<Self>) {
        let (saved, new): (Vec<_>, Vec<_>) = media.into_iter().partition(|it| self.saved_at(it).is_some());
        if let (Some(path), true) = (saved.last().and_then(|it| self.saved_at(it)), new.is_empty()) {
            return cx.reveal_path(path);
        }
        let folder = match SaveTo::get() {
            SaveTo::Ask if new.len() == 1 => return self.save_as(&new[0], window, cx),
            SaveTo::Ask => {
                let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Save here".into()) };
                let asked = choosing(cx.prompt_for_paths(options), cx);
                cx.background_spawn(async move { asked.await.ok()?.ok()??.pop() })
            },
            SaveTo::Folder(folder) => Task::ready(Some(folder)),
            SaveTo::Downloads => Task::ready(dirs::download_dir().or_else(dirs::home_dir)),
        };
        let new: Vec<_> = new.into_iter().filter(|it| self.saving.insert(it.item.clone())).collect();
        if new.is_empty() {
            return;
        }
        cx.notify();
        let (chat, items) = (self.chat.clone(), new.iter().map(|it| it.item.clone()).collect::<Vec<_>>());
        let work = cx.background_spawn(async move {
            let Some(folder) = folder.await else { return Ok((vec![], None)) };
            ensure!(folder.is_dir(), "The folder that files are saved to isn’t there. Choose another in Settings, Storage and data.");
            let save = |it: &Media| {
                for _ in 0..5 {
                    let path = free(&folder, &name_of(it))?;
                    match write(&path, false, |out| pour(&chat, it, out)) {
                        Ok(()) => return Ok((it.item.clone(), path)),
                        // Another one took the name meanwhile.
                        Err(_) if path.symlink_metadata().is_ok() => {},
                        Err(error) => return Err(error),
                    }
                }
                bail!("There are too many files with this name")
            };
            let (mut done, mut failed) = (vec![], None);
            for it in &new {
                match save(it) {
                    Ok(it) => done.push(it),
                    Err(error) => failed = failed.or(Some(error)),
                }
            }
            Ok::<_, anyhow::Error>((done, failed))
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            this.update_in(cx, |this, window, cx| {
                this.saving.retain(|it| !items.contains(it));
                cx.notify();
                match done {
                    Ok((done, failed)) => {
                        if let Some(error) = failed {
                            this.complain("Couldn’t save everything", &error, window, cx);
                        } else if let Some((_, path)) = done.last() {
                            cx.reveal_path(path);
                        }
                        this.saved.extend(done);
                    },
                    Err(error) => this.complain("Couldn’t save", &error, window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn save_as(&mut self, media: &Media, window: &mut Frame, cx: &mut Context<Self>) {
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let asked = cx.prompt_for_new_path(&folder, Some(&name_of(media)));
        let asked = choosing(asked, cx);
        let (chat, media) = (self.chat.clone(), media.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            // The person chose this name, and said yes if something was there.
            let done = cx.background_spawn(async move { write(&path, true, |out| pour(&chat, &media, out)) });
            if let Err(error) = done.await {
                this.update_in(cx, |this, window, cx| this.complain("Couldn’t save", &error, window, cx)).ok();
            }
        })
        .detach();
    }

    pub(crate) fn copy_photo(&mut self, media: &Media, window: &mut Frame, cx: &mut Context<Self>) -> Task<bool> {
        let (chat, media) = (self.chat.clone(), media.clone());
        let work: Task<Result<Vec<u8>>> = cx.background_spawn(async move {
            let mut bytes = vec![];
            pour(&chat, &media, &mut bytes)?;
            let still = pixels(&bytes)?;
            let image = RgbaImage::from_raw(still.width, still.height, still.rgba).context("no pixels")?;
            let mut png = Cursor::new(vec![]);
            DynamicImage::from(image).write_to(&mut png, image::ImageFormat::Png)?;
            Ok(png.into_inner())
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            let copied = done.is_ok();
            let told = this.update_in(cx, |this, window, cx| match done {
                Ok(png) => cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png))),
                Err(error) => this.complain("Couldn’t copy", &error, window, cx),
            });
            copied && told.is_ok()
        })
    }

    /// Something went wrong.
    pub(crate) fn complain(&self, title: &'static str, error: &anyhow::Error, window: &mut Frame, cx: &mut Context<Self>) {
        let (text, ok) = (error.to_string(), Choice::new("OK", |_, _| {}));
        let popup = cx.new(|cx| Popup::dialog(title, text, vec![ok], window, cx));
        cx.emit(Event::Open(popup));
    }
}

/// Pictures come without a name that says anything.
fn name_of(media: &Media) -> String {
    let end = media.name.rsplit_once('.').map(|(_, end)| end);
    match media.sort {
        Sort::Photo => format!("Photo.{}", end.unwrap_or("avif")),
        Sort::Video if media.name.starts_with("video.") => "Video.mp4".into(),
        // Older Android phones record the other one.
        Sort::Voice => if media.mime.contains("ogg") { "Voice message.ogg" } else { "Voice message.m4a" }.into(),
        _ => media.name.to_string(),
    }
}

/// The name, or the first with a number that is still free.
fn free(folder: &Path, name: &str) -> Result<PathBuf> {
    let (start, end) = name.rsplit_once('.').map_or((name, String::new()), |(start, end)| (start, format!(".{end}")));
    let mut paths = (1..1000).map(|i| folder.join(if i == 1 { name.into() } else { format!("{start} {i}{end}") }));
    // A link that leads nowhere is something too.
    paths.find(|path| path.symlink_metadata().is_err()).context("There are too many files with this name")
}

/// Nothing is left of one that fails.
fn write(path: &Path, over: bool, pour: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let folder = path.parent().context("no folder")?;
    let part = folder.join(format!(".{}.part", hex::encode(rand::random::<[u8; 8]>())));
    let done = (|| {
        let mut out = BufWriter::new(File::create_new(&part)?);
        // Before anything is in it, so that it never lies there unmarked.
        platform::mark_from_outside(&part);
        pour(&mut out)?;
        out.into_inner()?.sync_all()?;
        // Unlike renaming, a link never replaces what came there meanwhile. Some disks have none.
        if over || std::fs::hard_link(&part, path).is_err() {
            ensure!(over || path.symlink_metadata().is_err(), "There is a file with this name");
            std::fs::rename(&part, path)?;
        }
        Ok(())
    })();
    std::fs::remove_file(&part).ok();
    done
}

struct Choosing(bool);

impl Global for Choosing {}

/// Our own file panel takes the window's focus, which isn't leaving the app.
pub fn is_choosing(cx: &App) -> bool {
    cx.try_global::<Choosing>().is_some_and(|it| it.0)
}

pub fn choosing<T: 'static>(answer: impl Future<Output = T> + 'static, cx: &mut App) -> Task<T> {
    cx.set_global(Choosing(true));
    cx.spawn(async move |cx| {
        let answer = answer.await;
        cx.update(|cx| cx.set_global(Choosing(false)));
        answer
    })
}

pub(crate) fn export(chat: &Id, file: [u8; 32], mut out: &mut dyn Write) -> Result<()> {
    let record = pz::api::messaging::get_conversation(chat.clone())?.context("This chat is unavailable")?;
    if !record.locked {
        return pz::transfer::export(&file, &mut out);
    }
    let reader = pz::api::media::open_private_media(chat.clone(), file.to_vec())?;
    let mut at = 0;
    while at < reader.size() {
        let bytes = reader.read(at, 256 * 1024)?;
        ensure!(!bytes.is_empty(), "The file is incomplete");
        out.write_all(&bytes)?;
        at += bytes.len() as u64;
    }
    Ok(())
}

fn pour(chat: &Id, media: &Media, out: &mut dyn Write) -> Result<()> {
    match media.file {
        Some(file) => export(chat, file, out),
        None => {
            let blob = get_message_media(chat.clone(), media.item.clone())?.and_then(|it| it.blob).context("It is no longer here")?;
            Ok(out.write_all(&blob)?)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_replaced_or_left_half_written() {
        let folder = std::env::temp_dir().join(format!("promtuz-saving-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let part = |text: &'static str| move |out: &mut dyn Write| Ok(out.write_all(text.as_bytes())?);
        assert!(write(&folder.join("a.txt"), false, part("one")).is_ok());
        assert!(write(&folder.join("a.txt"), false, part("two")).is_err());
        assert!(write(&folder.join("b.txt"), false, |out| { out.write_all(b"half")?; anyhow::bail!("no") }).is_err());
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"one");
        assert_eq!(free(&folder, "a.txt").unwrap(), folder.join("a 2.txt"));
        assert!(write(&folder.join("a.txt"), true, part("three")).is_ok());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
