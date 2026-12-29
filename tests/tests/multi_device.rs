use tests::Device;
use tests::Network;
use tests::WAIT;
use tests::arrive_once;
use tests::eventually;

/// `text` shows once on `device` as sent by this account, whichever of its devices sent it.
fn sent_once(device: &mut Device, peer: &str, text: &str) -> anyhow::Result<()> {
    let chat = eventually(WAIT, "a chat with the peer", || device.find_chat(peer))?;
    eventually(WAIT, "the sent message", || {
        let rows = device.texts(&chat)?;
        let copies = rows.iter().filter(|m| m["content"] == text).collect::<Vec<_>>();
        assert!(copies.len() <= 1, "{text} shows {} times", copies.len());
        Ok(copies.first().map(|m| assert_eq!(m["outgoing"], true, "{text} not outgoing")))
    })
}

/// Alice links a second device, then adds Bob: every message shows on both of hers, once.
#[test]
fn a_linked_device_shares_a_new_chat() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        let mut bob = net.device("bob")?;
        alice.enroll("Alice")?;
        laptop.link_to(&mut alice, "Laptop")?;
        assert_eq!(alice.devices()?.len(), 2);
        assert_eq!(laptop.devices()?.len(), 2);
        assert_eq!(laptop.ipk()?, alice.ipk()?);

        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);
        alice.pair(&bob.invite()?)?;
        let to_bob = alice.chat_with(&b)?;
        alice.send(&to_bob, "hi bob")?;
        arrive_once(&mut bob, &a, &["hi bob".into()])?;
        sent_once(&mut laptop, &b, "hi bob")?;

        let to_alice = bob.find_chat(&a)?.expect("Bob's chat");
        bob.send(&to_alice, "hi alice")?;
        arrive_once(&mut alice, &b, &["hi alice".into()])?;
        arrive_once(&mut laptop, &b, &["hi alice".into()])?;

        let laptop_chat = laptop.find_chat(&b)?.expect("the laptop's chat");
        laptop.send(&laptop_chat, "from my laptop")?;
        arrive_once(&mut bob, &a, &["from my laptop".into()])?;
        sent_once(&mut alice, &b, "from my laptop")?;
        Ok(())
    })
}

/// Alice already talks to Bob when she links a laptop: it gets the history, then new messages.
#[test]
fn a_linked_device_gets_history_then_new_messages() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut bob = net.device("bob")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);
        alice.pair(&bob.invite()?)?;
        let to_bob = alice.chat_with(&b)?;
        alice.send(&to_bob, "before the laptop")?;
        arrive_once(&mut bob, &a, &["before the laptop".into()])?;
        let to_alice = bob.find_chat(&a)?.expect("Bob's chat");
        bob.send(&to_alice, "reply before")?;
        arrive_once(&mut alice, &b, &["reply before".into()])?;

        let mut laptop = net.device("alice-laptop")?;
        laptop.link_to(&mut alice, "Laptop")?;
        sent_once(&mut laptop, &b, "before the laptop")?;
        arrive_once(&mut laptop, &b, &["reply before".into()])?;

        bob.send(&to_alice, "after the laptop")?;
        arrive_once(&mut alice, &b, &["after the laptop".into()])?;
        arrive_once(&mut laptop, &b, &["after the laptop".into()])?;
        Ok(())
    })
}

/// Alice's linked phone is away, like a suspended or closed iPhone, while Bob writes and Alice
/// answers from main. Back in front, it has every message once.
fn linked_device_away(away: fn(&mut Device) -> anyhow::Result<()>, back: fn(&mut Device) -> anyhow::Result<()>) {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut phone = net.device("alice-iphone")?;
        let mut bob = net.device("bob")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);
        phone.link_to(&mut alice, "iPhone")?;
        alice.pair(&bob.invite()?)?;
        let to_bob = alice.chat_with(&b)?;
        alice.send(&to_bob, "hello")?;
        arrive_once(&mut bob, &a, &["hello".into()])?;
        sent_once(&mut phone, &b, "hello")?;

        away(&mut phone)?;
        let to_alice = bob.find_chat(&a)?.expect("Bob's chat");
        let from_bob: Vec<String> = (1..=30).map(|i| format!("bob {i}")).collect();
        for t in &from_bob {
            bob.send(&to_alice, t)?;
        }
        arrive_once(&mut alice, &b, &from_bob)?;
        alice.send(&to_bob, "answered from main")?;
        arrive_once(&mut bob, &a, &["answered from main".into()])?;

        back(&mut phone)?;
        arrive_once(&mut phone, &b, &from_bob)?;
        sent_once(&mut phone, &b, "answered from main")?;
        Ok(())
    })
}

#[test]
fn a_frozen_linked_device_catches_up() {
    linked_device_away(Device::suspend, Device::resume)
}

#[test]
fn a_closed_linked_device_catches_up() {
    linked_device_away(Device::stop, Device::start)
}

/// Main removes the laptop, online or closed at the time. From then on it gets nothing sent to the
/// account and can't reach Bob, whatever it does.
/// `elsewhere`: the laptop sits on a relay that holds nothing of the account, so only the homes
/// telling that relay can end its session there.
fn removed_device_is_cut_off(offline: bool, ignores: bool, elsewhere: bool) {
    // The resolver takes eight relays from one address.
    let net = if elsewhere { Network::start_with(8) } else { Network::start() };
    net.unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        alice.enroll("Alice")?;
        let mut relay = outside_homes(&net.relays, &alice.ipk()?);
        while elsewhere && relay.is_none() {
            alice = net.device("alice")?;
            alice.enroll("Alice")?;
            relay = outside_homes(&net.relays, &alice.ipk()?);
        }
        let mut laptop = net.device("alice-laptop")?;
        if let Some(relay) = relay.filter(|_| elsewhere) {
            laptop.stop()?;
            std::fs::write(laptop.dir.join("relay"), hex::encode(relay))?;
            laptop.start()?;
        }
        let mut bob = net.device("bob")?;
        bob.enroll("Bob")?;
        let (a, b) = (alice.ipk()?, bob.ipk()?);
        laptop.link_to(&mut alice, "Laptop")?;
        alice.pair(&bob.invite()?)?;
        let to_bob = alice.chat_with(&b)?;
        alice.send(&to_bob, "hello")?;
        arrive_once(&mut bob, &a, &["hello".into()])?;
        // A KeyPackage published before the new list reaches its homes is refused, so the laptop
        // can miss the first seating and join on main's next pass.
        eventually(std::time::Duration::from_secs(100), "Alice, her laptop and Bob share the pair group", || {
            let chats = alice.report()?["chats"].clone();
            let leaves = chats.as_array().into_iter().flatten().find(|c| c["peer"] == b).and_then(|c| c["leaves"].as_u64());
            Ok((leaves == Some(3)).then_some(()))
        })?;
        sent_once(&mut laptop, &b, "hello")?;

        if ignores {
            laptop.stop()?;
            std::fs::write(laptop.dir.join("ignore-removal"), "")?;
            laptop.start()?;
            eventually(WAIT, "the laptop reconnected", || Ok((laptop.call(serde_json::json!({ "cmd": "connection" }))? == "Connected").then_some(())))?;
            // Its presence lease, which tells the homes where it sits, follows the connect.
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        if offline {
            laptop.stop()?;
        }
        let id = alice.devices()?.into_iter().find(|d| d["this"] == false).expect("the laptop")["id"].clone();
        alice.call(serde_json::json!({ "cmd": "remove_device", "id": id }))?;
        eventually(WAIT, "main lists one device", || Ok((alice.devices()?.len() == 1).then_some(())))?;
        // What holds against a client that ignores the notice: its leaf is out of the pair group,
        // so nothing sealed from here on is readable with its keys.
        let leaves = |d: &mut Device, peer: &str| -> anyhow::Result<Option<u64>> {
            Ok(d.report()?["chats"].as_array().into_iter().flatten().find(|c| c["peer"] == peer).and_then(|c| c["leaves"].as_u64()))
        };
        eventually(WAIT, "the laptop's leaf removed at Alice", || Ok((leaves(&mut alice, &b)? == Some(2)).then_some(())))?;
        eventually(WAIT, "the laptop's leaf removed at Bob", || Ok((leaves(&mut bob, &a)? == Some(2)).then_some(())))?;
        if offline {
            laptop.start()?;
        }
        if ignores {
            eventually(WAIT, "the relay refuses the laptop", || {
                Ok(std::fs::read_to_string(laptop.dir.join("log.txt"))?.contains("refused us with a list").then_some(()))
            })?;
        } else {
            eventually(WAIT, "the laptop knows it was removed", || {
                Ok((laptop.call(serde_json::json!({ "cmd": "removed" }))? == true).then_some(()))
            })?;
        }

        if ignores {
            // It keeps retrying, so no single sample proves it: it must never get back in.
            for _ in 0..10 {
                let state = laptop.call(serde_json::json!({ "cmd": "connection" }))?;
                assert!(state != "Connected" && state != "Syncing", "the removed laptop got back in ({state})");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        } else {
            eventually(WAIT, "the laptop stopped for good", || {
                Ok((laptop.call(serde_json::json!({ "cmd": "connection" }))? == "Removed").then_some(()))
            })?;
        }
        let to_alice = bob.find_chat(&a)?.expect("Bob's chat");
        bob.send(&to_alice, "after removal")?;
        arrive_once(&mut alice, &b, &["after removal".into()])?;
        let laptop_chat = laptop.find_chat(&b)?.expect("the laptop's chat");
        let _ = laptop.send(&laptop_chat, "from a removed laptop");
        std::thread::sleep(std::time::Duration::from_secs(10));
        let seen = laptop.texts(&laptop_chat)?;
        assert!(!seen.iter().any(|m| m["content"] == "after removal"), "the removed laptop read a new message");
        let bob_sees = bob.texts(&to_alice)?;
        assert!(!bob_sees.iter().any(|m| m["content"] == "from a removed laptop"), "Bob took a removed device's message");
        Ok(())
    })
}

/// A relay that is no home of the identity, its KeyPackages or its Welcomes, picked as the relays do.
fn outside_homes(relays: &[[u8; 32]], ipk: &str) -> Option<[u8; 32]> {
    let ipk: [u8; 32] = hex::decode(ipk).unwrap().try_into().unwrap();
    let node = |pk: &[u8; 32]| *blake3::hash(pk).as_bytes();
    let targets = [
        ipk,
        *blake3::hash(&[b"kp:".as_slice(), &ipk].concat()).as_bytes(),
        *blake3::hash(&[b"welcome:".as_slice(), &ipk].concat()).as_bytes(),
    ];
    let mut holders = Vec::new();
    for t in targets {
        let mut by_distance: Vec<_> = relays.iter().collect();
        by_distance.sort_by_key(|pk| std::array::from_fn::<u8, 32, _>(|i| node(pk)[i] ^ t[i]));
        holders.extend(by_distance.into_iter().take(3).copied());
    }
    relays.iter().find(|pk| !holders.contains(pk)).copied()
}

#[test]
fn a_removed_online_device_is_cut_off() {
    removed_device_is_cut_off(false, false, false)
}

#[test]
fn a_removed_device_on_another_relay_is_cut_off() {
    removed_device_is_cut_off(false, true, true)
}

#[test]
fn a_removed_offline_device_is_cut_off() {
    removed_device_is_cut_off(true, false, false)
}

#[test]
fn a_removed_device_that_ignores_it_is_cut_off() {
    removed_device_is_cut_off(false, true, false)
}

fn backup_generation(d: &mut Device) -> anyhow::Result<u32> {
    let blob = hex::decode(d.call(serde_json::json!({ "cmd": "backup" }))?.as_str().unwrap_or_default())?;
    Ok(u32::from_be_bytes(blob[5..9].try_into()?))
}

/// Removing the laptop moves the account to a new backup key that the tablet gets and the laptop
/// doesn't, so a backup made after the removal is closed to the laptop.
#[test]
fn a_removed_device_cannot_read_later_backups() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        let mut tablet = net.device("alice-tablet")?;
        alice.enroll("Alice")?;
        laptop.link_to(&mut alice, "Laptop")?;
        tablet.link_to(&mut alice, "Tablet")?;
        assert_eq!(backup_generation(&mut laptop)?, 0);

        let id = alice.devices()?.into_iter().find(|d| d["name"] == "Laptop").expect("the laptop")["id"].clone();
        alice.call(serde_json::json!({ "cmd": "remove_device", "id": id }))?;
        eventually(WAIT, "main moves to a new backup key", || Ok((backup_generation(&mut alice)? == 1).then_some(())))?;
        eventually(WAIT, "the tablet gets it", || Ok((backup_generation(&mut tablet)? == 1).then_some(())))?;

        let later = tablet.call(serde_json::json!({ "cmd": "backup" }))?;
        assert!(
            laptop.call(serde_json::json!({ "cmd": "restore_backup", "blob": later })).is_err(),
            "the removed laptop opened a backup made after its removal"
        );
        assert_eq!(backup_generation(&mut laptop)?, 0, "the removed laptop got the new key");
        Ok(())
    })
}

/// With the app open on both, the phone and the laptop hold a P2P link without anything to send.
#[test]
fn open_devices_stay_linked() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        alice.enroll("Alice")?;
        laptop.link_to(&mut alice, "Laptop")?;
        for d in [&mut alice, &mut laptop] {
            d.call(serde_json::json!({ "cmd": "open" }))?;
        }
        for (d, who) in [(&mut alice, "the phone"), (&mut laptop, "the laptop")] {
            eventually(WAIT, &format!("{who} has a link to the other"), || {
                Ok(d.devices()?.iter().any(|x| x["this"] == false && !x["link"].is_null()).then_some(()))
            })?;
        }
        Ok(())
    })
}

/// Each device learns what the others run, and sees one active only while its app is open.
#[test]
fn devices_see_each_others_status() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        alice.enroll("Alice")?;
        laptop.link_to(&mut alice, "Laptop")?;
        let other = |d: &mut Device| -> anyhow::Result<serde_json::Value> {
            Ok(d.devices()?.into_iter().find(|x| x["this"] == false).expect("the other device"))
        };
        for (d, who) in [(&mut alice, "the phone"), (&mut laptop, "the laptop")] {
            eventually(WAIT, &format!("{who} knows the other's app"), || {
                let o = other(d)?;
                let host = match std::env::consts::OS {
                    "macos" => "macOS",
                    "windows" => "Windows",
                    _ => "Linux",
                };
                let told = o["platform"] == host && o["app"] == "Promtuz test" && o["system"] == "Linux test";
                Ok((told && o["last_seen_ms"].as_u64() > Some(0) && o["active"] == false).then_some(()))
            })?;
        }
        laptop.call(serde_json::json!({ "cmd": "open" }))?;
        eventually(WAIT, "the phone sees the laptop open", || Ok((other(&mut alice)?["active"] == true).then_some(())))?;
        laptop.call(serde_json::json!({ "cmd": "idle" }))?;
        eventually(WAIT, "the phone sees the laptop closed", || Ok((other(&mut alice)?["active"] == false).then_some(())))?;
        Ok(())
    })
}

/// A phone that never changed its devices still holds its very first list, which must not tie with
/// the restored one. Three accounts, since a tie goes either way by chance.
#[test]
fn a_restore_signs_the_old_phone_out() {
    Network::start().unwrap().run(|net| {
        for i in 0..3 {
            let mut phone = net.device(&format!("phone{i}"))?;
            phone.enroll("Alice")?;
            let words = phone.call(serde_json::json!({ "cmd": "phrase" }))?;
            let mut mac = net.device(&format!("mac{i}"))?;
            mac.call(serde_json::json!({ "cmd": "restore", "words": words, "name": "Alice" }))?;
            eventually(WAIT, "the phone signed out", || {
                Ok((phone.call(serde_json::json!({ "cmd": "removed" }))? == true).then_some(()))
            })?;
            eventually(WAIT, "the restored device connected", || {
                Ok((mac.call(serde_json::json!({ "cmd": "connection" }))? == "Connected").then_some(()))
            })?;
            let devices = mac.devices()?;
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0]["id"], 2, "a new place, not the phone's");
        }
        Ok(())
    })
}

/// A late scan must never take the approval for the device the user actually saw.
#[test]
fn approval_belongs_to_the_displayed_device() {
    use serde_json::json;

    Network::start().unwrap().run(|net| {
        let mut main = net.device("main")?;
        let mut phone = net.device("phone")?;
        let mut tablet = net.device("tablet")?;
        main.enroll("Alice")?;
        let first = phone.call(json!({ "cmd": "link_offer", "name": "Phone" }))?;
        let second = tablet.call(json!({ "cmd": "link_offer", "name": "Tablet" }))?;
        assert_eq!(main.call(json!({ "cmd": "link_prepare", "code": first }))?, "Phone");
        assert_eq!(main.call(json!({ "cmd": "link_scan", "code": second }))?, "Tablet");
        main.call(json!({ "cmd": "link_answer", "approve": true }))?;
        main.call(json!({ "cmd": "link_decide", "approve": false }))?;
        eventually(WAIT, "the second request was declined", || {
            let state = tablet.call(json!({ "cmd": "link_state" }))?;
            Ok(state.as_str().unwrap_or_default().starts_with("failed").then_some(()))
        })?;
        eventually(WAIT, "first device connected", || {
            Ok((phone.call(json!({ "cmd": "connection" }))? == "Connected").then_some(()))
        })?;
        assert_eq!(phone.ipk()?, main.ipk()?);
        let list = main.devices()?;
        assert_eq!(list.len(), 2);
        assert_eq!(list[1]["name"], "Phone");
        Ok(())
    })
}
