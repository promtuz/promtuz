//! Chunked-manifest types and the stream frame codec for P2P transfers.

use anyhow::Result;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

// Auth encodes to 129 bytes. The small limit stops parallel unauthenticated streams from
// allocating a large buffer before validation.
pub(crate) const AUTH_FRAME_LIMIT: usize = 512;

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Auth {
    pub ipk: [u8; 32],
    pub tls_pub: [u8; 32],
    /// Its certificate binds `tls_pub` to `ipk`.
    pub device: common::proto::device::DeviceAuth,
}

#[derive(Debug, thiserror::Error)]
#[error("invalid transfer frame: {0}")]
pub(crate) struct InvalidFrame(pub(crate) String);

pub async fn write_frame<T: Serialize>(w: &mut quinn::SendStream, v: &T) -> Result<()> {
    let bytes = postcard::to_allocvec(v)?;
    w.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
    w.write_all(&bytes).await?;
    Ok(())
}

pub(crate) async fn read_frame_limited<T: DeserializeOwned>(
    r: &mut quinn::RecvStream, limit: usize,
) -> Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let n = u32::from_le_bytes(len) as usize;
    if n > limit {
        return Err(InvalidFrame("frame too large".into()).into());
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await?;
    postcard::from_bytes(&buf).map_err(|e| InvalidFrame(e.to_string()).into())
}
