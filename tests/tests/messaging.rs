use tests::Device;
use tests::Network;
use tests::WAIT;
use tests::arrive_once;
use tests::eventually;
use tests::statuses;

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
/// `must_hold`: a restarted device fetches stored Welcomes first, so only a frozen one reliably
/// sees a message before its Welcome.
fn away_during_pairing(
    away: fn(&mut Device) -> anyhow::Result<()>, back: fn(&mut Device) -> anyhow::Result<()>, must_hold: bool,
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
        // Still once each after everything settled, and through the path under test.
        arrive_once(&mut bob, &a, &texts)?;
        if must_hold {
            let log = std::fs::read_to_string(bob.dir.join("log.txt"))?;
            assert!(log.contains("holding a message for group"), "no message beat the Welcome");
        }
        Ok(())
    })
}

#[test]
fn messages_reach_a_device_closed_during_pairing() {
    away_during_pairing(Device::stop, Device::start, false)
}

#[test]
fn messages_reach_a_device_frozen_during_pairing() {
    away_during_pairing(Device::suspend, Device::resume, true)
}

/// Bob declines Alice's request, so her chat says so and stops sending. When Bob writes to her
/// later, the chat opens again both ways.
#[test]
fn a_declined_request_reopens_when_they_write_back() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut bob = net.device("bob")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);

        let to_bob = alice.chat_with(&b)?;
        alice.send(&to_bob, "hi bob")?;
        arrive_once(&mut bob, &a, &["hi bob".to_owned()])?;
        bob.call(serde_json::json!({ "cmd": "delete_request", "peer": a }))?;
        eventually(WAIT, "Alice sees the request declined", || {
            let rows = alice.call(serde_json::json!({ "cmd": "messages", "conversation": to_bob }))?;
            Ok(rows.as_array().into_iter().flatten().any(|m| m["system"] == 8).then_some(()))
        })?;

        let to_alice = bob.chat_with(&a)?;
        bob.send(&to_alice, "sorry, hi")?;
        arrive_once(&mut alice, &b, &["sorry, hi".to_owned()])?;
        let to_bob = alice.find_chat(&b)?.expect("Alice's chat");
        alice.send(&to_bob, "no worries")?;
        arrive_once(&mut bob, &a, &["no worries".to_owned()])?;
        Ok(())
    })
}
