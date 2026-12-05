use std::time::Duration;

use tests::Device;
use tests::Network;
use tests::eventually;

const WAIT: Duration = Duration::from_secs(30);

fn statuses(device: &mut Device, chat: &str, texts: &[String]) -> anyhow::Result<Vec<u64>> {
    let rows = device.texts(chat)?;
    Ok(texts
        .iter()
        .map(|t| {
            rows.iter()
                .find(|m| m["content"] == t.as_str())
                .and_then(|m| m["status"].as_u64())
                .unwrap_or(0)
        })
        .collect())
}

/// Each text appears exactly once among `device`'s incoming messages from `peer`.
fn arrive_once(device: &mut Device, peer: &str, texts: &[String]) -> anyhow::Result<()> {
    let chat = eventually(WAIT, "a chat with the sender", || device.find_chat(peer))?;
    eventually(WAIT, "every message", || {
        let rows = device.texts(&chat)?;
        Ok(texts
            .iter()
            .all(|t| rows.iter().any(|m| m["content"] == t.as_str() && m["outgoing"] == false))
            .then_some(()))
    })?;
    let rows = device.texts(&chat)?;
    for t in texts {
        assert_eq!(
            rows.iter().filter(|m| m["content"] == t.as_str()).count(),
            1,
            "{t} not exactly once"
        );
    }
    Ok(())
}

/// Two accounts pair through one relay and each receives the other's message exactly once.
#[test]
fn two_accounts_pair_and_exchange_a_message() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut bob = net.device("bob")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);

        alice.pair(&bob.invite()?)?;
        let to_bob = alice.chat_with(&b)?;
        let hi_bob = vec!["hi bob".to_owned()];
        alice.send(&to_bob, &hi_bob[0])?;
        arrive_once(&mut bob, &a, &hi_bob)?;

        let to_alice = bob.find_chat(&a)?.expect("Bob's chat");
        let hi_alice = vec!["hi alice".to_owned()];
        bob.send(&to_alice, &hi_alice[0])?;
        arrive_once(&mut alice, &b, &hi_alice)?;
        eventually(WAIT, "hi bob delivered", || {
            Ok((statuses(&mut alice, &to_bob, &hi_bob)?[0] >= 3).then_some(()))
        })?;

        // One pair group, the one pairing made: no second Welcome on the first send.
        let group = alice.group_of(&to_bob)?;
        assert!(group.is_some());
        assert_eq!(group, bob.group_of(&to_alice)?);
        Ok(())
    })
}

/// Bob is away while Alice adds him and writes. The relay hands him the messages before the
/// Welcome that creates their chat; all of them still arrive, once each.
fn away_during_pairing(
    away: fn(&mut Device) -> anyhow::Result<()>, back: fn(&mut Device) -> anyhow::Result<()>,
) {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut bob = net.device("bob")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);
        let invite = bob.invite()?;
        away(&mut bob)?;

        alice.pair(&invite)?;
        let to_bob = alice.chat_with(&b)?;
        let texts: Vec<String> = (1..=5).map(|i| format!("message {i}")).collect();
        for t in &texts {
            alice.send(&to_bob, t)?;
        }
        eventually(WAIT, "all sent", || {
            Ok(statuses(&mut alice, &to_bob, &texts)?.iter().all(|s| *s >= 1).then_some(()))
        })?;

        back(&mut bob)?;
        arrive_once(&mut bob, &a, &texts)?;
        eventually(WAIT, "all delivered", || {
            Ok(statuses(&mut alice, &to_bob, &texts)?.iter().all(|s| *s >= 3).then_some(()))
        })?;
        Ok(())
    })
}

#[test]
fn messages_reach_a_device_closed_during_pairing() {
    away_during_pairing(Device::stop, Device::start)
}

#[test]
fn messages_reach_a_device_frozen_during_pairing() {
    away_during_pairing(Device::suspend, Device::resume)
}
