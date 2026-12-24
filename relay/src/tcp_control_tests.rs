//! Production relays over loopback, with phones on the TLS carrier.

use std::time::Duration;

use common::contracts::Support;
use common::proto::client_rel::CRelayPacket;
use common::proto::client_rel::DeliverP;
use common::proto::client_rel::DispatchAckP;
use common::proto::client_rel::DispatchP;
use common::proto::client_rel::QueryP;
use common::proto::client_rel::SRelayPacket;
use common::proto::client_rel::Wake;
use common::proto::dht_p2p::DhtRequest;
use common::proto::dht_p2p::queue_fetch_signing_input;
use common::proto::pack::Packer;
use common::proto::pack::Unpacker;
use common::utils::now_ms;
use ed25519_dalek::Signer;
use ed25519_dalek::SigningKey;

use crate::dht::rpc::rpc;
use crate::quic::handler::client::events::forward::dispatch_to_deliver;
use crate::test_support::Client;
use crate::test_support::Node;
use crate::test_support::dispatch;
use crate::test_support::key;
use crate::test_support::queued;

async fn eventually(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("condition never held");
}

/// Also leaves the identity's one-device list on the relay, so live delivery can complete.
async fn authenticated(node: &Node, identity: &SigningKey) -> Client {
    let client = Client::connect(node).await;
    assert!(client.authenticate(identity, identity, &client.connection).await);
    node.relay.store.put_device_list(&crate::test_support::device_list(identity)).unwrap();
    client
}

/// Reads only the ack: the stream ends once routing does, after the recipient's own ack.
async fn send(client: &Client, sent: DispatchP) -> DispatchAckP {
    let (mut send, mut receive) = client.connection.open_bi().await.unwrap();
    send.write_all(&CRelayPacket::Dispatch(sent).pack().unwrap()).await.unwrap();
    send.finish().unwrap();
    match SRelayPacket::unpack(&mut receive).await.unwrap() {
        SRelayPacket::DispatchAck(ack) => ack,
        other => panic!("expected a DispatchAck, got {other:?}"),
    }
}

async fn drain(client: &Client, first: Vec<CRelayPacket>) -> Vec<DeliverP> {
    let mut packets = first;
    packets.push(CRelayPacket::DrainQueue);
    client
        .request(packets)
        .await
        .into_iter()
        .map(|reply| match reply {
            SRelayPacket::Deliver(delivery) => delivery,
            other => panic!("expected only deliveries, got {other:?}"),
        })
        .collect()
}

/// Also a barrier: the relay answers the query only after the packets before it.
async fn ask_address(client: &Client, first: Vec<CRelayPacket>) {
    let mut packets = first;
    packets.push(CRelayPacket::Query(QueryP::PubAddress));
    assert!(matches!(client.request(packets).await.as_slice(), [SRelayPacket::QueryResult(_)]));
}

#[tokio::test]
async fn one_relay_authenticates_delivers_and_drains_over_tls_without_client_udp() {
    let node = Node::start(31, false).await;
    let messages = || node.relay.store.messages.len().unwrap();
    let (a_key, b_key) = (key(51), key(52));
    let b_ipk = b_key.verifying_key().to_bytes();

    let attacker = Client::connect(&node).await;
    assert!(!attacker.authenticate(&a_key, &b_key, &attacker.connection).await);
    let replayer = Client::connect(&node).await;
    let elsewhere = Client::connect(&node).await;
    assert!(!replayer.authenticate(&a_key, &a_key, &elsewhere.connection).await);
    assert!(node.relay.clients.read().is_empty(), "a bad proof never registers an IPK");
    drop((attacker, replayer, elsewhere));

    let a = authenticated(&node, &a_key).await;
    let b = authenticated(&node, &b_key).await;
    ask_address(&a, vec![]).await;
    ask_address(&b, vec![]).await;
    assert_eq!(node.relay.clients.read().len(), 2);

    let impersonated =
        dispatch(&b_key, a_key.verifying_key().to_bytes(), [1; 16], b"not my session");
    assert_eq!(send(&a, impersonated).await, DispatchAckP::InvalidSig);
    assert_eq!(messages(), 0);

    let live = dispatch(&a_key, b_ipk, [2; 16], b"opaque offer");
    assert!(matches!(send(&a, live.clone()).await, DispatchAckP::Queued { .. }));
    let (mut ack, mut incoming) = b.connection.accept_bi().await.unwrap();
    let SRelayPacket::Deliver(delivery) = SRelayPacket::unpack(&mut incoming).await.unwrap() else {
        panic!("missing live delivery")
    };
    assert_eq!(
        (&delivery.id, &delivery.from, &delivery.payload, &delivery.sig),
        (&live.id, &live.from, &live.payload, &live.sig)
    );
    assert!(delivery.accepted_at_ms > 0);
    ack.write_all(&CRelayPacket::DeliverAck.pack().unwrap()).await.unwrap();
    ack.finish().unwrap();
    eventually(|| messages() == 0).await;

    // TLS loss deregisters B, and the next dispatch waits in the durable queue of this sole relay.
    drop(b);
    eventually(|| !node.relay.clients.read().contains(&b_ipk)).await;
    let offline = dispatch(&a_key, b_ipk, [3; 16], b"opaque wake");
    let unstored = dispatch(&a_key, b_ipk, [4; 16], b"fails to store");
    for queued in [&offline, &unstored] {
        assert!(matches!(send(&a, queued.clone()).await, DispatchAckP::Queued { .. }));
    }
    assert_eq!(messages(), 2);

    let b = authenticated(&node, &b_key).await;
    let drained = drain(&b, vec![]).await;
    assert_eq!(
        drained.iter().map(|d| (d.id, d.payload.clone(), d.sig)).collect::<Vec<_>>(),
        [&offline, &unstored].map(|d| (d.id, d.payload.clone(), d.sig))
    );
    assert_eq!(messages(), 2, "a drain alone keeps custody");
    assert_eq!(drain(&b, vec![]).await, drained, "an unacknowledged drain is delivered again");
    ask_address(&b, vec![CRelayPacket::AckDrain { ids: vec![offline.id.0] }]).await;
    assert_eq!(messages(), 1, "what the phone did not store stays queued");
    assert_eq!(drain(&b, vec![]).await, drained[1..]);
    ask_address(&b, vec![CRelayPacket::AckDrain { ids: vec![unstored.id.0] }]).await;
    assert_eq!(messages(), 0);
}

/// RLY-01: a write needs only two of three homes, so a drain at the third must fetch from them.
#[tokio::test]
async fn a_drain_at_the_third_home_delivers_what_only_the_other_two_hold() {
    let (a, b, c) =
        (Node::start(61, true).await, Node::start(62, true).await, Node::start(63, true).await);
    a.learn(&b);
    c.learn(&a);
    c.learn(&b);
    let bob = key(65);
    let bob_ipk = bob.verifying_key().to_bytes();
    let sent = dispatch(&key(64), bob_ipk, [7; 16], b"stored at two homes");
    let summary = crate::dht::forward::forward_to_homes(a.dht().clone(), sent.clone(), now_ms())
        .await
        .unwrap();
    assert_eq!(summary.stored_at.len(), 2);
    assert!(queued(c.dht(), &bob_ipk).is_empty());

    let phone = authenticated(&c, &bob).await;
    let timestamp = now_ms();
    let sig =
        bob.sign(&queue_fetch_signing_input(&bob_ipk, &c.dht().node_id, timestamp)).to_bytes();
    let drained = drain(&phone, vec![CRelayPacket::DrainAuth { timestamp, sig: sig.into() }]).await;
    assert_eq!(
        drained.iter().map(|d| d.id).collect::<Vec<_>>(),
        [sent.id],
        "one copy, delivered once"
    );
    for home in [&a, &b] {
        assert_eq!(
            queued(home.dht(), &bob_ipk),
            [[7; 16]],
            "homes keep custody until the user acks"
        );
    }
}

/// A peer's services are probed once per connection, and a reconnect probes them again.
#[tokio::test]
async fn a_reconnect_probes_a_peers_services_again() {
    let (a, b) = (Node::start(71, true).await, Node::start(72, true).await);
    a.learn(&b);
    let peer = a.dht().routing.read().get(&b.dht().node_id).unwrap().descriptor();
    let inventory = DhtRequest::KeyPackageInventory { request: Vec::new().into() };
    let ask = || rpc(a.dht(), &peer, &inventory, 3_000);
    assert!(ask().await.is_some());

    let conn = a.dht().peer_conns.read()[&peer.id].0.clone();
    a.dht().peer_services.write().insert(conn.stable_id(), Support::default());
    assert!(ask().await.is_none(), "the next request trusts this connection's probe");

    conn.close(0u32.into(), b"reconnect");
    eventually(|| !a.dht().peer_services.read().contains_key(&conn.stable_id())).await;
    assert!(ask().await.is_some(), "a new connection is probed again");
}

/// A backlog spans multiple key pages and the drain byte budget. Partial durable receipt,
/// disconnect and reconnect must retain every unacknowledged row, in order, with DHT disabled.
#[tokio::test]
async fn paged_backlog_survives_partial_ack_and_reconnect_without_dht() {
    let node = Node::start(71, false).await;
    let bob = key(72);
    let recipient = bob.verifying_key().to_bytes();
    let senders = [key(73), key(74)];
    let now = now_ms();
    let payload = vec![42; 16 * 1024];
    let mut ids = Vec::new();
    for n in 0..600u16 {
        let mut id = [0; 16];
        id[..2].copy_from_slice(&n.to_be_bytes());
        let mut row = dispatch(&senders[n as usize % 2], recipient, id, &payload);
        row.accepted_at_ms = now + u64::from(n);
        assert_eq!(
            node.relay.store.messages.admit(&row, 0, row.accepted_at_ms).unwrap(),
            crate::storage::queue::QueueAdmission::Insert
        );
        ids.push(id);
    }
    node.relay.store.persist_barrier().wait().await.unwrap();
    let phone = authenticated(&node, &bob).await;
    let first = drain(&phone, vec![]).await;
    assert!(first.len() > 256 && first.len() < ids.len());
    assert_eq!(first.iter().map(|row| row.id.0).collect::<Vec<_>>(), ids[..first.len()]);
    let acknowledged = first.len() / 2;
    ask_address(&phone, vec![CRelayPacket::AckDrain { ids: ids[..acknowledged].to_vec() }]).await;
    drop(phone);
    eventually(|| !node.relay.clients.read().contains(&recipient)).await;
    let phone = authenticated(&node, &bob).await;
    let rest = drain(&phone, vec![]).await;
    assert_eq!(rest.iter().map(|row| row.id.0).collect::<Vec<_>>(), ids[acknowledged..]);
    ask_address(&phone, vec![CRelayPacket::AckDrain { ids: ids[acknowledged..].to_vec() }]).await;
    assert_eq!(node.relay.store.messages.len().unwrap(), 0);
    assert!(drain(&phone, vec![]).await.is_empty());
}

/// Disabling the mesh must preserve MLS custody through the actual client protocol:
/// signed publication, owner-only inventory, one-use fetches and reconnecting Welcome readers.
#[tokio::test]
async fn mls_custody_works_without_dht() {
    use crate::test_support::{kp_record, kp_sig, welcome};
    use common::contracts::services::{
        self,
        key_inventory::{Inventory, Request},
    };
    use common::proto::client_rel::ServerHandshakeResultP;
    use common::proto::mls_wire::*;

    tokio::time::timeout(Duration::from_secs(15), async {
        let node = Node::start(91, false).await;
        assert!(node.relay.dht.is_none());
        // It keeps an endpoint for push wakes, but never dials peers.
        assert!(node.relay.mls.peer_client_cfg.is_none());
        let (owner, sender) = (key(92), key(93));
        let owner_ipk = owner.verifying_key().to_bytes();
        let phone = Client::connect(&node).await;
        let Some(ServerHandshakeResultP::Accept { relay_node_id: Some(node_id), .. }) =
            phone.handshake(&owner, &owner, &phone.connection).await
        else { panic!("standalone relay must advertise its storage identity") };
        assert_eq!(node_id.0, *node.relay.node_id.as_bytes());
        let peer = authenticated(&node, &sender).await;
        let capabilities = phone.request(vec![CRelayPacket::ServiceCapabilities]).await;
        let [SRelayPacket::ServiceCapabilities { supported }] = capabilities.as_slice()
        else { panic!("missing capabilities") };
        let support = Support::decode(&supported.0).unwrap();
        assert!(support.supports(services::KEY_PACKAGE_CUSTODY, services::KEY_PACKAGE_CUSTODY_VERSION));
        assert!(support.supports(services::KEY_PACKAGE_INVENTORY, services::KEY_PACKAGE_INVENTORY_VERSION));

        let now = now_ms();
        let records = vec![kp_record(&owner, [1; 32], now + 3_600_000)];
        let publish = || CRelayPacket::PublishKeyPackage {
            sig: kp_sig(&owner, &records, now).into(), records: records.clone(), timestamp: now,
        };
        // A valid signature by another identity cannot replace this connection owner's stash.
        assert!(peer.request(vec![publish()]).await.is_empty());
        assert!(matches!(phone.request(vec![publish()]).await.as_slice(),
            [SRelayPacket::KeyPackagePublished { homes_succeeded: 1, quorum_met: true }]));
        let mut inventory = Request {
            owner: owner_ipk, delegate: node_id.0, timestamp: now, signature: [0; 64],
        };
        inventory.signature = owner.sign(&inventory.signing_input()).to_bytes();
        let inventory_packet = || CRelayPacket::KeyPackageInventory { request: inventory.encode().into() };
        assert!(peer.request(vec![inventory_packet()]).await.is_empty());
        let result = phone.request(vec![inventory_packet()]).await;
        let [SRelayPacket::KeyPackageInventory { inventory: encoded }] = result.as_slice()
        else { panic!("missing inventory") };
        let observed = Inventory::decode(&encoded.0).unwrap();
        assert!(observed.matches(&inventory) && observed.complete());
        assert_eq!(observed.homes.len(), 1);
        assert_eq!(observed.homes[0].node, node_id.0);
        assert_eq!(observed.homes[0].snapshot.as_ref().unwrap().references, [[1; 32]]);

        let fetch = || CRelayPacket::FetchKeyPackage {
            target_ipk: owner_ipk.into(), timestamp: now,
            sig: sender.sign(&kp_fetch_wrap_signing_input(
                MLS_WIRE_VERSION, &sender.verifying_key().to_bytes(), &owner_ipk, now,
            )).to_bytes().into(),
        };
        // Racing streams must never vend the same one-use package twice.
        let (first, second) = tokio::join!(
            peer.request(vec![fetch()]), peer.request(vec![fetch()]),
        );
        let replies: Vec<_> = first.into_iter().chain(second).collect();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies.iter().filter(|reply| matches!(reply,
            SRelayPacket::KeyPackageFetched { records, .. } if records.len() == 1)).count(), 1);
        assert_eq!(replies.iter().filter(|reply| matches!(reply,
            SRelayPacket::KeyPackageFetched { records, .. } if records.is_empty())).count(), 1);

        drop(phone);
        let phone = authenticated(&node, &owner).await;
        // A reconnect or a replayed publication must not resurrect consumed packages.
        assert!(matches!(phone.request(vec![publish()]).await.as_slice(),
            [SRelayPacket::KeyPackagePublished { quorum_met: true, .. }]));
        assert!(matches!(peer.request(vec![fetch()]).await.as_slice(),
            [SRelayPacket::KeyPackageFetched { records, .. }] if records.is_empty()));

        let envelope = welcome(&sender, owner_ipk, 7);
        let packet = CRelayPacket::PublishWelcome {
            sig: sender.sign(&welcome_publish_wrap_signing_input(
                MLS_WIRE_VERSION, &sender.verifying_key().to_bytes(), &envelope.welcome_blob.0, now,
            )).to_bytes().into(), envelope, timestamp: now,
        };
        assert!(matches!(peer.request(vec![packet]).await.as_slice(),
            [SRelayPacket::WelcomePublished { quorum_met: true }]));
        let fetch_welcome = || CRelayPacket::FetchWelcomes {
            timestamp: now,
            sig: owner.sign(&welcome_fetch_signing_input(
                MLS_WIRE_VERSION, &owner_ipk, &node.relay.node_id, now,
            )).to_bytes().into(),
        };
        assert!(peer.request(vec![fetch_welcome()]).await.is_empty());
        let result = phone.request(vec![fetch_welcome()]).await;
        let [SRelayPacket::WelcomesFetched { entries }] = result.as_slice()
        else { panic!("missing Welcomes") };
        assert_eq!(entries.len(), 1);
        let ids = vec![entries[0].welcome_id.0];
        drop(phone);
        let phone = authenticated(&node, &owner).await;
        assert_eq!(phone.request(vec![fetch_welcome()]).await, result,
            "unacknowledged Welcome must survive reconnect");
        let ack = || CRelayPacket::AckWelcomes {
            timestamp: now, welcome_ids: ids.iter().copied().map(Into::into).collect(),
            sig: owner.sign(&welcome_ack_signing_input(
                MLS_WIRE_VERSION, &owner_ipk, &node.relay.node_id, &ids, now,
            )).to_bytes().into(),
        };
        assert!(peer.request(vec![ack()]).await.is_empty());
        assert!(matches!(phone.request(vec![ack()]).await.as_slice(), [SRelayPacket::WelcomesAcked]));
        let result = phone.request(vec![fetch_welcome()]).await;
        assert!(matches!(result.as_slice(), [SRelayPacket::WelcomesFetched { entries }] if entries.is_empty()));
        assert!(node.relay.mls.peer_conns.read().is_empty());
        assert_eq!(node.relay.mls.routing.read().total_known(), 0);
    }).await.expect("standalone MLS custody timed out");
}

/// Shared publications and direct messages share the real standalone drain/ACK protocol.
#[tokio::test]
async fn group_queue_works_without_dht_and_retries_only_pending_readers() {
    use common::proto::client_rel::dispatch_sig_message;
    use common::proto::group_queue::{Publication, Recipient};
    let node = Node::start(101, false).await;
    let (alice, bob, carol, newcomer) = (key(102), key(103), key(104), key(105));
    let mut group = Publication {
        from: alice.verifying_key().to_bytes().into(),
        from_device: crate::test_support::device(&alice),
        id: [42; 16].into(),
        group: [43; 32].into(),
        branch: [44; 32].into(),
        epoch: 1,
        message: vec![45; 4096].into(),
        proof: None,
        wake: Wake::Message,
        ttl_ms: 0,
        recipients: Vec::new(),
    };
    for to in [&bob, &carol] {
        let mut reader = Recipient {
            to: to.verifying_key().to_bytes().into(),
            envelope_sig: [46; 64].into(),
            dispatch_sig: [0; 64].into(),
        };
        let d = group.dispatch(&reader, 0).unwrap();
        reader.dispatch_sig = alice
            .sign(&dispatch_sig_message(
                common::PROTOCOL_VERSION,
                &d.to.0,
                &d.from.0,
                &d.id.0,
                &d.payload.0,
            ))
            .to_bytes()
            .into();
        group.recipients.push(reader);
    }
    let publisher = authenticated(&node, &alice).await;
    let publish = || CRelayPacket::PublishGroup(Box::new(group.clone()));
    let replies = publisher.request(vec![publish()]).await;
    let [SRelayPacket::DispatchAck(DispatchAckP::Queued { accepted_at_ms })] = replies.as_slice()
    else {
        panic!("{replies:?}")
    };
    let bob_phone = authenticated(&node, &bob).await;
    assert_eq!(
        drain(&bob_phone, vec![]).await,
        [dispatch_to_deliver(group.dispatch(&group.recipients[0], *accepted_at_ms).unwrap())]
    );
    ask_address(&bob_phone, vec![CRelayPacket::AckDrain { ids: vec![group.id.0] }]).await;
    let retry = publisher.request(vec![publish()]).await;
    assert_eq!(retry, replies);
    assert!(drain(&bob_phone, vec![]).await.is_empty());
    let stranger = authenticated(&node, &newcomer).await;
    assert!(drain(&stranger, vec![]).await.is_empty(), "joining later grants no earlier delivery");
    assert!(matches!(
        stranger.request(vec![publish()]).await.as_slice(),
        [SRelayPacket::DispatchAck(DispatchAckP::InvalidSig)]
    ));
    let carol_phone = authenticated(&node, &carol).await;
    assert_eq!(drain(&carol_phone, vec![]).await.len(), 1);
    ask_address(&carol_phone, vec![CRelayPacket::AckDrain { ids: vec![group.id.0] }]).await;
    assert_eq!(publisher.request(vec![publish()]).await, replies);
    assert_eq!(node.relay.store.messages.len().unwrap(), 0);
}

/// A device waiting under a code and main arriving with it get one stream between them; a code
/// nobody waits under is refused.
#[tokio::test]
async fn a_link_code_joins_the_waiting_device_and_main_and_nothing_else() {
    use common::proto::client_rel::CHandshakePacket;
    use common::proto::client_rel::SHandshakePacket;
    tokio::time::timeout(Duration::from_secs(15), async {
        let node = Node::start(95, false).await;
        let (new, main) = (Client::connect(&node).await, Client::connect(&node).await);
        let open = |client: &Client, rendezvous: [u8; 32], join: bool| {
            let connection = client.connection.clone();
            async move {
                let (mut tx, mut rx) = connection.open_bi().await.unwrap();
                let hello = CHandshakePacket::Link { rendezvous: rendezvous.into(), join };
                tx.write_all(&hello.pack().unwrap()).await.unwrap();
                let reply = SHandshakePacket::unpack(&mut rx).await.unwrap();
                (reply, tx, rx)
            }
        };
        let waiting = tokio::spawn(open(&new, [5; 32], false));
        eventually(|| format!("{:?}", node.relay.links) == "Links(1)").await;
        let (reply, mut main_tx, mut main_rx) = open(&main, [5; 32], true).await;
        assert_eq!(reply, SHandshakePacket::LinkJoined);
        let (reply, mut new_tx, mut new_rx) = waiting.await.unwrap();
        assert_eq!(reply, SHandshakePacket::LinkJoined);
        main_tx.write_all(b"from main").await.unwrap();
        new_tx.write_all(b"from new").await.unwrap();
        let mut buf = [0u8; 9];
        new_rx.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"from main");
        let mut buf = [0u8; 8];
        main_rx.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"from new");
        main.connection.close(0u32.into(), b"");
        let left = tokio::time::timeout(Duration::from_secs(3), new_rx.read_exact(&mut [0u8; 1])).await;
        assert!(left.expect("the other side leaving is passed on").is_err());

        let stranger = Client::connect(&node).await;
        let (reply, ..) = open(&stranger, [6; 32], true).await;
        assert!(matches!(reply, SHandshakePacket::HandshakeResult(_)), "no device waits under it");
    })
    .await
    .unwrap();
}
