use std::time::Duration;

use common::crypto::verify_ed25519;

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

/// The version of the newest published release, read off the address GitHub forwards to.
pub async fn latest_release() -> Option<String> {
    let http = reqwest::Client::builder()
        .user_agent("promtuz")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .ok()?;
    let answer = http.get("https://github.com/promtuz/promtuz/releases/latest").send().await.ok()?;
    let to = answer.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
    to.rsplit_once("/tag/v").map(|(_, version)| version.into())
}
