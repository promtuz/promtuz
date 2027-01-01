//! Stickers behind a link of another app. They are read from that app's public store.

use std::sync::Arc;
use std::time::Duration;

use aes::Aes256;
use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use cbc::cipher::BlockModeDecrypt;
use cbc::cipher::KeyIvInit;
use cbc::cipher::block_padding::Pkcs7;
use hkdf::Hkdf;
use hmac::Hmac;
use hmac::KeyInit;
use hmac::Mac;
use reqwest::Client;
use reqwest::Url;
use reqwest::redirect::Policy;
use sha2::Sha256;
use tokio::sync::Semaphore;

use super::Refused;
use crate::state::core;

const LARGEST: usize = 5 * 1024 * 1024;
const MOST: usize = 200;
const AT_ONCE: usize = 8;
const SIGNAL: &str = "https://cdn-ca.signal.org/stickers";

/// A picture as the other app has it, and its emoji.
pub type Linked = (Vec<u8>, String);

/// What a pack is called, if it says, and its pictures.
pub async fn open(link: &str) -> Result<(String, Vec<Linked>)> {
    let link = link.trim();
    let link = if link.contains("://") { link.to_owned() } else { format!("https://{link}") };
    let url = Url::parse(&link).map_err(|_| refused("This isn't a link."))?;
    let http = Client::builder().timeout(Duration::from_secs(30)).redirect(Policy::none()).referer(false).build()?;
    match (url.scheme(), url.host_str().unwrap_or_default()) {
        ("https", "signal.art") | ("sgnl", "addstickers") => {
            let (id, key) = signal_pack(&url).ok_or_else(|| refused("This link to a Signal pack isn't complete."))?;
            signal(http, &id, &key).await
        },
        ("https", "cdn.discordapp.com" | "media.discordapp.net") if url.path().starts_with("/stickers/") || url.path().starts_with("/emojis/") => {
            ensure!(!url.path().ends_with(".json"), refused("Discord's own moving stickers can't be brought in."));
            Ok((String::new(), vec![(get(&http, url).await?, String::new())]))
        },
        ("https", "t.me" | "telegram.me") => Err(refused("Telegram packs can't be opened by their link.")),
        _ => Err(refused("This link isn't to a Signal pack or a Discord sticker.")),
    }
}

fn refused(why: &str) -> anyhow::Error {
    anyhow::Error::new(Refused(why.into()))
}

async fn get(http: &Client, url: Url) -> Result<Vec<u8>> {
    let mut answer = http.get(url).send().await.map_err(reqwest::Error::without_url)?;
    ensure!(answer.status().is_success(), refused("There is nothing behind this link."));
    let mut bytes = vec![];
    while let Some(part) = answer.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(bytes.len() + part.len() <= LARGEST, "over {LARGEST} bytes");
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

/// Its id as it is written, and its key. Both are behind the `#`, or the `?` in the app's own links.
fn signal_pack(url: &Url) -> Option<(String, [u8; 32])> {
    let said = url.fragment().or(url.query())?;
    let find = |name: &str| said.split('&').find_map(|it| it.strip_prefix(name)?.strip_prefix('='));
    let id: [u8; 16] = hex::decode(find("pack_id")?).ok()?.try_into().ok()?;
    Some((hex::encode(id), hex::decode(find("pack_key")?).ok()?.try_into().ok()?))
}

async fn signal(http: Client, id: &str, key: &[u8; 32]) -> Result<(String, Vec<Linked>)> {
    let mut keys = [0; 64];
    Hkdf::<Sha256>::new(Some(&[0; 32]), key).expand(b"Sticker Pack", &mut keys).expect("64 bytes is a valid HKDF length");
    let manifest = get(&http, Url::parse(&format!("{SIGNAL}/{id}/manifest.proto"))?).await?;
    let (title, all) = read_pack(&unseal(&keys, &manifest)?).context("a Signal pack that can't be read")?;
    let lanes = Arc::new(Semaphore::new(AT_ONCE));
    let jobs = all.into_iter().take(MOST).map(|(at, emoji)| {
        let (http, lanes, url) = (http.clone(), lanes.clone(), format!("{SIGNAL}/{id}/full/{at}"));
        core().spawn(async move {
            let _lane = lanes.acquire().await?;
            anyhow::Ok((unseal(&keys, &get(&http, Url::parse(&url)?).await?)?, emoji))
        })
    });
    let mut stickers = vec![];
    for job in jobs.collect::<Vec<_>>() {
        stickers.push(job.await?.context("stopped")??);
    }
    Ok((title, stickers))
}

/// Signal's attachments: 16 bytes to begin with, what is sealed, and 32 that prove it.
fn unseal(keys: &[u8; 64], sealed: &[u8]) -> Result<Vec<u8>> {
    ensure!(sealed.len() >= 48, "too short to be sealed");
    let (said, proof) = sealed.split_at(sealed.len() - 32);
    let mut mac = Hmac::<Sha256>::new_from_slice(&keys[32..])?;
    mac.update(said);
    mac.verify_slice(proof).map_err(|_| refused("This link to a Signal pack isn't complete."))?;
    let open = cbc::Decryptor::<Aes256>::new_from_slices(&keys[..32], &said[..16])?;
    open.decrypt_padded_vec::<Pkcs7>(&said[16..]).map_err(|_| anyhow::anyhow!("bad padding"))
}

/// A number of a protobuf message, what it holds if it is bytes, and the rest.
fn field(from: &[u8]) -> Option<(u64, u64, &[u8], &[u8])> {
    fn number(from: &[u8]) -> Option<(u64, &[u8])> {
        let end = from.iter().take(10).position(|it| it & 0x80 == 0)?;
        let all = from[..=end].iter().rev().fold(0u64, |all, it| all << 7 | (it & 0x7F) as u64);
        Some((all, &from[end + 1..]))
    }
    let (tag, rest) = number(from)?;
    let (value, rest) = number(rest)?;
    match tag & 7 {
        0 => Some((tag >> 3, value, &[], rest)),
        2 => {
            let (held, rest) = rest.split_at_checked(value as usize)?;
            Some((tag >> 3, 0, held, rest))
        },
        _ => None,
    }
}

/// `StickerPack` of Signal's `Stickers.proto`: a title in 1 and the stickers in 4, each with its
/// place in 1 and an emoji in 2.
fn read_pack(mut from: &[u8]) -> Option<(String, Vec<(u64, String)>)> {
    let (mut title, mut all) = (String::new(), vec![]);
    while !from.is_empty() {
        let (name, _, held, rest) = field(from)?;
        from = rest;
        match name {
            1 => title = String::from_utf8_lossy(held).into_owned(),
            4 => {
                let (mut it, mut held) = ((0, String::new()), held);
                while !held.is_empty() {
                    let (name, value, text, rest) = field(held)?;
                    held = rest;
                    match name {
                        1 => it.0 = value,
                        2 => it.1 = String::from_utf8_lossy(text).into_owned(),
                        _ => {},
                    }
                }
                all.push(it);
            },
            _ => {},
        }
    }
    Some((title, all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_pack_is_read() {
        let pack = [b"\x0a\x04Cats\x12\x02me\x1a\x00".as_slice(), b"\x22\x06\x12\x04\xF0\x9F\x98\xB9", b"\x22\x05\x08\xAC\x02\x12\x00"].concat();
        assert_eq!(read_pack(&pack), Some(("Cats".into(), vec![(0, "😹".into()), (300, String::new())])));
        assert_eq!(read_pack(&pack[..pack.len() - 1]), None);
        assert_eq!(read_pack(b"\x22\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\x01"), None);
    }

    #[test]
    fn only_a_whole_link_is_a_pack() {
        let (id, key) = ("ab".repeat(16), "cd".repeat(32));
        let read = |link: String| signal_pack(&Url::parse(&link).unwrap());
        assert_eq!(read(format!("https://signal.art/addstickers/#pack_id={id}&pack_key={key}")), Some((id.clone(), [0xCD; 32])));
        assert_eq!(read(format!("sgnl://addstickers/?pack_id={id}&pack_key={key}")), Some((id.clone(), [0xCD; 32])));
        assert_eq!(read(format!("https://signal.art/addstickers/#pack_id=../{id}&pack_key={key}")), None);
        assert_eq!(read(format!("https://signal.art/addstickers/#pack_id={id}")), None);
    }
}
