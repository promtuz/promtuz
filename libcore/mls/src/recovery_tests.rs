//! Signed-group recovery across independent devices with genuine founder-signed histories.

use common::proto::device::DeviceEntry;
use common::proto::device::DeviceId;
use common::proto::device::DeviceKind;
use common::proto::device::DeviceList;
use common::proto::mls_wire::GroupChange;
use common::proto::mls_wire::GroupMemberAction;
use common::proto::mls_wire::GroupMemberRequest;
use common::proto::mls_wire::GroupRules;
use common::proto::mls_wire::WelcomeEnvelopeP;
use common::proto::mls_wire::group_member_request_signing_input;
use ed25519_dalek::Signer as _;

use super::GroupMeta;
use super::MlsGroupHandle;
use super::branch_proof as proof;
use super::policy;
use super::recovery as journal;
use crate::test_support::*;

fn request(who: &Party, gid: &[u8; 32], action: GroupMemberAction) -> GroupMemberRequest {
    let nonce = [who.ipk[0]; 16];
    let input = group_member_request_signing_input(gid, &who.ipk, &nonce, &action);
    GroupMemberRequest {
        who: who.ipk.into(),
        device: who.device.auth,
        nonce: nonce.into(),
        action,
        signature: who.device.sign(&input).to_bytes().into(),
    }
}

/// A joiner invited on the losing branch converges with everyone else, never holds keys from
/// before it joined, and keeps its KeyPackage through a forged or late invitation.
#[test]
fn signed_takeovers_and_losing_joiner_converge_without_exposing_prejoin_keys() {
    let (gid, a, b, c) = founded();
    let b_commit = commit(&b, gid, Some(GroupChange::Takeover), vec![]).unwrap();
    let c_commit = commit(&c, gid, Some(GroupChange::Takeover), vec![]).unwrap();
    let ((winner, winning), (loser, losing)) =
        if b_commit.proof.commit_hash.0 < c_commit.proof.commit_hash.0 {
            ((&b, &b_commit), (&c, &c_commit))
        } else {
            ((&c, &c_commit), (&b, &b_commit))
        };
    let joiner = Party::new(104);
    let old_kp = joiner.kp();
    let add_joiner = || GroupChange::Add { who: vec![joiner.ipk.into()] };
    let lost_add = commit(loser, gid, Some(add_joiner()), vec![old_kp.clone()]).unwrap();
    let old_invite = invitation(loser, &joiner, gid, &old_kp, &lost_add);
    let accept = |env: &WelcomeEnvelopeP, history: &[u8]| {
        journal::accept_welcome(&joiner.provider, env, history, None, None, None)
    };
    accept(&old_invite, &lost_add.encrypted_history).unwrap();
    receive(&a, gid, losing).unwrap();
    receive(&a, gid, &lost_add).unwrap();
    receive(&a, gid, winning).unwrap();
    receive(winner, gid, losing).unwrap();
    receive(winner, gid, &lost_add).unwrap();
    receive(loser, gid, winning).unwrap();
    for r in [&a, &b, &c] {
        assert_eq!(r.group(&gid).branch_id(), winner.group(&gid).branch_id());
    }

    // The original inviter forwards the winning committer's invitation; no inviter can forge the
    // committer's proof.
    let new_kp = joiner.kp();
    let added = commit(winner, gid, Some(add_joiner()), vec![new_kp.clone()]).unwrap();
    let replacement = invitation(loser, &joiner, gid, &new_kp, &added);
    let mut forged = added.history.clone();
    forged[1].rank = u8::MAX;
    let forged = postcard::to_allocvec(&forged).unwrap();
    let forged =
        proof::seal(&winner.provider, &winner.group(&gid), proof::INVITATION_LABEL, &forged)
            .unwrap();
    let old_branch = joiner.group(&gid).branch_id();
    assert!(accept(&replacement, &forged).is_err());
    assert_eq!(joiner.group(&gid).branch_id(), old_branch, "invalid history cannot replace keys");
    let accepted = accept(&replacement, &added.encrypted_history).unwrap();
    assert_eq!(accepted.branch_id(), winner.group(&gid).branch_id(), "the fresh KP survived");
    let prejoin = journal::Transaction::open(&joiner.provider, gid, Some(winning.parent)).unwrap();
    assert!(prejoin.is_none(), "the joiner never holds pre-join secrets");
    assert!(accept(&old_invite, &lost_add.encrypted_history).is_err(), "no rollback");
}

/// After the seven-day prune a refresh re-adds the same identity, only under the right anchor, and
/// replaying the request's nonce publishes no new epoch.
#[test]
fn refresh_after_secret_retirement_preserves_identity_and_rejects_repeated_nonce() {
    let (gid, a, b, c) = founded();
    let request = request(&c, &gid, GroupMemberAction::Refresh);
    let anchor =
        journal::history(&a.provider, &gid, a.group(&gid).branch_id()).unwrap()[0].branch.0;
    let old = c.group(&gid).branch_id();
    let quiet = GroupRules { members_send: false, ..GroupRules::default() };
    let rules = commit(&a, gid, Some(GroupChange::Rules(quiet)), vec![]).unwrap();
    receive(&b, gid, &rules).unwrap();
    let in_eight_days = common::utils::now_ms() / 1000 + 8 * 86400;
    journal::prune(&a.provider, &gid, in_eight_days).unwrap();
    assert!(journal::Transaction::open(&a.provider, gid, Some(old)).unwrap().is_none());
    let kp = c.kp();
    let refresh = GroupChange::MemberRequest(request.clone());
    let refreshed = commit(&a, gid, Some(refresh), vec![kp.clone()]).unwrap();
    let env = invitation(&a, &c, gid, &kp, &refreshed);
    let accept = |anchor| {
        journal::accept_welcome(
            &c.provider,
            &env,
            &refreshed.encrypted_history,
            Some(&request),
            anchor,
            None,
        )
    };
    assert!(accept(Some([9; 32])).is_err(), "another anchor is another group");
    let group = accept(Some(anchor)).unwrap();
    assert_eq!(group.branch_id(), a.group(&gid).branch_id());
    assert!(!group.group_meta().unwrap().effective().rules.members_send);
    let epoch = a.group(&gid).epoch();
    assert!(commit(&a, gid, Some(GroupChange::MemberRequest(request)), vec![c.kp()]).is_err());
    assert_eq!(a.group(&gid).epoch(), epoch, "a replayed nonce publishes no new epoch");
}

/// A signed leave carried after a takeover still applies, the departed member can still follow
/// the branch, an owner remains, and the request cannot be re-attributed.
#[test]
fn signed_departure_survives_epoch_changes_and_preserves_a_remaining_owner() {
    let (gid, a, b, c) = founded();
    let leave = request(&a, &gid, GroupMemberAction::Leave);
    let takeover = commit(&b, gid, Some(GroupChange::Takeover), vec![]).unwrap();
    receive(&c, gid, &takeover).unwrap();
    receive(&a, gid, &takeover).unwrap();
    let departed =
        commit(&b, gid, Some(GroupChange::MemberRequest(leave.clone())), vec![]).unwrap();
    receive(&c, gid, &departed).unwrap();
    // The branch id comes from the public tree and extensions, which reach the removed member too.
    receive(&a, gid, &departed).unwrap();
    for r in [&a, &b, &c] {
        assert_eq!(r.group(&gid).branch_id(), b.group(&gid).branch_id());
    }
    assert_eq!(b.group(&gid).group_meta().unwrap().effective().owners, vec![b.ipk]);
    assert!(!b.group(&gid).roster().contains(&a.ipk));
    let mut forged = leave;
    forged.who = c.ipk.into();
    assert!(proof::verify_member_request(&gid, &forged).is_err());
}

/// Another admin refreshes a committer that lost every key back in, ownership intact.
#[test]
fn another_admin_can_restore_the_committer_after_it_loses_all_epoch_keys() {
    let (gid, a, b, c) = founded();
    let request = request(&a, &gid, GroupMemberAction::Refresh);
    let anchor =
        journal::history(&b.provider, &gid, b.group(&gid).branch_id()).unwrap()[0].branch.0;
    let kp = a.kp();
    let refresh = GroupChange::MemberRequest(request.clone());
    let recovered = commit(&b, gid, Some(refresh), vec![kp.clone()]).unwrap();
    receive(&c, gid, &recovered).unwrap();
    a.provider.storage().forget_group(&gid).unwrap();
    let env = invitation(&b, &a, gid, &kp, &recovered);
    let group = journal::accept_welcome(
        &a.provider,
        &env,
        &recovered.encrypted_history,
        Some(&request),
        Some(anchor),
        None,
    )
    .unwrap();
    assert_eq!(group.branch_id(), b.group(&gid).branch_id());
    let state = group.group_meta().unwrap().effective();
    assert_eq!((state.owners, state.committer), (vec![a.ipk], b.ipk));
}

fn device_list(owner: &Party, version: u64, devices: &[&Party]) -> DeviceList {
    let devices: Vec<_> = devices
        .iter()
        .map(|d| DeviceEntry {
            device_id: d.device.id(),
            device_pk: d.device.auth.device_pk,
            tls_pk:    d.device.auth.tls_pk,
            kind:      DeviceKind::Phone,
            name:      String::new(),
            added_at:  0,
        })
        .collect();
    let max_id = devices.iter().map(|d| d.device_id).max().unwrap();
    let mut list = DeviceList {
        ipk: owner.ipk.into(),
        version,
        devices,
        max_id,
        issued_at: 0,
        sig: [0; 64].into(),
    };
    list.sig = owner.identity.sign(&list.signing_input()).to_bytes().into();
    list
}

fn device_key(p: &Party) -> DeviceId {
    p.device.id()
}

/// Another device of `p`'s identity.
fn sibling(p: &Party, id: DeviceId) -> Party {
    Party::device(p.identity.to_bytes()[0], id)
}

/// Alice's second device joins as a second leaf of the same identity. The roster still counts
/// her once, her second device's messages are hers, and removing her takes both leaves.
#[test]
fn a_second_device_is_another_leaf_of_the_same_person() {
    let (gid, a, b, c) = founded();
    let a2 = sibling(&a, 2);
    let kp = a2.kp();
    let linked = GroupChange::Devices {
        list:   device_list(&a, 1, &[&a, &a2]),
        add:    vec![device_key(&a2)],
        remove: vec![],
    };
    let added = commit(&a, gid, Some(linked), vec![kp.clone()]).unwrap();
    receive(&b, gid, &added).unwrap();
    receive(&c, gid, &added).unwrap();
    let env = invitation(&a, &a2, gid, &kp, &added);
    journal::accept_welcome(&a2.provider, &env, &added.encrypted_history, None, None, None).unwrap();

    let group = b.group(&gid);
    assert_eq!(group.member_count(), 4);
    assert_eq!(group.roster().len(), 3, "Alice is one person with two leaves");
    let mut sending = a2.group(&gid);
    let msg = a2.seal(&mut sending, b"from the laptop");
    let mut reading = c.group(&gid);
    let inbound = reading.process_incoming(&c.provider, wire(&msg)).unwrap();
    assert_eq!(inbound.sender, a.ipk);

    // Carol links a second device too; removing her takes both of her leaves.
    let c2 = sibling(&c, 2);
    let kp = c2.kp();
    let linked = GroupChange::Devices {
        list:   device_list(&c, 1, &[&c, &c2]),
        add:    vec![device_key(&c2)],
        remove: vec![],
    };
    let carol_linked = commit(&c, gid, Some(linked), vec![kp]).unwrap();
    receive(&a, gid, &carol_linked).unwrap();
    receive(&b, gid, &carol_linked).unwrap();
    let removed = commit(&a, gid, Some(GroupChange::Remove { who: c.ipk.into() }), vec![]).unwrap();
    receive(&b, gid, &removed).unwrap();
    let group = b.group(&gid);
    assert_eq!((group.member_count(), group.roster().len()), (3, 2));
}

/// Alice's laptop is stolen and her phone signs a list without it. Bob, an admin but not the
/// committer, evicts the laptop's leaf; the laptop, holding Alice's owner role, races him with a
/// change of its own and loses the election. An old list can't bring it back.
#[test]
fn a_newer_list_evicts_a_stolen_device_even_when_it_races_as_owner() {
    let (gid, a, b, c) = founded();
    let a2 = sibling(&a, 2);
    let kp = a2.kp();
    let linked = GroupChange::Devices {
        list:   device_list(&a, 1, &[&a, &a2]),
        add:    vec![device_key(&a2)],
        remove: vec![],
    };
    let added = commit(&a, gid, Some(linked), vec![kp.clone()]).unwrap();
    receive(&b, gid, &added).unwrap();
    receive(&c, gid, &added).unwrap();
    let env = invitation(&a, &a2, gid, &kp, &added);
    journal::accept_welcome(&a2.provider, &env, &added.encrypted_history, None, None, None).unwrap();

    let evict = GroupChange::Devices {
        list:   device_list(&a, 2, &[&a]),
        add:    vec![],
        remove: vec![device_key(&a2)],
    };
    let eviction = commit(&b, gid, Some(evict), vec![]).unwrap();
    assert_eq!(eviction.proof.rank, policy::RANK_EVICTION);
    let raced = commit(&a2, gid, Some(GroupChange::Remove { who: c.ipk.into() }), vec![]).unwrap();
    assert_eq!(raced.proof.rank, policy::ROLE_OWNER);

    receive(&c, gid, &raced).unwrap();
    receive(&c, gid, &eviction).unwrap();
    receive(&a, gid, &raced).unwrap();
    receive(&a, gid, &eviction).unwrap();
    for r in [&a, &c] {
        let group = r.group(&gid);
        assert_eq!(group.branch_id(), b.group(&gid).branch_id(), "the eviction wins");
        assert_eq!((group.member_count(), group.roster().len()), (3, 3));
    }

    // The old list from before the theft can't re-add the laptop.
    let a3 = sibling(&a, 2);
    let replay = GroupChange::Devices {
        list:   device_list(&a, 1, &[&a, &a2]),
        add:    vec![device_key(&a2)],
        remove: vec![],
    };
    let mut tx = journal::Transaction::open(&a.provider, gid, None).unwrap().unwrap();
    let signed = a3.sign(&tx.group, replay);
    assert_eq!(tx.group.state_after_change(&a.ipk, &signed), Err("an older device list"));
    tx.group.clear_pending_commit(&a.provider);

    // Nor can anyone else remove a device the newest list still names.
    let forged = GroupChange::Devices {
        list:   device_list(&a, 3, &[&a]),
        add:    vec![],
        remove: vec![device_key(&a)],
    };
    let signed = b.sign(&b.group(&gid), forged);
    assert_eq!(
        b.group(&gid).state_after_change(&b.ipk, &signed),
        Err("removes a device its list still names")
    );
}

/// A pair on group machinery: Alice founds it and commits, Bob is an admin. Both link a device at
/// the same moment; Alice's commit outranks Bob's, and Bob redoes his on the winning head.
#[test]
fn a_pair_on_group_machinery_settles_two_people_linking_at_once() {
    let (a, b) = (Party::new(111), Party::new(112));
    let gid = [211; 32];
    let meta = GroupMeta::founded(String::new(), a.ipk);
    let group =
        MlsGroupHandle::create(&a.provider, &a.leaf, a.credential(), &gid, Some(&meta)).unwrap();
    journal::ensure_root(&a.provider, &group, &a.device).unwrap();
    let kb = b.kp();
    let initial = commit(&a, gid, None, vec![kb.clone()]).unwrap();
    let env = invitation(&a, &b, gid, &kb, &initial);
    journal::accept_welcome(&b.provider, &env, &initial.encrypted_history, None, None, None).unwrap();
    let admin = commit(&a, gid, Some(GroupChange::Role { who: b.ipk.into(), role: policy::ROLE_ADMIN }), vec![]).unwrap();
    receive(&b, gid, &admin).unwrap();

    let (a2, b2) = (sibling(&a, 2), sibling(&b, 2));
    let link = |owner: &Party, device: &Party| GroupChange::Devices {
        list:   device_list(owner, 1, &[owner, device]),
        add:    vec![device_key(device)],
        remove: vec![],
    };
    let (ka2, kb2) = (a2.kp(), b2.kp());
    let alices = commit(&a, gid, Some(link(&a, &a2)), vec![ka2]).unwrap();
    let bobs = commit(&b, gid, Some(link(&b, &b2)), vec![kb2.clone()]).unwrap();
    assert!(alices.proof.rank > bobs.proof.rank);
    receive(&a, gid, &bobs).unwrap();
    receive(&b, gid, &alices).unwrap();
    assert_eq!(a.group(&gid).branch_id(), b.group(&gid).branch_id(), "Alice's link wins");
    assert_eq!(b.group(&gid).member_count(), 3, "Bob's laptop isn't in yet");

    // Bob's reconcile sees his laptop missing on the winning head and adds it again.
    let kb2 = b2.kp();
    let redo = commit(&b, gid, Some(link(&b, &b2)), vec![kb2]).unwrap();
    receive(&a, gid, &redo).unwrap();
    let group = a.group(&gid);
    assert_eq!((group.member_count(), group.roster().len()), (4, 2));
}

/// Two of Alice's devices both seat Bob's new laptop in their pair at the same moment. Everyone
/// elects the same branch, and the losing device's message from its own branch is due a replay.
#[test]
fn two_devices_of_one_person_committing_in_a_pair_converge() {
    let (a, b) = (Party::new(121), Party::new(122));
    let gid = [221; 32];
    let meta = GroupMeta::pair(a.ipk, b.ipk);
    let group =
        MlsGroupHandle::create(&a.provider, &a.leaf, a.credential(), &gid, Some(&meta)).unwrap();
    journal::ensure_root(&a.provider, &group, &a.device).unwrap();
    let kb = b.kp();
    let initial = commit(&a, gid, None, vec![kb.clone()]).unwrap();
    let env = invitation(&a, &b, gid, &kb, &initial);
    journal::accept_welcome(&b.provider, &env, &initial.encrypted_history, None, None, None).unwrap();
    assert!(b.group(&gid).group_meta().is_none(), "still a pair");

    let a2 = sibling(&a, 2);
    let kp = a2.kp();
    let linked = GroupChange::Devices {
        list:   device_list(&a, 1, &[&a, &a2]),
        add:    vec![device_key(&a2)],
        remove: vec![],
    };
    let added = commit(&a, gid, Some(linked), vec![kp.clone()]).unwrap();
    receive(&b, gid, &added).unwrap();
    let env = invitation(&a, &a2, gid, &kp, &added);
    journal::accept_welcome(&a2.provider, &env, &added.encrypted_history, None, None, None).unwrap();

    let b2 = sibling(&b, 2);
    let seat = || GroupChange::Devices {
        list:   device_list(&b, 1, &[&b, &b2]),
        add:    vec![device_key(&b2)],
        remove: vec![],
    };
    let (k1, k2) = (b2.kp(), b2.kp());
    // Bob asks; whichever of Alice's devices hears it commits it.
    let asked = b.sign(&b.group(&gid), seat());
    let by_phone = commit_signed(&a, gid, Some(asked.clone()), vec![k1.clone()]).unwrap();
    let by_laptop = commit_signed(&a2, gid, Some(asked), vec![k2.clone()]).unwrap();
    assert_eq!(by_phone.proof.rank, by_laptop.proof.rank, "one person, one rank");

    // Each device writes on its own head before it hears of the other's change.
    let say = |by: &Party, id: u8| {
        let mut tx = journal::Transaction::open(&by.provider, gid, None).unwrap().unwrap();
        tx.group.create_application_message(&tx.provider, &by.leaf, &[id]).unwrap();
        let replay = journal::Replay {
            id:         [id; 16],
            payload:    vec![id],
            recipients: vec![b.ipk],
            wake:       0,
            kind:       0,
        };
        tx.publish(None, &[], Some(&replay), None).unwrap();
    };
    say(&a, 1);
    say(&a2, 2);

    receive(&a, gid, &by_laptop).unwrap();
    receive(&a2, gid, &by_phone).unwrap();
    receive(&b, gid, &by_phone).unwrap();
    receive(&b, gid, &by_laptop).unwrap();
    let head = b.group(&gid).branch_id();
    for r in [&a, &a2] {
        assert_eq!(r.group(&gid).branch_id(), head);
    }
    let phone_won = by_phone.proof.commit_hash.0 < by_laptop.proof.commit_hash.0;
    let (winner, loser, kp, won, lost_id) = if phone_won {
        (&a, &a2, k1, &by_phone, 2)
    } else {
        (&a2, &a, k2, &by_laptop, 1)
    };
    let pending = |p: &Party| journal::replay_needed(&p.provider, &gid).unwrap();
    assert!(pending(winner).is_empty());
    assert_eq!(pending(loser).iter().map(|r| r.id).collect::<Vec<_>>(), [[lost_id; 16]]);

    // Bob's laptop joins from the winning Welcome.
    let env = invitation(winner, &b2, gid, &kp, won);
    let joined = journal::accept_welcome(&b2.provider, &env, &won.encrypted_history, None, None, None).unwrap();
    assert_eq!(joined.branch_id(), head);
    assert_eq!((joined.member_count(), joined.roster().len()), (4, 2));
}

/// Only an invitation that follows our way out brings us back, whoever commits it.
#[test]
fn an_invitation_back_follows_the_way_out() {
    let (gid, a, b, c) = founded();
    let add = |by: &Party| {
        let kp = b.kp();
        let added = commit(by, gid, Some(GroupChange::Add { who: vec![b.ipk.into()] }), vec![kp.clone()]).unwrap();
        (invitation(by, &b, gid, &kp, &added), added)
    };
    let accept = |(env, added): &(WelcomeEnvelopeP, Commit), left: Option<&[u8]>| {
        journal::accept_welcome(&b.provider, env, &added.encrypted_history, None, None, left)
    };
    let remove = || Some(GroupChange::Remove { who: b.ipk.into() });

    commit(&c, gid, Some(GroupChange::Takeover), vec![]).unwrap();
    commit(&c, gid, remove(), vec![]).unwrap();
    let forked = add(&c);
    assert!(accept(&forked, None).is_err(), "a member doesn't move onto a fork");

    // Removed while our own leave still waits.
    let leave = request(&b, &gid, GroupMemberAction::Leave);
    let way_out = leave.nonce.0;
    let removed = commit(&a, gid, remove(), vec![]).unwrap();
    receive(&b, gid, &removed).unwrap();
    accept(&add(&a), Some(&way_out)).unwrap();
    assert_eq!(b.group(&gid).branch_id(), a.group(&gid).branch_id());

    commit(&a, gid, Some(GroupChange::MemberRequest(leave)), vec![]).unwrap();
    let wanted = add(&a);
    b.provider.storage().forget_group(&gid).unwrap();
    assert!(accept(&forked, Some(&way_out)).is_err(), "a fork from before the leave");
    assert!(accept(&wanted, Some(&[])).is_err(), "nothing brings back who was alone");
    accept(&wanted, Some(&way_out)).unwrap();
    assert_eq!(b.group(&gid).branch_id(), a.group(&gid).branch_id());
}
