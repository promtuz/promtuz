use std::time::Duration;

use common::crypto::verify_ed25519;
use sha2::Digest;
use sha2::Sha256;

const LARGEST: usize = 200 << 20;

const UPDATE_MANIFEST_PUBLIC_KEY: [u8; 32] = [
    0x29, 0x87, 0x89, 0xd7, 0x6c, 0xfe, 0x24, 0xcf, 0x88, 0xd6, 0xa1, 0x92, 0x1a, 0x32, 0xb9, 0xaa,
    0x00, 0xf2, 0x57, 0x5d, 0xb2, 0x9f, 0x21, 0x62, 0x14, 0x8d, 0xf1, 0xfc, 0x77, 0xeb, 0x07, 0xbb,
];

/// Verify detached Ed25519 signature over unchanged update manifest bytes.
#[uniffi::export]
pub fn verify_update_manifest(manifest: Vec<u8>, signature: Vec<u8>) -> bool {
    let Ok(signature) = signature.as_slice().try_into() else { return false };
    verify_ed25519(&UPDATE_MANIFEST_PUBLIC_KEY, &manifest, signature).is_ok()
}

/// A version of the desktop app that is out, as its maker signed it.
pub struct Offer {
    pub version: String,
    file:        String,
    sha256:      [u8; 32],
    size:        usize,
}

impl Offer {
    pub fn url(&self) -> Option<String> {
        Some(format!("{}/files/{}", server()?, self.file))
    }
}

/// Development builds have a server only where one is named.
fn server() -> Option<String> {
    if cfg!(debug_assertions) { std::env::var("PROMTUZ_UPDATE_URL").ok() } else { Some("https://apt.promtuz.dev/desktop".into()) }
}

fn key() -> [u8; 32] {
    let named = std::env::var("PROMTUZ_UPDATE_KEY").ok().filter(|_| cfg!(debug_assertions));
    named.and_then(|key| hex::decode(key).ok()?.try_into().ok()).unwrap_or(UPDATE_MANIFEST_PUBLIC_KEY)
}

/// `early` for those who try versions out before everyone gets them. The system is `macos-aarch64`, for one.
pub async fn offer(system: &str, early: bool) -> Option<Offer> {
    let channel = if early { "early" } else { "everyone" };
    read(&get(&format!("{}/{channel}/{system}", server()?), 4096).await?, system, &key())
}

/// Its archive, once that is what was signed.
pub async fn fetch(offer: &Offer) -> Option<Vec<u8>> {
    let bytes = get(&offer.url()?, offer.size).await?;
    (bytes.len() == offer.size && Sha256::digest(&bytes)[..] == offer.sha256).then_some(bytes)
}

/// The signature in hex on a line of its own, and below it what it is for: a first line that no other signed file has,
/// the system, the version, the file, its hash and its size.
fn read(manifest: &[u8], system: &str, key: &[u8; 32]) -> Option<Offer> {
    let (signature, signed) = std::str::from_utf8(manifest).ok()?.split_once('\n')?;
    let signature: [u8; 64] = hex::decode(signature).ok()?.try_into().ok()?;
    verify_ed25519(key, signed.as_bytes(), &signature).ok()?;
    let ["promtuz desktop update", for_system, version, file, sha256, size] = signed.lines().collect::<Vec<_>>()[..] else { return None };
    let offer = Offer {
        version: version.into(),
        file: file.into(),
        sha256: hex::decode(sha256).ok()?.try_into().ok()?,
        size: size.parse().ok()?,
    };
    (for_system == system && offer.size <= LARGEST).then_some(offer)
}

fn http() -> Option<reqwest::Client> {
    let timeout = Duration::from_secs(20);
    reqwest::Client::builder().user_agent("promtuz").redirect(reqwest::redirect::Policy::none()).connect_timeout(timeout).read_timeout(timeout).build().ok()
}

async fn get(url: &str, most: usize) -> Option<Vec<u8>> {
    let mut answer = http()?.get(url).send().await.ok()?;
    let mut bytes = vec![];
    if answer.status() != reqwest::StatusCode::OK {
        return None;
    }
    while let Some(part) = answer.chunk().await.ok()? {
        bytes.extend_from_slice(&part);
        if bytes.len() > most {
            return None;
        }
    }
    Some(bytes)
}

/// The version of the newest published release, read off the address GitHub forwards to.
pub async fn latest_release() -> Option<String> {
    let answer = http()?.get("https://github.com/promtuz/promtuz/releases/latest").send().await.ok()?;
    let to = answer.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
    to.rsplit_once("/tag/v").map(|(_, version)| version.into())
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::Signer;

    use super::*;

    #[test]
    fn only_what_was_signed_for_this_system_is_offered() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let public = key.verifying_key().to_bytes();
        let sign = |text: &str| format!("{}\n{text}", hex::encode(key.sign(text.as_bytes()).to_bytes())).into_bytes();
        let text = format!("promtuz desktop update\nmacos-aarch64\n0.7.4\na.tar.xz\n{}\n12\n", "ab".repeat(32));
        let good = sign(&text);
        assert_eq!(read(&good, "macos-aarch64", &public).unwrap().version, "0.7.4");
        assert!(read(&good, "linux-x86_64", &public).is_none());
        assert!(read(&good, "macos-aarch64", &UPDATE_MANIFEST_PUBLIC_KEY).is_none());
        let changed = String::from_utf8(good).unwrap().replace("0.7.4", "0.7.5");
        assert!(read(changed.as_bytes(), "macos-aarch64", &public).is_none());
        for other in ["{}", "", &text.replace("desktop", "android"), &text.replace("\n12\n", "\n999999999999\n")] {
            assert!(read(&sign(other), "macos-aarch64", &public).is_none(), "{other}");
        }
    }
}
