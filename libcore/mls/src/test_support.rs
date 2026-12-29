//! In-process MLS members, each with its own in-memory MLS database.

use std::sync::Arc;

use common::proto::mls_wire::GroupBranch;
use common::proto::mls_wire::GroupChange;
use common::proto::mls_wire::SignedChange;
use common::proto::mls_wire::WelcomeEnvelopeP;
use common::proto::mls_wire::group_change_signing_input;
use anyhow::Result;
use ed25519_dalek::Signer as _;
use ed25519_dalek::SigningKey;
use openmls::prelude::Capabilities;
use openmls::prelude::CredentialWithKey;
use openmls::prelude::KeyPackage;
use openmls::prelude::LeafNodeParameters;
use openmls::prelude::MlsGroupJoinConfig;
use openmls::prelude::MlsMessageOut;
use openmls::prelude::PURE_CIPHERTEXT_WIRE_FORMAT_POLICY;
use openmls::prelude::ProcessedMessageContent;
use openmls::prelude::ProtocolMessage;
use openmls::prelude::StagedCommit;
use openmls::prelude::StagedWelcome;
use openmls::prelude::tls_codec::Serialize as _;
use openmls_basic_credential::SignatureKeyPair;
use openmls_traits::types::SignatureScheme;
use parking_lot::Mutex;
use rusqlite::Connection;

use common::proto::device::DeviceAuth;
use common::proto::device::DeviceId;

use crate::CommitOutcome;
use crate::ThisDevice;
use crate::branch_proof as proof;
use crate::policy;
use crate::recovery as journal;
use store::Stores;
use crate::group::GROUP_META_EXTENSION;
use crate::GroupMeta;
use crate::MLS_PADDING_SIZE;
use crate::MlsGroupHandle;
use crate::PROMTUZ_CIPHERSUITE;
use crate::PromtuzMlsProvider;
use crate::credential::bound_credential;
use crate::group::mls_message_from_bytes;

/// A device: an identity, its certified device key, one leaf signer and its own MLS database.
pub struct Party {
    pub ipk:      [u8; 32],
    pub identity: SigningKey,
    pub device:   ThisDevice,
    pub leaf:     SignatureKeyPair,
    pub db:       Arc<Mutex<Connection>>,
    pub provider: PromtuzMlsProvider,
}

impl Party {
    pub fn new(seed: u8) -> Self {
        Self::device(seed, 1)
    }

    /// Device `id` of the identity seeded by `seed`.
    pub fn device(seed: u8, id: DeviceId) -> Self {
        let db = Stores::in_memory(String::new()).mls();
        let provider = PromtuzMlsProvider::new(db.clone());
        let identity = SigningKey::from_bytes(&[seed; 32]);
        let device = device(seed, id);
        let leaf = SignatureKeyPair::new(SignatureScheme::ED25519).unwrap();
        leaf.store(provider.storage()).unwrap();
        Self { ipk: identity.verifying_key().to_bytes(), identity, device, leaf, db, provider }
    }

    /// The leaf key under a credential from its certified device.
    pub fn credential(&self) -> CredentialWithKey {
        let credential = bound_credential(&self.device.auth, self.device.key(), self.leaf.public());
        CredentialWithKey {
            credential:    credential.into(),
            signature_key: self.leaf.public().into(),
        }
    }

    /// A KeyPackage for `credential`, its private half kept in this party's database.
    pub fn key_package(&self, credential: CredentialWithKey) -> KeyPackage {
        KeyPackage::builder()
            .leaf_node_capabilities(Capabilities::new(
                None,
                Some(&[PROMTUZ_CIPHERSUITE]),
                Some(&[GROUP_META_EXTENSION]),
                None,
                None,
            ))
            .build(PROMTUZ_CIPHERSUITE, &self.provider, &self.leaf, credential)
            .unwrap()
            .key_package()
            .clone()
    }

    pub fn kp(&self) -> KeyPackage {
        self.key_package(self.credential())
    }

    pub fn group(&self, gid: &[u8; 32]) -> MlsGroupHandle {
        MlsGroupHandle::load(&self.provider, gid).unwrap().unwrap()
    }

    /// Joins from `welcome` with the app's join settings but none of its Welcome checks.
    pub fn join(&self, welcome: &MlsMessageOut) -> MlsGroupHandle {
        let config = MlsGroupJoinConfig::builder()
            .use_ratchet_tree_extension(true)
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .padding_size(MLS_PADDING_SIZE)
            .sender_ratchet_configuration(crate::sender_ratchet(1))
            .build();
        let welcome = welcome.clone().into_welcome().unwrap();
        let staged =
            StagedWelcome::new_from_welcome(&self.provider, &config, welcome, None).unwrap();
        MlsGroupHandle::wrap(staged.into_group(&self.provider).unwrap())
    }

    /// A commit that only refreshes this party's leaf, left pending.
    pub fn update(&self, group: &mut MlsGroupHandle) -> MlsMessageOut {
        let params = LeafNodeParameters::default();
        group.openmls().self_update(&self.provider, &self.leaf, params).unwrap().into_commit()
    }

    pub fn seal(&self, group: &mut MlsGroupHandle, body: &[u8]) -> MlsMessageOut {
        group.create_application_message(&self.provider, &self.leaf, body).unwrap()
    }

    /// What `group` makes of `msg`, which must decrypt.
    pub fn receive(
        &self, group: &mut MlsGroupHandle, msg: &MlsMessageOut,
    ) -> ProcessedMessageContent {
        group.process_incoming(&self.provider, wire(msg)).unwrap().content
    }

    /// `change`, signed for `group`'s epoch and branch.
    pub fn sign(&self, group: &MlsGroupHandle, change: GroupChange) -> SignedChange {
        let (gid, epoch, branch) = (group.group_id(), group.epoch(), group.branch_id());
        let input = group_change_signing_input(&gid, epoch, &branch, &self.ipk, &change).unwrap();
        SignedChange {
            by: self.ipk.into(),
            epoch,
            branch: branch.into(),
            change,
            device: self.device.auth,
            sig: self.device.sign(&input).to_bytes().into(),
        }
    }

    /// `welcome` as this party's envelope to `to`, who joins with `kp`.
    pub fn envelope(
        &self, to: &Party, gid: [u8; 32], welcome: MlsMessageOut, kp: &KeyPackage,
    ) -> WelcomeEnvelopeP {
        let (from, signer) = (self.ipk, &self.device);
        crate::make_welcome_envelope(welcome, gid, from, to.ipk, kp_ref(kp), signer).unwrap()
    }
}

pub fn kp_ref(kp: &KeyPackage) -> [u8; 32] {
    let reference = kp.hash_ref(&crate::provider::crypto()).unwrap();
    reference.as_slice().try_into().unwrap()
}

/// `founder` founds `gid`, a pair when `meta` is `None`, adds `members` in one commit, and each
/// joins from the Welcome.
pub fn found<const N: usize>(
    founder: &Party, gid: [u8; 32], meta: Option<&GroupMeta>, members: [&Party; N],
) -> (MlsGroupHandle, [MlsGroupHandle; N]) {
    let (provider, leaf) = (&founder.provider, &founder.leaf);
    let mut group =
        MlsGroupHandle::create(provider, leaf, founder.credential(), &gid, meta).unwrap();
    let (_, welcome) = group.add_members(provider, leaf, &members.map(Party::kp)).unwrap();
    group.merge_pending_commit(provider).unwrap();
    (group, members.map(|m| m.join(&welcome)))
}

/// `msg` as it arrives off the wire.
pub fn wire(msg: &MlsMessageOut) -> ProtocolMessage {
    let bytes = msg.tls_serialize_detached().unwrap();
    mls_message_from_bytes(&bytes).unwrap().try_into_protocol_message().unwrap()
}

pub fn commit_of(content: ProcessedMessageContent) -> StagedCommit {
    match content {
        ProcessedMessageContent::StagedCommitMessage(staged) => *staged,
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// Every openmls storage row and group size, to compare a database before and after.
#[derive(Debug, PartialEq)]
pub struct Dump(Vec<StorageRow>, Vec<(Vec<u8>, i64)>);
type StorageRow = (Vec<u8>, i64, Vec<u8>, Vec<u8>);

pub fn dump(conn: &Mutex<Connection>) -> Dump {
    let conn = conn.lock();
    let sql = "SELECT group_id, key_tag, sub_key, value FROM mls_storage ORDER BY 1, 2, 3";
    let rows = store::all(&conn, sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)));
    let sql = "SELECT group_id, total_bytes FROM mls_group_size ORDER BY 1";
    let sizes = store::all(&conn, sql, [], |r| Ok((r.get(0)?, r.get(1)?)));
    Dump(rows.unwrap(), sizes.unwrap())
}

/// Runs `f` while every `event` (say `INSERT ON mls_branches`) fails as a full disk would.
pub fn with_failing_trigger<T>(conn: &Mutex<Connection>, event: &str, f: impl FnOnce() -> T) -> T {
    let fail = "BEGIN SELECT RAISE(ABORT, 'disk failure'); END";
    conn.lock()
        .execute_batch(&format!("CREATE TEMP TRIGGER failing BEFORE {event} {fail}"))
        .unwrap();
    let out = f();
    conn.lock().execute_batch("DROP TRIGGER failing").unwrap();
    out
}

/// Device `id` of the identity seeded by `seed`.
pub fn device(seed: u8, id: DeviceId) -> ThisDevice {
    let key = SigningKey::from_bytes(&[seed ^ id as u8 ^ 0x80; 32]);
    let pk = key.verifying_key().to_bytes();
    let auth = DeviceAuth::certify(&SigningKey::from_bytes(&[seed; 32]), id, pk, pk);
    ThisDevice::from_parts(auth, key)
}

/// A device of `ipk` for signatures nobody checks.
pub fn unsigned_device(ipk: [u8; 32]) -> DeviceAuth {
    let mut auth = DeviceAuth::from_bytes(&[0; DeviceAuth::LEN]).unwrap();
    auth.ipk = ipk.into();
    auth
}

pub struct Commit {
    pub parent:            [u8; 32],
    pub bytes:             Vec<u8>,
    pub proof:             GroupBranch,
    pub history:           Vec<GroupBranch>,
    pub welcome:           Option<MlsMessageOut>,
    pub encrypted_history: Vec<u8>,
}

/// `by` commits `change` with `adds` on its live head, or only the adds when there is no change.
pub fn commit(
    by: &Party, gid: [u8; 32], change: Option<GroupChange>, adds: Vec<KeyPackage>,
) -> Result<Commit> {
    let signed = change.map(|c| by.sign(&by.group(&gid), c));
    commit_signed(by, gid, signed, adds)
}

/// `by` commits a change someone else signed.
pub fn commit_signed(
    by: &Party, gid: [u8; 32], signed: Option<common::proto::mls_wire::SignedChange>, adds: Vec<KeyPackage>,
) -> Result<Commit> {
    let mut tx = journal::Transaction::open(&by.provider, gid, None)?.unwrap();
    let parent = tx.parent;
    let before = tx.group.meta().unwrap().effective();
    let (message, welcome) = if let Some(signed) = &signed {
        let mut meta = tx.group.meta().unwrap();
        meta.state =
            Some(tx.group.state_after_change(&by.ipk, signed).map_err(anyhow::Error::msg)?);
        let removes = match &signed.change {
            GroupChange::MemberRequest(request) => {
                vec![tx.group.member_index_by_ipk(&request.who.0).unwrap()]
            },
            GroupChange::Remove { who } => tx.group.member_indices_by_ipk(&who.0),
            GroupChange::Devices { list, remove, .. } => remove
                .iter()
                .filter_map(|d| tx.group.device_index(&list.ipk.0, *d))
                .collect(),
            _ => vec![],
        };
        tx.group.commit_meta(&tx.provider, &by.leaf, &meta, adds, removes)?
    } else {
        let (message, welcome) = tx.group.add_members(&tx.provider, &by.leaf, &adds)?;
        (message, Some(welcome))
    };
    let bytes = message.tls_serialize_detached()?;
    tx.group.merge_pending_commit(&tx.provider)?;
    let rank = before.rank(&by.ipk, signed.as_ref().map(|s| &s.change));
    let proof = proof::sign(&tx.group, Some(parent), rank, &bytes, &by.device)?;
    let history = journal::next_history(&by.provider, &gid, parent, &proof)?;
    proof::verify_history(&gid, &history, &tx.group)?;
    let sealed = postcard::to_allocvec(&history)?;
    let encrypted_history = proof::seal(&tx.provider, &tx.group, proof::INVITATION_LABEL, &sealed)?;
    let candidate = journal::Candidate {
        rank:    proof.rank,
        message: bytes.clone(),
        change:  signed,
        proof:   Some(proof.clone()),
    };
    tx.publish(Some(candidate), &[], None, None)?;
    Ok(Commit { parent, bytes, proof, history, welcome, encrypted_history })
}

pub fn receive(by: &Party, gid: [u8; 32], commit: &Commit) -> Result<()> {
    let mut tx = journal::Transaction::open(&by.provider, gid, Some(commit.parent))?.unwrap();
    let before = MlsGroupHandle::load(&tx.provider, &gid)?.unwrap();
    let protocol = mls_message_from_bytes(&commit.bytes)?;
    let processed =
        tx.group.process_incoming(&tx.provider, protocol.try_into_protocol_message()?)?;
    let author = processed.sender;
    let staged = commit_of(processed.content);
    let CommitOutcome::Merged(changed) =
        tx.group.merge_staged_commit_if_permitted(&tx.provider, staged, author)?
    else {
        anyhow::bail!("commit refused");
    };
    proof::verify_commit(&before, &tx.group, &commit.proof, &author, &commit.bytes)?;
    let history = journal::next_history(&by.provider, &gid, commit.parent, &commit.proof)?;
    proof::verify_history(&gid, &history, &tx.group)?;
    let candidate = journal::Candidate {
        rank:    commit.proof.rank,
        message: commit.bytes.clone(),
        change:  changed.map(|c| c.signed),
        proof:   Some(commit.proof.clone()),
    };
    tx.publish(Some(candidate), &[], None, None)?;
    Ok(())
}

pub fn invitation(
    from: &Party, to: &Party, gid: [u8; 32], kp: &KeyPackage, c: &Commit,
) -> WelcomeEnvelopeP {
    from.envelope(to, gid, c.welcome.clone().unwrap(), kp)
}

/// Alice founds a signed group of three and makes Bob and Carol admins.
pub fn founded() -> ([u8; 32], Party, Party, Party) {
    let (a, b, c) = (Party::new(101), Party::new(102), Party::new(103));
    let gid = [201; 32];
    let meta = GroupMeta::founded("Group".into(), a.ipk);
    let group =
        MlsGroupHandle::create(&a.provider, &a.leaf, a.credential(), &gid, Some(&meta)).unwrap();
    journal::ensure_root(&a.provider, &group, &a.device).unwrap();
    let (kb, kc) = (b.kp(), c.kp());
    let initial = commit(&a, gid, None, vec![kb.clone(), kc.clone()]).unwrap();
    for (to, kp) in [(&b, kb), (&c, kc)] {
        let env = invitation(&a, to, gid, &kp, &initial);
        journal::accept_welcome(&to.provider, &env, &initial.encrypted_history, None, None, None)
            .unwrap();
    }
    for to in [&b, &c] {
        let role = GroupChange::Role { who: to.ipk.into(), role: policy::ROLE_ADMIN };
        let promotion = commit(&a, gid, Some(role), vec![]).unwrap();
        receive(&b, gid, &promotion).unwrap();
        receive(&c, gid, &promotion).unwrap();
    }
    (gid, a, b, c)
}
