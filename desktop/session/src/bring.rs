//! Finds the stickers in files, folders, and the packs that other apps save.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Result;
use anyhow::ensure;
use common::proto::sticker::LABEL_NAME_MAX;
use pz::api::stickers::NamedSticker;
use pz::api::stickers::add_to_sticker_tray;
use pz::api::stickers::linked_stickers;
use pz::platform::CoreError;
use zip::ZipArchive;

use crate::outbox;
use crate::outbox::Source;

/// More files than this are somebody's whole disk.
const MOST: usize = 2000;
const LARGEST: u64 = 32 << 20;
/// Of one zip, all of it is held at once.
const UNPACKED: u64 = 512 << 20;

/// A picture or a video that isn't a sticker yet.
pub struct Find {
    source: Source,
    image:  bool,
    name:   String,
    emoji:  String,
}

#[derive(Default)]
pub struct Found {
    /// What the pack it came in is called.
    pub title: String,
    pub all:   Vec<Find>,
    /// Files that are something else.
    pub other: usize,
}

impl Find {
    /// Makes a sticker of it, which is in the tray then. Blocks.
    pub fn keep(self) -> Result<NamedSticker> {
        Ok(add_to_sticker_tray(outbox::sticker(&self.source, self.image)?, self.name, self.emoji)?)
    }
}

/// Everything that can be a sticker in these files and folders. Blocks.
pub fn look(paths: &[PathBuf]) -> Found {
    let (mut found, mut left) = (Found::default(), VecDeque::from(paths.to_vec()));
    while let Some(path) = left.pop_front().filter(|_| found.all.len() < MOST) {
        // What was chosen itself may be a link, but one inside a folder could lead around in circles.
        if path.is_dir() {
            let mut inside: Vec<_> = path.read_dir().into_iter().flatten().flatten().filter(|it| it.file_type().is_ok_and(|it| !it.is_symlink())).map(|it| it.path()).collect();
            inside.retain(|it| !is_hidden(it));
            inside.sort_by_cached_key(|it| order(it));
            inside.into_iter().rev().for_each(|it| left.push_front(it));
        } else if ["zip", "wastickers"].contains(&&*extension(&path)) {
            let before = found.all.len();
            if unpack(&path, &mut found).is_err() && found.all.len() == before {
                found.other += 1;
            }
        } else {
            match kind(&path) {
                Some(image) => found.all.push(Find { image, name: called(&path), emoji: String::new(), source: Source::Path(path) }),
                None => found.other += 1,
            }
        }
    }
    found
}

/// The stickers behind a link.
pub async fn link(link: String) -> Result<Found, CoreError> {
    let (title, all) = linked_stickers(link).await?;
    let all = all.into_iter().map(|(bytes, emoji)| Find { source: Source::Bytes(bytes.into()), image: true, name: String::new(), emoji });
    Ok(Found { title, all: all.collect(), other: 0 })
}

/// `.wastickers` is a zip too: numbered pictures, `title.txt`, and a small icon for WhatsApp.
fn unpack(path: &Path, found: &mut Found) -> Result<()> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    let mut names: Vec<String> = zip.file_names().flatten().map(|it| it.into_owned()).collect();
    names.retain(|it| !it.ends_with('/') && !Path::new(it).components().any(|it| is_hidden(it.as_ref())));
    names.sort_by_cached_key(|it| order(Path::new(it)));
    let end = |it: &str, name: &str| Path::new(it).file_name().is_some_and(|it| it == name);
    let told = names.iter().position(|it| end(it, "contents.json")).map(|at| names.remove(at));
    let told = told.and_then(|it| serde_json::from_slice(&read(&mut zip, &it).ok()?).ok()).map_or_else(Default::default, contents);
    let title = names.iter().position(|it| end(it, "title.txt")).map(|at| names.remove(at)).and_then(|it| read(&mut zip, &it).ok());
    names.retain(|it| !end(it, "author.txt"));
    let mut room = UNPACKED;
    let title = title.map_or(told.0, |it| String::from_utf8_lossy(&it).into_owned());
    if found.title.is_empty() {
        found.title = title.trim().to_owned();
    }
    let icon = extension(path) == "wastickers" && names.iter().any(|it| extension(Path::new(it)) == "webp");
    for name in names.into_iter().filter(|it| !(icon && extension(Path::new(it)) == "png")) {
        let path = Path::new(&name);
        let image = kind(path).filter(|_| found.all.len() < MOST && room > 0);
        match image.and_then(|image| Some((image, read(&mut zip, &name).ok()?))) {
            Some((image, bytes)) => {
                room = room.saturating_sub(bytes.len() as u64);
                let emoji = path.file_name().and_then(|it| told.1.get(it.to_str()?)).cloned().unwrap_or_default();
                found.all.push(Find { source: Source::Bytes(bytes.into()), image, name: called(path), emoji });
            },
            None => found.other += 1,
        }
    }
    Ok(())
}

fn read(zip: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    zip.by_name(name)?.take(LARGEST + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LARGEST, "too large");
    Ok(bytes)
}

/// Of the pack that an app for WhatsApp stickers has inside: its title, and the emoji by file.
fn contents(json: serde_json::Value) -> (String, HashMap<String, String>) {
    let pack = json.pointer("/sticker_packs/0").unwrap_or(&json);
    let stickers = pack["stickers"].as_array().into_iter().flatten().filter_map(|it| {
        let emoji = it["emojis"].as_array()?.iter().filter_map(|it| it.as_str()).collect();
        Some((it["image_file"].as_str()?.to_owned(), emoji))
    });
    (pack["name"].as_str().unwrap_or_default().to_owned(), stickers.collect())
}

fn is_hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|it| it.to_string_lossy().starts_with('.') || it == "__MACOSX")
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Whether it is a picture, or else a video.
fn kind(path: &Path) -> Option<bool> {
    let mime = mime_guess::from_path(path).first()?;
    match mime.type_().as_str() {
        "image" => Some(true),
        "video" => Some(false),
        _ => None,
    }
}

/// 2 comes before 10.
fn order(path: &Path) -> (PathBuf, u64, String) {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let end = name.find(|c: char| !c.is_ascii_digit()).unwrap_or(name.len());
    (path.parent().map(Into::into).unwrap_or_default(), name[..end].parse().unwrap_or(u64::MAX), name)
}

/// The file's name, if a person gave it that.
fn called(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().replace(['_', '-', '.'], " ");
    let words: Vec<_> = stem.split_whitespace().collect();
    let says = |it: &&str| it.chars().count() > 2 && it.chars().all(char::is_alphabetic);
    let dull = ["sticker", "stickers", "image", "img", "photo", "picture", "file", "screenshot", "video", "gif", "animated", "whatsapp", "telegram", "untitled", "download"];
    let odd = |it: &&str| it.len() > 9 && it.chars().any(|c| c.is_ascii_digit());
    if words.iter().any(odd) || !words.iter().filter(|it| says(it)).any(|it| !dull.contains(&&*it.to_lowercase())) {
        return String::new();
    }
    words.join(" ").chars().take(LABEL_NAME_MAX).collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn packs_of_other_apps_are_read() {
        let folder = std::env::temp_dir().join(format!("promtuz-bring-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("in")).unwrap();
        let pack = |name: &str, files: &[(&str, &str)]| {
            let mut zip = zip::ZipWriter::new(File::create(folder.join(name)).unwrap());
            for (name, text) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        };
        pack("a.wastickers", &[("10.webp", "c"), ("2.webp", "b"), ("1.webp", "a"), ("tray.png", "t"), ("title.txt", "Cats \n"), ("author.txt", "me")]);
        let json = r#"{"sticker_packs":[{"name":"Dogs","stickers":[{"image_file":"01.webp","emojis":["🐶","😂"]}]}]}"#;
        pack("b.zip", &[("x/contents.json", json), ("x/01.webp", "d"), ("__MACOSX/01.webp", "no"), ("x/notes.pdf", "no")]);
        std::fs::write(folder.join("in/Laughing_cat.png"), "e").unwrap();
        std::fs::write(folder.join("in/.hidden.png"), "no").unwrap();
        std::fs::write(folder.join("z.zip"), "no zip").unwrap();
        let found = look(std::slice::from_ref(&folder));
        let all: Vec<_> = found.all.iter().map(|it| (String::from_utf8(it.source.read().unwrap().to_vec()).unwrap(), &*it.name, &*it.emoji)).collect();
        let want = [("a", "", ""), ("b", "", ""), ("c", "", ""), ("d", "", "🐶😂"), ("e", "Laughing cat", "")];
        assert_eq!(all, want.map(|(a, b, c)| (a.to_owned(), b, c)));
        assert_eq!((&*found.title, found.other), ("Cats", 2));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn names_are_those_people_gave() {
        for (file, name) in [("IMG_2041.png", ""), ("a91f22c0d1e7.webp", ""), ("sticker 12.webp", ""), ("no-thanks.gif", "no thanks"), ("AgADsgADVp1qCg.webp", ""), ("grumpy cat 2.png", "grumpy cat 2")] {
            assert_eq!(called(Path::new(file)), name, "{file}");
        }
    }
}
