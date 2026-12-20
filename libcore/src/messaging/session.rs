//! MLS sessions: creating, finding and repairing the group a chat sends through.

use std::sync::Arc;

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::mls_wire::MAX_WELCOME_BYTES;
use common::proto::mls_wire::MlsEnvelopeP;
use common::proto::mls_wire::PairingP;
use common::utils::now_ms;
use log::debug;
use log::info;
use log::warn;
use openmls::prelude::CredentialWithKey;
use openmls::prelude::KeyPackage;
use openmls::prelude::tls_codec::Deserialize as _;
use openmls_traits::OpenMlsProvider;
use openmls_traits::types::SignatureScheme;
use tokio::sync::Mutex as TokMutex;

use super::welcome::valid_initial_pair;
use crate::data::contact::Contact;
use crate::data::conversation::Conversation;
use crate::data::identity::Identity;
use crate::mls::EpochCatchupBuffer;
use crate::mls::KeyPackageStash;
use crate::mls::MlsGroupHandle;
use crate::mls::PROMTUZ_CIPHERSUITE;
use crate::mls::PromtuzMlsProvider;
use crate::mls::make_welcome_envelope;
use crate::messaging::send::SealedMessage;
use crate::mls::types::MlsGroupError;
use crate::quic::dht_client::DhtClient;
use crate::state::core;

/// `scope` is a conversation id on the send path and a peer IPK on the inbound heal path.
/// Taken by a pairing before it leaves the caller, so a first send right after waits for it.
pub(crate) fn pairing_guard(peer: &[u8; 32]) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    group_create_lock(peer).try_lock_owned().ok()
}

pub(super) fn group_create_lock(scope: &[u8]) -> Arc<TokMutex<()>> {
    let mut map = core().messaging.group_create.lock();
    map.entry(scope.to_vec()).or_insert_with(|| Arc::new(TokMutex::new(()))).clone()
}

/// Unique by construction: the random suffix is private to the creator.
pub(crate) fn mint_group_id(creator_ipk: &[u8; 32]) -> [u8; 32] {
    let nonce: [u8; 32] = rand::random();
    let now_ms = now_ms();

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"promtuz-mls-v1 group-id");
    hasher.update(creator_ipk);
    hasher.update(&now_ms.to_be_bytes());
    hasher.update(&nonce);
    *hasher.finalize().as_bytes()
}

/// Rejects any cipher suite other than [`PROMTUZ_CIPHERSUITE`].
fn decode_keypackage_bytes(kp_bytes: &[u8]) -> Result<KeyPackage, MlsGroupError> {
    use openmls::prelude::KeyPackageIn;
    use openmls::prelude::ProtocolVersion;
    let kp_in = KeyPackageIn::tls_deserialize_exact(kp_bytes).map_err(MlsGroupError::from_codec)?;
    let kp = kp_in
        .validate(
            &crate::mls::provider::crypto(),
            ProtocolVersion::Mls10,
        )
        .map_err(|e| MlsGroupError::Internal(format!("KeyPackageIn::validate: {e:?}")))?;
    if kp.ciphersuite() != PROMTUZ_CIPHERSUITE {
        return Err(MlsGroupError::BadCipherSuite);
    }
    Ok(kp)
}

/// A fresh leaf signing key, distinct from the IPK so a leaf compromise cannot recover it, bound
/// to the identity by the IPK's signature. The caller stores the key pair before creating a group.
pub(crate) fn build_self_credential(
    ipk_signer: &crate::data::device::ThisDevice,
) -> Result<(openmls_basic_credential::SignatureKeyPair, CredentialWithKey), MlsGroupError> {
    let leaf_kp = openmls_basic_credential::SignatureKeyPair::new(SignatureScheme::ED25519)
        .map_err(|e| MlsGroupError::Internal(format!("leaf signature key: {e:?}")))?;
    let credential = crate::mls::credential::bound_credential(&ipk_signer.auth, ipk_signer.key(), leaf_kp.public());
    let cwk = CredentialWithKey {
        credential:    credential.into(),
        signature_key: leaf_kp.public().into(),
    };
    Ok((leaf_kp, cwk))
}

pub struct MlsContext<'a, C: DhtClient> {
    pub provider: &'a PromtuzMlsProvider,
    pub stash:    &'a KeyPackageStash,
    pub buffer:   &'a EpochCatchupBuffer,
    pub dht:      &'a C,
}

pub async fn lazy_create_group<C: DhtClient>(
    ctx: &MlsContext<'_, C>, our_ipk: &[u8; 32], ipk_signer: &crate::data::device::ThisDevice, to: &[u8; 32],
) -> Result<MlsGroupHandle> {
    lazy_create_group_paired(ctx, our_ipk, ipk_signer, to, None).await
}

/// One KeyPackage per device of `who`, each with the `kp_ref` naming its consumed record. Devices
/// the newest list we hold leaves out are skipped. The `owner_sig` re-check is defence in depth
/// against a replica forwarding a tampered record.
pub(crate) async fn fetch_verified_keypackages<C: DhtClient>(
    ctx: &MlsContext<'_, C>, who: &[u8; 32],
) -> Result<Vec<(KeyPackage, [u8; 32])>> {
    // Keep `DhtClientError` downcastable, never stringified: callers detect a `NoStash` miss to
    // defer the send.
    let records = ctx
        .dht
        .fetch_keypackage_for(who)
        .await
        .map_err(|e| anyhow::Error::new(e).context("fetch_keypackage_for"))?;
    // Without their list a removed device would be seated, so fetch it first.
    let has_core = crate::state::has_core();
    if has_core
        && crate::data::device::peer_list(who).is_none()
        && let Err(e) = crate::data::device::refresh_peer_list(*who).await
    {
        debug!("DEVICES: no list for {} before seating: {e}", hex::encode(&who[..4]));
    }
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        if has_core && crate::data::device::listed(&record.device) == Some(false) {
            continue;
        }
        match verify_record(ctx, who, record) {
            Ok(kp) => out.push(kp),
            Err(e) => warn!("MLS: skipped a KeyPackage of {}: {e}", hex::encode(&who[..4])),
        }
    }
    ensure!(!out.is_empty(), "no usable KeyPackage for {}", hex::encode(&who[..4]));
    Ok(out)
}

fn verify_record<C: DhtClient>(
    ctx: &MlsContext<'_, C>, who: &[u8; 32], record: common::proto::mls_wire::KeyPackageRecord,
) -> Result<(KeyPackage, [u8; 32])> {
    {
        use common::proto::mls_wire::MLS_WIRE_VERSION;
        use common::proto::mls_wire::kp_record_signing_input;
        if &record.ipk.0 != who {
            bail!("fetched KP's owner ipk does not match the member requested");
        }
        let msg = kp_record_signing_input(
            MLS_WIRE_VERSION,
            &record.ipk.0,
            &record.kp_ref.0,
            &record.kp_bytes.0,
            record.expires_at_ms,
            record.last_resort,
        );
        (record.device)
            .verify_for(who, &msg, &record.owner_sig.0)
            .map_err(|e| anyhow!("owner_sig invalid: {e}"))?;
    }
    let kp = decode_keypackage_bytes(&record.kp_bytes.0)
        .map_err(|e| anyhow!("decode KP: {e}"))?;
    // The leaf must be the publishing device's, so one device cannot hand out another's KP.
    if crate::mls::credential::leaf_node_device(kp.leaf_node()) != Some(record.device) {
        bail!("fetched KP's leaf is not the device that published it");
    }
    let kp_ref: [u8; 32] = {
        let r = kp.hash_ref(ctx.provider.crypto()).map_err(|e| anyhow!("kp hash_ref: {e:?}"))?;
        let mut out = [0u8; 32];
        let s = r.as_slice();
        let copy = s.len().min(32);
        out[..copy].copy_from_slice(&s[..copy]);
        out
    };
    Ok((kp, kp_ref))
}

/// Attaches `pairing` to the Welcome so a recipient who is not yet a contact can accept it.
pub async fn lazy_create_group_paired<C: DhtClient>(
    ctx: &MlsContext<'_, C>, our_ipk: &[u8; 32], ipk_signer: &crate::data::device::ThisDevice, to: &[u8; 32],
    pairing: Option<PairingP>,
) -> Result<MlsGroupHandle> {
    let kps = fetch_verified_keypackages(ctx, to).await?;

    let group_id = mint_group_id(our_ipk);
    let built = {
        let _access = access_for_peer(ctx.provider, to)?;
        crate::mls::privacy::prepare_outgoing_direct(ctx.provider, to, &group_id)?;

        let (leaf_kp, cwk) =
            build_self_credential(ipk_signer).map_err(|e| anyhow!("build credential: {e}"))?;
        leaf_kp.store(ctx.provider.storage()).map_err(|e| anyhow!("store leaf kp: {e:?}"))?;

        // A pair meta: rules for device changes, while the far side still opens a direct chat.
        let meta = crate::mls::GroupMeta::pair(*our_ipk, *to);
        (|| -> Result<Vec<MlsEnvelopeP>> {
            let _operation = crate::mls::recovery::operation_lock(&group_id).lock();
            MlsGroupHandle::create(ctx.provider, &leaf_kp, cwk, &group_id, Some(&meta))
                .map_err(|e| anyhow!("create group: {e}"))?;
            let root = MlsGroupHandle::load(ctx.provider, &group_id)?
                .ok_or_else(|| anyhow!("new pair missing"))?;
            // Rooted like a group chat, so two of one account's devices committing at once settle
            // on one branch.
            crate::mls::recovery::ensure_root(ctx.provider, &root, ipk_signer)?;
            let mut operation = crate::mls::recovery::Transaction::open(ctx.provider, group_id, None)?
                .ok_or_else(|| anyhow!("new pair missing"))?;
            let (commit, welcome) = operation.group.add_members(
                &operation.provider,
                &leaf_kp,
                &kps.iter().map(|(kp, _)| kp.clone()).collect::<Vec<_>>(),
            )?;
            let message = SealedMessage::from_mls_out(&commit, group_id, operation.group.epoch())?.mls_bytes;
            operation.group.merge_pending_commit(&operation.provider)?;
            let rank = crate::mls::policy::ROLE_OWNER;
            let proof = crate::mls::branch_proof::sign(&operation.group, Some(operation.parent), rank, &message, ipk_signer)?;
            let history = crate::mls::recovery::next_history(ctx.provider, &group_id, operation.parent, &proof)?;
            let history = crate::mls::branch_proof::seal(
                &operation.provider,
                &operation.group,
                crate::mls::branch_proof::INVITATION_LABEL,
                &postcard::to_allocvec(&history)?,
            )?;
            // One envelope per device: each joins with its own KeyPackage.
            let mut envs = Vec::with_capacity(kps.len());
            for (_, kp_ref) in &kps {
                let mut env = make_welcome_envelope(welcome.clone(), group_id, *our_ipk, *to, *kp_ref, ipk_signer)?;
                ensure!(
                    env.welcome_blob.0.len() <= MAX_WELCOME_BYTES,
                    "welcome blob {} exceeds MAX_WELCOME_BYTES = {MAX_WELCOME_BYTES}",
                    env.welcome_blob.0.len(),
                );
                env.pairing = pairing.clone();
                envs.push(crate::groups::recovery::welcome_envelope(env, &history, ipk_signer)?);
            }
            let candidate = crate::mls::recovery::Candidate { rank, message, change: None, proof: Some(proof) };
            operation.publish(Some(candidate), &[], None, None)?;
            Ok(envs)
        })()
    };

    // On failure drop the pair, or we would keep a group the peer never got a Welcome for and
    // every later send would encrypt to a group of one. Only persisted state crosses the await.
    // ponytail: any failed delivery rolls back the pair; deliver per device if partial pairs matter.
    let delivered = match built {
        Ok(envs) => {
            let mut delivered = Ok(());
            for env in &envs {
                if let Err(e) = ctx.dht.deliver_welcome(env).await {
                    delivered = Err(anyhow!("deliver_welcome: {e}"));
                    break;
                }
            }
            delivered
        },
        Err(e) => Err(e),
    };
    if let Err(e) = delivered {
        rollback_pair(ctx.provider, &group_id);
        return Err(e);
    }
    let _access = match access_for_peer(ctx.provider, to) {
        Ok(access) => access,
        Err(e) => {
            rollback_pair(ctx.provider, &group_id);
            return Err(e);
        },
    };
    MlsGroupHandle::load(ctx.provider, &group_id)?
        .ok_or_else(|| anyhow!("group disappeared during Welcome delivery"))
}

fn rollback_pair(provider: &PromtuzMlsProvider, gid: &[u8; 32]) {
    let _gate = crate::sync::private_chat::gate_read();
    let _configuration = core().private_configuration.lock();
    let _operation = crate::mls::recovery::operation_lock(gid).lock();
    if let Err(de) = provider.storage().forget_group(gid) {
        warn!("MLS: rollback of an undelivered pair failed: {de}");
    }
}

fn access_for_peer(
    provider: &PromtuzMlsProvider, peer: &[u8; 32],
) -> Result<Option<crate::sync::private_chat::GateRead>> {
    if !core().db.owns_mls_connection(&provider.storage().connection()) {
        return Ok(None);
    }
    let found = {
        let conn = core().db.messages().lock();
        Conversation::find_direct(&conn, peer).ok().flatten()
    };
    let conv = found.or_else(|| crate::hidden::chat_with(peer));
    let Some(conv) = conv.filter(|conv| crate::privacy::is_private(conv)) else { return Ok(None) };
    Ok(Some(crate::privacy::require_access(&conv)?))
}

/// Lazy-creates the group on a direct chat's first send, under a per-conversation lock so two
/// concurrent first sends cannot both create one. Group chats are never lazy-created.
pub(crate) async fn group_for_conversation<C: DhtClient>(
    ctx: &MlsContext<'_, C>, conversation: &[u8; 16], our_ipk: &[u8; 32], ipk_signer: &crate::data::device::ThisDevice,
) -> Result<MlsGroupHandle> {
    {
        let _access = crate::privacy::require_access(conversation)?;
        ensure!(!crate::requests::is_request_chat(conversation), "Accept the request first");
        ensure!(
            !Conversation::peer_of(conversation).is_some_and(|p| crate::requests::declined_us(&p)),
            "They declined your message request"
        );
    }
    let lock = group_create_lock(conversation);
    let _guard = lock.lock().await;

    // Re-read under the lock: a racing send may have just bound a group.
    let (bound, peer) = {
        let _access = crate::privacy::require_access(conversation)?;
        let row = Conversation::get(conversation)
            .ok_or_else(|| anyhow!("no such conversation {}", hex::encode(&conversation[..4])))?;
        let bound: Option<[u8; 32]> =
            row.mls_group_id.as_ref().and_then(|g| g.as_slice().try_into().ok());

        if let Some(gid) = bound {
            match MlsGroupHandle::load(ctx.provider, &gid) {
                // A classical group chat is being re-founded; its messages wait for the move.
                Ok(Some(g)) if row.kind == crate::data::conversation::KIND_GROUP && !g.is_current() => {
                    bail!(super::send::AwaitsSeat)
                },
                Ok(Some(g)) => {
                    // A damaged pair session is replaceable without removing its
                    // conversation. A real group must use its authenticated recovery.
                    if row.kind != crate::data::conversation::KIND_DIRECT
                        || (Conversation::peer_of(conversation).is_some_and(|peer|
                            valid_initial_pair(&g.roster(), g.is_group_chat(), our_ipk, &peer))
                            && g.is_current()
                            && crate::mls::recovery::registered(ctx.provider, &gid)?
                            && leaf_signer_for_group(ctx.provider, &g, our_ipk).is_ok()) {
                        return Ok(g);
                    }
                    if !crate::data::device::is_main() { bail!(super::send::AwaitsSeat); }
                    warn!("MESSAGE: repairing unusable direct-chat encryption");
                },
                // The conversation points at a group with no local state. Recreate and repoint it;
                // history is keyed on the conversation, so it stays.
                // On a linked device it's the account's pair, and our seat in it is on the way.
                Ok(None) if !crate::data::device::is_main() => bail!(super::send::AwaitsSeat),
                Ok(None) => warn!("MESSAGE: conversation's group has no local state; recreating"),
                Err(e) => bail!("load group: {e}"),
            }
        }

        if row.kind == crate::data::conversation::KIND_GROUP {
            bail!("group conversation has no MLS group; it must be created explicitly");
        }
        let peer = Conversation::peer_of(conversation)
            .ok_or_else(|| anyhow!("direct conversation has no peer to pair with"))?;
        (bound, peer)
    };

    // Pairing makes the pair group before any chat row is bound to it; the first send adopts it
    // instead of welcoming the peer into a second one. A pairing still running holds this lock.
    let pair_lock = group_create_lock(&peer);
    let _pairing = pair_lock.lock().await;
    let existing = {
        let _access = crate::privacy::require_access(conversation)?;
        if bound.is_none()
            && let Some(gid) = Contact::get(&peer).and_then(|c| c.inner.mls_group_id)
            && let Ok(Some(g)) = MlsGroupHandle::load(ctx.provider, &gid)
            && valid_initial_pair(&g.roster(), g.is_group_chat(), our_ipk, &peer)
            && g.is_current()
            && crate::mls::recovery::registered(ctx.provider, &gid)?
            && leaf_signer_for_group(ctx.provider, &g, our_ipk).is_ok()
        {
            Conversation::bind_group(conversation, &gid)?;
            crate::state::core().spawn(crate::groups::devices::seat_siblings(gid));
            Some(g)
        } else {
            None
        }
    };
    if let Some(g) = existing {
        return Ok(g);
    }
    {
        let _access = crate::privacy::require_access(conversation)?;
        if !crate::data::device::is_main() && Contact::get(&peer).is_some_and(|c| c.inner.mls_group_id.is_some()) {
            bail!(super::send::AwaitsSeat);
        }
    }

    let group = lazy_create_group(ctx, our_ipk, ipk_signer, &peer).await?;
    let _access = match crate::privacy::require_access(conversation) {
        Ok(access) => access,
        Err(e) => {
            let gid = group.group_id();
            rollback_pair(ctx.provider, &gid);
            return Err(e);
        },
    };
    Conversation::bind_group(conversation, &group.group_id())?;
    crate::state::core().spawn(crate::groups::devices::seat_siblings(group.group_id()));
    let status = Contact::status(&peer);
    if status.is_some_and(|s| s != crate::data::contact::PAIR_STATUS_PENDING) {
        // Keep the address book's shortcut in step so pairing-era lookups agree.
        if let Err(e) = Contact::set_mls_group_id(&peer, &group.group_id()) {
            warn!("MESSAGE: persist mls_group_id failed: {e}");
        }
        return Ok(group);
    }
    // Our first message to someone who never added us, or who deleted our pair since, lands as a
    // request. Profile access follows acceptance, independently of this MLS group.
    if status.is_none() {
        Contact::save_pending(peer, String::new())?;
    }
    Contact::set_mls_group_id(&peer, &group.group_id())?;
    Ok(group)
}

pub fn leaf_signer_for_group(
    provider: &PromtuzMlsProvider, group: &MlsGroupHandle, our_ipk: &[u8; 32],
) -> Result<openmls_basic_credential::SignatureKeyPair> {
    ensure!(
        !group.is_group_chat() || group.group_meta().is_some(),
        "this group's rules are not supported by this app version"
    );
    // This device's own leaf: a sibling device's leaf is ours too but its key isn't here.
    let leaf_idx = group.own_index();
    ensure!(
        group.member_ipk_at(leaf_idx) == Some(*our_ipk),
        "our IPK is not a member of group"
    );
    let pub_key: Vec<u8> = group
        .members()
        .find(|m| m.index == leaf_idx)
        .map(|m| m.signature_key)
        .ok_or_else(|| anyhow!("could not enumerate our member"))?;
    openmls_basic_credential::SignatureKeyPair::read(
        provider.storage(),
        &pub_key,
        SignatureScheme::ED25519,
    )
    .ok_or_else(|| anyhow!("leaf signing key not in storage"))
}

/// A known contact wrote into a pair group we hold no state for: mint a fresh one so the next
/// messages flow. The lost ciphertext stays lost.
pub(super) async fn heal_dead_group<C: DhtClient>(
    ctx: &MlsContext<'_, C>, sender_ipk: [u8; 32], dead_gid: &[u8; 32],
) {
    if !Contact::exists(&sender_ipk) {
        return;
    }
    let Some(our_ipk) = Identity::local_ipk() else { return };
    let Ok(ipk_signer) = crate::data::device::ThisDevice::for_ipk(&our_ipk) else { return };

    let Some(conversation) = Conversation::for_group(dead_gid) else { return };
    if Conversation::peer_of(&conversation) != Some(sender_ipk) { return; }
    let lock = group_create_lock(&conversation);
    let _guard = lock.lock().await;

    // Heal only while the dead id is still the pair group on the contact row; the first heal of a
    // backlog repoints it. A row with no pair group is ambiguous, so our own first send heals it.
    let current = Contact::get(&sender_ipk).and_then(|c| c.inner.mls_group_id);
    if current != Some(*dead_gid) || Conversation::group_of(&conversation) != Some(*dead_gid) {
        return;
    }
    // Its Welcome landed while this message was in flight: the pair is alive.
    if MlsGroupHandle::load(ctx.provider, dead_gid).ok().flatten().is_some() {
        return;
    }
    match lazy_create_group(ctx, &our_ipk, &ipk_signer, &sender_ipk).await {
        Ok(g) => {
            if let Err(e) = Conversation::bind_group(&conversation, &g.group_id()) {
                warn!("MLS: could not bind repaired direct chat: {e}");
                return;
            }
            let _ = Contact::set_mls_group_id(&sender_ipk, &g.group_id());
            crate::state::core().spawn(crate::groups::devices::seat_siblings(g.group_id()));
            info!(
                "MLS: re-established group with {} after dead-group inbound",
                hex::encode(&sender_ipk[..4])
            );
        },
        Err(e) => {
            warn!("MLS: dead-group re-establish with {} failed: {e}", hex::encode(&sender_ipk[..4]))
        },
    }
}

#[cfg(test)]
mod tests {
    use openmls::prelude::MlsMessageIn;

    use super::*;
    use crate::data::message::Message;
    use crate::messaging::send::seal_application_message;
    use crate::mls::process_welcome;
    use crate::test_support::ScopedCore;
    use crate::test_support::data::identity;
    use crate::test_support::net::Device;
    use crate::test_support::net::FakeDhtClient;

    /// Partial key loss and two racing repairs converge on one new session that keeps the chat,
    /// its history and the contact binding, and the repaired pair decrypts.
    #[tokio::test]
    async fn damaged_direct_session_repairs_once_without_replacing_the_chat() {
        let scope = ScopedCore::new();
        let (alice, bob, dht) = (Device::new(81), Device::new(82), FakeDhtClient::default());
        identity(&scope.core.db.identity().lock(), 81);
        Contact::save(bob.ipk, "Bob".into()).unwrap();
        let conversation = Conversation::for_peer(&bob.ipk).unwrap();
        bob.publish_keypackage(&dht).await;
        bob.publish_keypackage(&dht).await;
        let ctx = alice.ctx(&dht);
        let repair = || group_for_conversation(&ctx, &conversation, &alice.ipk, &alice.device);
        let original = repair().await.unwrap();
        let history = Message::save_outgoing(conversation, "Retain this history", None).unwrap();
        // The tree survives; its signing key does not.
        let lost = "DELETE FROM mls_storage WHERE group_id = X'' AND key_tag = ?1";
        let tag = crate::mls::storage::tags::SIGNATURE_KEY_PAIR;
        alice.db.mls().lock().execute(lost, [tag]).unwrap();
        assert!(leaf_signer_for_group(&alice.provider, &original, &alice.ipk).is_err());

        let (first, second) = tokio::join!(repair(), repair());
        let mut fresh = first.unwrap();
        let gid = fresh.group_id();
        assert_ne!(gid, original.group_id());
        assert_eq!(second.unwrap().group_id(), gid, "racing repairs share one session");
        assert_eq!(Conversation::for_peer(&bob.ipk).unwrap(), conversation);
        assert_eq!(Conversation::group_of(&conversation), Some(gid));
        assert_eq!(Contact::get(&bob.ipk).unwrap().inner.mls_group_id, Some(gid));
        let did = history.inner.dispatch_id.try_into().unwrap();
        let kept = Message::get_by_dispatch(&conversation, &did).unwrap();
        assert_eq!(kept.inner.content, "Retain this history");

        let welcomes = dht.welcomes_pending.lock().clone();
        let welcome = welcomes.iter().find(|w| w.envelope.group_id.0 == gid).unwrap();
        let mut joined = process_welcome(&bob.provider, &welcome.envelope).unwrap();
        let leaf = leaf_signer_for_group(&alice.provider, &fresh, &alice.ipk).unwrap();
        let sealed = seal_application_message(&alice.provider, &mut fresh, &leaf, b"hi").unwrap();
        let message = MlsMessageIn::tls_deserialize_exact(&sealed.mls_bytes)
            .unwrap()
            .try_into_protocol_message()
            .unwrap();
        assert_eq!(joined.process_incoming(&bob.provider, message).unwrap().sender, alice.ipk);
    }
}
