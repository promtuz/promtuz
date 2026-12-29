use serde_json::json;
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

/// Whoever was removed or left can be invited back, and both hears and is heard.
#[test]
fn a_former_member_is_let_back_in() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut bob = net.device("bob")?;
        let mut carol = net.device("carol")?;
        for (device, name) in [(&mut alice, "Alice"), (&mut bob, "Bob"), (&mut carol, "Carol")] {
            device.enroll(name)?;
        }
        let who = bob.ipk()?;
        for friend in [&mut bob, &mut carol] {
            alice.pair(&friend.invite()?)?;
            let chat = alice.chat_with(&friend.ipk()?)?;
            alice.send(&chat, "hi")?;
            eventually(WAIT, "paired", || Ok((statuses(&mut alice, &chat, &["hi".into()])?[0] >= 3).then_some(())))?;
        }
        let members = [who.clone(), carol.ipk()?];
        let group = alice.call(json!({ "cmd": "create_group", "title": "Friends", "members": members }))?;
        let group = group.as_str().unwrap_or_default().to_owned();
        let gid = alice.group_of(&group)?.expect("a group");
        let mut both_ways = |alice: &mut Device, bob: &mut Device, text: &str| -> anyhow::Result<String> {
            alice.send(&group, text)?;
            let theirs = eventually(WAIT, text, || {
                let report = bob.report()?;
                let chat = report["chats"].as_array().into_iter().flatten().find(|c| c["group"] == gid.as_str());
                let Some(chat) = chat.and_then(|c| c["id"].as_str()) else { return Ok(None) };
                Ok(bob.texts(chat)?.iter().any(|m| m["content"] == text).then(|| chat.to_owned()))
            })?;
            let answer = format!("{text}, answered");
            bob.send(&theirs, &answer)?;
            eventually(WAIT, &answer, || {
                Ok(alice.texts(&group)?.iter().any(|m| m["content"] == answer.as_str()).then_some(()))
            })?;
            Ok(theirs)
        };
        let gone = |alice: &mut Device| {
            eventually(WAIT, "bob out", || {
                let report = alice.report()?;
                let chat = report["chats"].as_array().into_iter().flatten().find(|c| c["id"] == group.as_str());
                Ok(chat.is_some_and(|c| !c["members"].to_string().contains(&who)).then_some(()))
            })
        };
        let theirs = both_ways(&mut alice, &mut bob, "first")?;
        for leaves in [false, true] {
            if leaves {
                bob.call(json!({ "cmd": "leave", "conversation": theirs }))?;
            } else {
                alice.call(json!({ "cmd": "remove_member", "conversation": group, "member": who }))?;
            }
            gone(&mut alice)?;
            alice.call(json!({ "cmd": "add_members", "conversation": group, "members": [who] }))?;
            both_ways(&mut alice, &mut bob, if leaves { "back after leaving" } else { "back after removal" })?;
        }
        // The same while their app is closed, so the way out and the invitation arrive together.
        for leaves in [false, true] {
            let theirs = bob.report()?["chats"].as_array().into_iter().flatten().find(|c| c["group"] == gid.as_str()).and_then(|c| c["id"].as_str().map(str::to_owned));
            if leaves {
                alice.suspend()?;
                bob.call(json!({ "cmd": "leave", "conversation": theirs }))?;
                std::thread::sleep(std::time::Duration::from_secs(3));
                bob.stop()?;
                alice.resume()?;
            } else {
                bob.stop()?;
                alice.call(json!({ "cmd": "remove_member", "conversation": group, "member": who }))?;
            }
            gone(&mut alice)?;
            alice.call(json!({ "cmd": "add_members", "conversation": group, "members": [who] }))?;
            bob.start()?;
            both_ways(&mut alice, &mut bob, if leaves { "left while closed" } else { "removed while closed" })?;
        }
        Ok(())
    });
}
