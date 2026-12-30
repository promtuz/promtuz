use ed25519_dalek::SigningKey;
use tempfile::TempDir;

use crate::chats::conversation::Conversation;
use crate::chats::media::MediaRow;
use crate::chats::message::Message;
use crate::net::p2p::PeerLink;
use crate::net::test_support::TLS_SEED;
use crate::net::test_support::handshake;
use crate::state::Core;
use crate::transfer::store;
use crate::transfer::wire;

pub(crate) struct Device {
    pub core: &'static Core,
    pub dir:  TempDir,
}

/// Leaked to `'static` like the process's core. Spawns run on the calling test's runtime, so a
/// paused clock covers them.
pub(crate) fn device() -> Device {
    let (db, dir) = crate::test_support::data::stores();
    let core = Box::leak(Box::new(Core::new(Box::leak(Box::new(db)), crate::net::test_support::leaked())));
    Device { core, dir }
}

impl Device {
    pub fn pair(&self, ipk: [u8; 32]) {
        let db = self.core.db.contacts().lock();
        crate::people::contact::Contact::save_pending_tx(&db, ipk, "peer", 0).unwrap();
        crate::people::contact::Contact::mark_paired_tx(&db, &ipk).unwrap();
    }

    pub fn group(&self, members: &[[u8; 32]]) -> [u8; 16] {
        Conversation::join_group_tx(&self.core.db.messages().lock(), &members[0], members).unwrap()
    }

    pub fn retain(&self, bytes: &[u8], chunk: usize) -> ::store::files::Manifest {
        let manifest = manifest(bytes, chunk);
        let path = self.dir.path().join(hex::encode(manifest.file_id()));
        std::fs::write(&path, bytes).unwrap();
        store::retention_put_tx(
            &self.core.db.transfers().lock(),
            &manifest.file_id(),
            path.to_str().unwrap(),
            manifest.total_size,
            manifest.chunk_size,
            &postcard::to_allocvec(&manifest).unwrap(),
            u64::MAX,
        )
        .unwrap();
        manifest
    }

    /// Our outgoing attachment message in `conversation`, which scopes who may pull the file.
    pub fn offer(&self, me: [u8; 32], conversation: [u8; 16], manifest: &::store::files::Manifest) {
        let db = self.core.db.messages().lock();
        let sent = Message::save_outgoing_tx(&db, conversation, "", None, Some(me)).unwrap();
        let dispatch: [u8; 16] = sent.inner.dispatch_id.try_into().unwrap();
        let row = attachment(manifest.file_id(), manifest.total_size);
        crate::chats::media::save_tx(&db, &conversation, &dispatch, &row).unwrap();
    }

    pub fn partial(&self, file_id: &[u8; 32]) -> Option<store::Partial> {
        store::partial_get_tx(&self.core.db.transfers().lock(), file_id)
    }

    pub fn verified(&self, file_id: &[u8; 32]) -> u32 {
        let db = self.core.db.transfers().lock();
        store::partial_get_tx(&db, file_id).map_or(0, |p| store::verified_count_tx(&db, &p))
    }
}

pub(crate) fn attachment(file_id: [u8; 32], size: u64) -> MediaRow {
    MediaRow {
        kind: crate::chats::media::KIND_ATTACHMENT,
        group_id: None,
        mime: "application/octet-stream".into(),
        name: "f.bin".into(),
        size,
        width: 0,
        height: 0,
        duration_ms: 0,
        blob: None,
        thumb: None,
        file_id: Some(file_id.to_vec()),
        sticker: None,
        hd: None,
    }
}

pub(crate) fn manifest(bytes: &[u8], chunk: usize) -> ::store::files::Manifest {
    ::store::files::Manifest {
        total_size: bytes.len() as u64,
        chunk_size: chunk as u32,
        chunks:     bytes.chunks(chunk).map(|c| *blake3::hash(c).as_bytes()).collect(),
    }
}

/// `chunks` pieces of 1 KiB, each a different byte and the last one short.
pub(crate) fn content(seed: u8, chunks: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for i in 0..chunks {
        bytes.extend(vec![seed.wrapping_add(i as u8); if i + 1 == chunks { 517 } else { 1024 }]);
    }
    bytes
}

pub(crate) fn identity(id: u8) -> wire::Auth {
    identity_device(id, 1)
}

/// Another device of `identity(id)`.
pub(crate) fn identity_device(id: u8, device_id: common::proto::device::DeviceId) -> wire::Auth {
    let key = SigningKey::from_bytes(&[id; 32]);
    let tls_pub = SigningKey::from_bytes(&TLS_SEED).verifying_key().to_bytes();
    let device = common::proto::device::DeviceAuth::certify(&key, device_id, [id; 32], tls_pub);
    wire::Auth { ipk: key.verifying_key().to_bytes(), tls_pub, device }
}

/// The serving end (expecting `receiver`) and the pulling end (expecting `sender`) of one link.
pub(crate) struct Linked {
    pub server:     PeerLink,
    pub client:     PeerLink,
    pub _endpoints: [quinn::Endpoint; 2],
}

pub(crate) async fn linked(sender: &wire::Auth, receiver: &wire::Auth) -> Linked {
    let h = handshake().await;
    let mut server = crate::net::p2p::test_link(h.accepted.unwrap(), receiver.ipk);
    let mut client = crate::net::p2p::test_link(h.dialed.unwrap(), sender.ipk);
    (server.device, client.device) = (receiver.device.device_id, sender.device.device_id);
    Linked { server, client, _endpoints: h.endpoints }
}

/// `n` consecutive 20 ms frames of a 440 Hz tone, encoded as a call sends them.
pub(crate) fn tone_packets(n: usize) -> Vec<Vec<u8>> {
    use crate::call::audio::AudioPath;
    use crate::call::audio::FRAME_SAMPLES;
    use crate::call::audio::SAMPLE_RATE;
    let path = AudioPath::new().unwrap();
    let mut phase = 0f32;
    (0..n)
        .map(|_| {
            let pcm: Vec<u8> = (0..FRAME_SAMPLES)
                .flat_map(|_| {
                    phase += 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32;
                    ((phase.sin() * 8000.0) as i16).to_le_bytes()
                })
                .collect();
            path.encode(&pcm).unwrap()
        })
        .collect()
}
