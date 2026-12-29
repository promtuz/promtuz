//! The QR stays on this machine. Each approval owns the channel that supplied its name.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use pz::devices::link;
use pz::state::core;

pub const EXPIRED: &str = "That code has expired. Choose a new one from the other device.";
const FAILED: &str =
    "Couldn't reach the other device. Check that it's online and still showing the code.";
const INVALID: &str = "Choose a picture of the device QR code shown in Promtuz.";
const WRONG_VERSION: &str = "Update Promtuz on both devices and try again.";

pub struct Request {
    pub name: String,
    pub kind: u8,
    pending: Option<Box<link::Pending>>,
}

impl Request {
    pub async fn scan(path: PathBuf) -> Result<Self, &'static str> {
        let code = core().spawn_blocking(move || read_code(&path)).await.map_err(|_| INVALID)??;
        core()
            .spawn(async move {
                let (candidate, pending) = link::prepare(&code).await.map_err(failure)?;
                Ok(Self { name: candidate.name, kind: candidate.kind, pending: Some(Box::new(pending)) })
            })
            .await
            .ok()
            .flatten()
            .ok_or(FAILED)?
    }

    pub fn time_left(&self) -> Duration {
        self.pending.as_deref().map_or(Duration::ZERO, link::Pending::time_left)
    }

    pub async fn approve(mut self) -> Result<(), &'static str> {
        let pending = self.pending.take().ok_or(EXPIRED)?;
        core()
            .spawn(link::decide_request(*pending, true))
            .await
            .ok()
            .flatten()
            .ok_or(FAILED)?
            .map_err(failure)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            core().spawn(link::decide_request(*pending, false));
        }
    }
}

fn failure(error: anyhow::Error) -> &'static str {
    let reason = error.to_string();
    if reason.contains("expired") || reason.contains("took too long") {
        EXPIRED
    } else if reason.contains("most devices") {
        "Remove one of your devices before linking another."
    } else if reason.contains("already linked") {
        "That device is already linked."
    } else if reason.contains("offline") {
        "You're offline. Reconnect and try again."
    } else {
        FAILED
    }
}

fn read_code(path: &Path) -> Result<String, &'static str> {
    let mut reader = image::ImageReader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .map_err(|_| INVALID)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| INVALID)?;
    let gray =
        if image.width().max(image.height()) > 2400 { image.thumbnail(2400, 2400) } else { image }
            .into_luma8();
    let mut image = rqrr::PreparedImage::prepare(gray);
    let grids = image.detect_grids();
    let mut codes = grids.iter().filter_map(|grid| grid.decode().ok().map(|(_, code)| code));
    let code = codes.next().ok_or(INVALID)?;
    if codes.next().is_some() {
        return Err("Choose a picture with just one device code.");
    }
    code.parse::<link::LinkCode>().map_err(|error| {
        if error.to_string().contains("update Promtuz") { WRONG_VERSION } else { INVALID }
    })?;
    Ok(code)
}
