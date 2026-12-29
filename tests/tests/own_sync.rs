//! What one of the account's devices does shows on the others.

use serde_json::{Value, json};
use tests::{Device, Network, WAIT, arrive_once, eventually};

fn row(d: &mut Device, chat: &str, text: &str) -> anyhow::Result<Option<Value>> {
    Ok(d.texts(chat)?.into_iter().find(|m| m["content"] == text))
}

fn chat(d: &mut Device, chat: &str) -> anyhow::Result<Value> {
    Ok(d.report()?["chats"].as_array().into_iter().flatten().find(|c| c["id"] == chat).cloned().unwrap_or(Value::Null))
}

/// Alice with her phone and laptop, paired with Bob, each side having sent one message.
fn setup(net: &mut Network) -> anyhow::Result<(Device, Device, Device, String, String)> {
    let mut alice = net.device("alice")?;
    let mut laptop = net.device("alice-laptop")?;
    let mut bob = net.device("bob")?;
    alice.enroll("Alice")?;
    bob.enroll("Bob")?;
    let (a, b) = (alice.ipk()?, bob.ipk()?);
    laptop.link_to(&mut alice, "Laptop")?;
    alice.pair(&bob.invite()?)?;
    let to_bob = alice.chat_with(&b)?;
    alice.send(&to_bob, "a1")?;
    arrive_once(&mut bob, &a, &["a1".into()])?;
    let to_alice = bob.find_chat(&a)?.expect("Bob's chat");
    bob.send(&to_alice, "b1")?;
    arrive_once(&mut alice, &b, &["b1".into()])?;
    arrive_once(&mut laptop, &b, &["b1".into()])?;
    Ok((alice, laptop, bob, a, b))
}

#[test]
fn chat_actions_show_on_every_device() {
    Network::start().unwrap().run(|net| {
        let (mut alice, mut laptop, mut bob, a, b) = setup(net)?;
        let phone_chat = alice.find_chat(&b)?.unwrap();
        let laptop_chat = laptop.find_chat(&b)?.unwrap();
        let bob_chat = bob.find_chat(&a)?.unwrap();
        eventually(WAIT, "the laptop has Alice's own message", || row(&mut laptop, &laptop_chat, "a1"))?;

        let a1 = row(&mut alice, &phone_chat, "a1")?.unwrap()["dispatch"].as_str().unwrap().to_owned();
        alice.call(json!({ "cmd": "edit", "conversation": phone_chat, "dispatch": a1, "text": "a1 edited" }))?;
        for (d, c, who) in [(&mut laptop, &laptop_chat, "laptop"), (&mut bob, &bob_chat, "Bob")] {
            eventually(WAIT, &format!("{who} sees the edit"), || {
                Ok(row(d, c, "a1 edited")?.filter(|m| m["edited"] == true).map(|_| ()))
            })?;
        }

        let b1 = row(&mut laptop, &laptop_chat, "b1")?.unwrap()["dispatch"].as_str().unwrap().to_owned();
        laptop.call(json!({ "cmd": "react", "conversation": laptop_chat, "dispatch": b1, "emoji": "👍" }))?;
        for (d, c, who) in [(&mut alice, &phone_chat, "the phone"), (&mut bob, &bob_chat, "Bob")] {
            eventually(WAIT, &format!("{who} sees the laptop's reaction"), || {
                let r = d.call(json!({ "cmd": "reactions", "conversation": c }))?;
                Ok(r.as_array().into_iter().flatten().any(|r| r["emoji"] == "👍" && r["reactor"] == a.as_str()).then_some(()))
            })?;
        }

        bob.send(&bob_chat, "b2")?;
        eventually(WAIT, "b2 unread on the phone", || {
            Ok((alice.call(json!({ "cmd": "unread", "conversation": phone_chat }))?.as_u64() > Some(0)).then_some(()))
        })?;
        eventually(WAIT, "b2 on the laptop", || row(&mut laptop, &laptop_chat, "b2"))?;
        laptop.call(json!({ "cmd": "read_all", "conversation": laptop_chat }))?;
        eventually(WAIT, "read on the laptop clears the phone's unread", || {
            Ok((alice.call(json!({ "cmd": "unread", "conversation": phone_chat }))? == 0).then_some(()))
        })?;

        laptop.call(json!({ "cmd": "pin", "conversation": laptop_chat }))?;
        alice.call(json!({ "cmd": "mute", "conversation": phone_chat }))?;
        eventually(WAIT, "pinned on the phone", || Ok((chat(&mut alice, &phone_chat)?["pinned"] == true).then_some(())))?;
        eventually(WAIT, "muted on the laptop", || Ok((chat(&mut laptop, &laptop_chat)?["muted"] == true).then_some(())))?;

        let gone = |d: &mut Device, c: &str, text: &str| -> anyhow::Result<bool> {
            Ok(row(d, c, text)?.is_none_or(|m| m["deleted"] == true))
        };
        let edited = row(&mut alice, &phone_chat, "a1 edited")?.unwrap()["dispatch"].as_str().unwrap().to_owned();
        alice.call(json!({ "cmd": "delete", "conversation": phone_chat, "dispatch": edited, "everyone": true }))?;
        eventually(WAIT, "deleted for everyone on the laptop", || Ok(gone(&mut laptop, &laptop_chat, "a1 edited")?.then_some(())))?;
        eventually(WAIT, "deleted for everyone at Bob", || Ok(gone(&mut bob, &bob_chat, "a1 edited")?.then_some(())))?;

        laptop.call(json!({ "cmd": "delete", "conversation": laptop_chat, "dispatch": b1, "everyone": false }))?;
        eventually(WAIT, "deleted for me on the phone", || Ok(gone(&mut alice, &phone_chat, "b1")?.then_some(())))?;
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(!gone(&mut bob, &bob_chat, "b1")?, "delete for me reached Bob");

        let nick = format!("nickname:{b}");
        laptop.call(json!({ "cmd": "set_pref", "key": nick, "value": "Bobby" }))?;
        eventually(WAIT, "the nickname on the phone", || {
            Ok((alice.call(json!({ "cmd": "get_pref", "key": nick }))? == "Bobby").then_some(()))
        })?;
        alice.call(json!({ "cmd": "set_pref", "key": "message_requests", "value": "0" }))?;
        eventually(WAIT, "the setting on the laptop", || {
            Ok((laptop.call(json!({ "cmd": "get_pref", "key": "message_requests" }))? == "0").then_some(()))
        })?;
        Ok(())
    })
}

fn group_chat(d: &mut Device, title: &str) -> anyhow::Result<Option<String>> {
    Ok(d.report()?["chats"].as_array().into_iter().flatten().find(|c| c["kind"] == 1 && c["name"] == title).and_then(|c| c["id"].as_str().map(str::to_owned)))
}

fn has_text(d: &mut Device, chat: &str, text: &str) -> anyhow::Result<Option<()>> {
    Ok(row(d, chat, text)?.map(|_| ()))
}

#[test]
fn a_group_reaches_every_device_of_every_member() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        let mut bob = net.device("bob")?;
        let mut tablet = net.device("bob-tablet")?;
        let mut carol = net.device("carol")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        carol.enroll("Carol")?;
        let (a, b, c) = (alice.ipk()?, bob.ipk()?, carol.ipk()?);
        laptop.link_to(&mut alice, "Laptop")?;
        tablet.link_to(&mut bob, "Tablet")?;
        alice.pair(&bob.invite()?)?;
        alice.pair(&carol.invite()?)?;
        eventually(WAIT, "the laptop knows Bob and Carol", || {
            Ok((laptop.find_chat(&b)?.is_some() && laptop.find_chat(&c)?.is_some()).then_some(()))
        })?;

        let made = laptop.call(json!({ "cmd": "create_group", "title": "trip", "members": [b, c] }))?;
        let on_laptop = made.as_str().unwrap().to_owned();
        let mut devices = [("phone", &mut alice), ("Bob", &mut bob), ("tablet", &mut tablet), ("Carol", &mut carol)];
        let mut chats = Vec::new();
        for (who, d) in devices.iter_mut() {
            chats.push(eventually(WAIT, &format!("{who} has the group"), || group_chat(d, "trip"))?);
        }
        let [phone_g, bob_g, tablet_g, carol_g] = <[String; 4]>::try_from(chats).unwrap();

        laptop.send(&on_laptop, "from the laptop")?;
        for (who, d, g) in [("phone", &mut alice, &phone_g), ("Bob", &mut bob, &bob_g), ("tablet", &mut tablet, &tablet_g), ("Carol", &mut carol, &carol_g)] {
            eventually(WAIT, &format!("{who} got the laptop's message"), || has_text(d, g, "from the laptop"))?;
        }
        tablet.send(&tablet_g, "from the tablet")?;
        for (who, d, g) in [("phone", &mut alice, &phone_g), ("laptop", &mut laptop, &on_laptop), ("Bob", &mut bob, &bob_g), ("Carol", &mut carol, &carol_g)] {
            eventually(WAIT, &format!("{who} got the tablet's message"), || has_text(d, g, "from the tablet"))?;
        }

        let removed = alice.call(json!({ "cmd": "remove_member", "conversation": phone_g, "member": c }))?;
        assert_eq!(removed, true, "the phone commits the removal");
        eventually(WAIT, "Carol is out", || Ok((chat(&mut carol, &carol_g)?["am_member"] == false).then_some(())))?;
        eventually(WAIT, "the laptop sees Carol gone", || {
            Ok((!chat(&mut laptop, &on_laptop)?["members"].as_array().into_iter().flatten().any(|m| m == c.as_str())).then_some(()))
        })?;
        bob.send(&bob_g, "after Carol")?;
        eventually(WAIT, "the laptop got Bob's message", || has_text(&mut laptop, &on_laptop, "after Carol"))?;
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(has_text(&mut carol, &carol_g, "after Carol")?.is_none(), "a removed member read the group");

        laptop.call(json!({ "cmd": "leave", "conversation": on_laptop }))?;
        eventually(WAIT, "the phone left too", || Ok((chat(&mut alice, &phone_g)?["am_member"] == false).then_some(())))?;
        eventually(WAIT, "Bob sees Alice gone", || {
            Ok((!chat(&mut bob, &bob_g)?["members"].as_array().into_iter().flatten().any(|m| m == a.as_str())).then_some(()))
        })?;
        tablet.send(&tablet_g, "after Alice")?;
        eventually(WAIT, "Bob's phone got the tablet's message", || has_text(&mut bob, &bob_g, "after Alice"))?;
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(has_text(&mut alice, &phone_g, "after Alice")?.is_none(), "Alice's phone read the group after leaving");
        assert!(has_text(&mut laptop, &on_laptop, "after Alice")?.is_none(), "Alice's laptop read the group after leaving");
        Ok(())
    })
}

fn direct(d: &mut Device, peer: &str) -> anyhow::Result<Option<Value>> {
    Ok(d.report()?["chats"].as_array().into_iter().flatten().find(|c| c["peer"] == peer).cloned())
}

#[test]
fn contacts_reach_every_device() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        let mut bob = net.device("bob")?;
        let mut carol = net.device("carol")?;
        let mut carol_tablet = net.device("carol-tablet")?;
        alice.enroll("Alice")?;
        bob.enroll("Bob")?;
        carol.enroll("Carol")?;
        let (a, b, c) = (alice.ipk()?, bob.ipk()?, carol.ipk()?);
        laptop.link_to(&mut alice, "Laptop")?;
        carol_tablet.link_to(&mut carol, "Tablet")?;

        alice.pair(&bob.invite()?)?;
        let chat = eventually(WAIT, "the laptop has Bob", || direct(&mut laptop, &b))?;
        assert_eq!(chat["request"], false, "the laptop shows the phone's contact as a request");
        eventually(WAIT, "the laptop knows Bob's name", || Ok((direct(&mut laptop, &b)?.unwrap()["name"] == "Bob").then_some(())))?;

        laptop.pair(&carol.invite()?)?;
        let chat = eventually(WAIT, "the phone has Carol", || direct(&mut alice, &c))?;
        assert_eq!(chat["request"], false, "the phone shows the laptop's contact as a request");
        eventually(WAIT, "the phone knows Carol's name", || Ok((direct(&mut alice, &c)?.unwrap()["name"] == "Carol").then_some(())))?;
        eventually(WAIT, "Carol knows Alice's name", || Ok(direct(&mut carol, &a)?.filter(|c| c["name"] == "Alice" && c["request"] == false).map(|_| ())))?;

        eventually(WAIT, "Carol's tablet has Alice as a contact", || {
            Ok(direct(&mut carol_tablet, &a)?.filter(|c| c["name"] == "Alice" && c["request"] == false).map(|_| ()))
        })?;
        let to_alice = carol.find_chat(&a)?.unwrap();
        carol.send(&to_alice, "hi from carol")?;
        arrive_once(&mut alice, &c, &["hi from carol".into()])?;
        arrive_once(&mut laptop, &c, &["hi from carol".into()])?;
        let to_carol = alice.find_chat(&c)?.unwrap();
        alice.send(&to_carol, "hi carol")?;
        arrive_once(&mut carol, &a, &["hi carol".into()])?;
        arrive_once(&mut carol_tablet, &a, &["hi carol".into()])?;
        Ok(())
    })
}

/// The bytes `d` holds for the file named `name` in `chat`, downloading it if it waits.
fn file_bytes(d: &mut Device, chat: &str, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
    for m in d.texts(chat)? {
        let media = d.call(json!({ "cmd": "media", "conversation": chat, "dispatch": m["dispatch"] }))?;
        if media["name"] != name {
            continue;
        }
        if let Some(path) = media["path"].as_str()
            && let Ok(bytes) = std::fs::read(path)
            && bytes.len() as u64 == media["size"].as_u64().unwrap_or(0)
        {
            return Ok(Some(bytes));
        }
        if let Some(id) = media["file_id"].as_str() {
            let _ = d.call(json!({ "cmd": "download", "file_id": id }));
        }
    }
    Ok(None)
}

fn send_file(d: &mut Device, chat: &str, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
    let path = d.dir.join(name);
    std::fs::write(&path, bytes)?;
    let id = d.call(json!({ "cmd": "stage_file", "path": path, "name": name, "mime": "application/octet-stream" }))?;
    eventually(WAIT, "the file staged", || {
        let staged = d.call(json!({ "cmd": "staged" }))?;
        let item = staged.as_array().into_iter().flatten().find(|s| s["id"] == id).cloned();
        anyhow::ensure!(item.as_ref().is_none_or(|s| s["state"] != 2), "staging failed: {item:?}");
        Ok(item.filter(|s| s["state"] == 1).map(|_| ()))
    })?;
    d.call(json!({ "cmd": "send_staged", "conversation": chat, "ids": [id] }))?;
    Ok(())
}

#[test]
fn files_reach_every_device() {
    Network::start().unwrap().run(|net| {
        let (mut alice, mut laptop, mut bob, a, b) = setup(net)?;
        let phone_chat = alice.find_chat(&b)?.unwrap();
        let laptop_chat = laptop.find_chat(&b)?.unwrap();
        let bob_chat = bob.find_chat(&a)?.unwrap();
        let doc: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();

        send_file(&mut bob, &bob_chat, "from-bob.bin", &doc)?;
        for (who, d, c) in [("the phone", &mut alice, &phone_chat), ("the laptop", &mut laptop, &laptop_chat)] {
            let got = eventually(std::time::Duration::from_secs(60), &format!("{who} has Bob's file"), || file_bytes(d, c, "from-bob.bin"))?;
            assert!(got == doc, "{who} got different bytes");
        }

        let notes: Vec<u8> = doc.iter().rev().copied().collect();
        send_file(&mut laptop, &laptop_chat, "from-laptop.bin", &notes)?;
        for (who, d, c) in [("the phone", &mut alice, &phone_chat), ("Bob", &mut bob, &bob_chat)] {
            let got = eventually(std::time::Duration::from_secs(60), &format!("{who} has the laptop's file"), || file_bytes(d, c, "from-laptop.bin"))?;
            assert!(got == notes, "{who} got different bytes");
        }
        Ok(())
    })
}

/// A stranger's request shows on every device; accepting or blocking it on one device holds on all.
#[test]
fn requests_and_blocks_reach_every_device() {
    Network::start().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        let mut carol = net.device("carol")?;
        let mut dave = net.device("dave")?;
        alice.enroll("Alice")?;
        carol.enroll("Carol")?;
        dave.enroll("Dave")?;
        let (a, c, d) = (alice.ipk()?, carol.ipk()?, dave.ipk()?);
        laptop.link_to(&mut alice, "Laptop")?;

        let carol_chat = carol.chat_with(&a)?;
        carol.send(&carol_chat, "hi, it's carol")?;
        for (dev, who) in [(&mut alice, "the phone"), (&mut laptop, "the laptop")] {
            eventually(WAIT, &format!("{who} has Carol's request"), || {
                let Some(chat) = direct(dev, &c)? else { return Ok(None) };
                let id = chat["id"].as_str().unwrap_or_default().to_owned();
                Ok((chat["request"] == true && has_text(dev, &id, "hi, it's carol")?.is_some()).then_some(()))
            })?;
        }

        alice.call(json!({ "cmd": "block_request", "peer": c }))?;
        eventually(WAIT, "the laptop drops Carol's request", || Ok(direct(&mut laptop, &c)?.is_none().then_some(())))?;
        eventually(WAIT, "the laptop lists Carol as blocked", || {
            let blocked = laptop.call(json!({ "cmd": "blocked" }))?;
            Ok(blocked.as_array().into_iter().flatten().any(|b| b == c.as_str()).then_some(()))
        })?;
        // Carol is told it was declined, not that she was blocked, and can't keep sending.
        eventually(WAIT, "Carol sees the request declined", || {
            let rows = carol.call(json!({ "cmd": "messages", "conversation": carol_chat }))?;
            Ok(rows.as_array().into_iter().flatten().any(|m| m["system"] == 8 && m["outgoing"] == false).then_some(()))
        })?;
        carol.send(&carol_chat, "anyone?")?;
        eventually(WAIT, "Carol's next message fails", || {
            Ok(row(&mut carol, &carol_chat, "anyone?")?.filter(|m| m["status"] == 2).map(|_| ()))
        })?;
        // A fresh request after the block, so each device must refuse it itself.
        carol.call(json!({ "cmd": "forget", "peer": a }))?;
        let carol_chat = carol.chat_with(&a)?;
        carol.send(&carol_chat, "still carol")?;

        let dave_chat = dave.chat_with(&a)?;
        dave.send(&dave_chat, "hi, it's dave")?;
        eventually(WAIT, "the phone has Dave's request", || Ok(direct(&mut alice, &d)?.filter(|x| x["request"] == true).map(|_| ())))?;
        eventually(WAIT, "the laptop has Dave's request", || Ok(direct(&mut laptop, &d)?.filter(|x| x["request"] == true).map(|_| ())))?;
        laptop.call(json!({ "cmd": "accept_request", "peer": d }))?;
        eventually(WAIT, "the phone shows Dave as a contact", || Ok(direct(&mut alice, &d)?.filter(|x| x["request"] == false).map(|_| ())))?;
        let to_dave = alice.find_chat(&d)?.unwrap();
        alice.send(&to_dave, "hi dave")?;
        arrive_once(&mut dave, &a, &["hi dave".into()])?;

        for (dev, who) in [(&mut alice, "the phone"), (&mut laptop, "the laptop")] {
            assert!(direct(dev, &c)?.is_none(), "{who} let a blocked person back in");
        }
        // A contact can be blocked too, and is gone from both.
        alice.call(json!({ "cmd": "block_request", "peer": d }))?;
        eventually(WAIT, "the laptop drops Dave", || Ok(direct(&mut laptop, &d)?.is_none().then_some(())))?;
        dave.send(&dave_chat, "still dave")?;
        std::thread::sleep(std::time::Duration::from_secs(5));
        for (dev, who) in [(&mut alice, "the phone"), (&mut laptop, "the laptop")] {
            assert!(direct(dev, &d)?.is_none(), "{who} let a blocked contact back in");
        }
        laptop.call(json!({ "cmd": "unblock", "peer": d }))?;
        laptop.call(json!({ "cmd": "unblock", "peer": c }))?;
        eventually(WAIT, "the phone unblocks Carol", || {
            let blocked = alice.call(json!({ "cmd": "blocked" }))?;
            Ok(blocked.as_array().is_some_and(|b| b.is_empty()).then_some(()))
        })?;
        Ok(())
    })
}

/// A sticker pack made on one device is on the others, and removing it anywhere removes it everywhere.
#[test]
fn sticker_packs_reach_every_device() {
    Network::start().unwrap().with_store().unwrap().run(|net| {
        let mut alice = net.device("alice")?;
        let mut laptop = net.device("alice-laptop")?;
        alice.enroll("Alice")?;
        laptop.link_to(&mut alice, "Laptop")?;
        let pack = alice.call(json!({ "cmd": "create_sticker_pack", "name": "Cats" }))?.as_str().unwrap().to_owned();
        let has = |d: &mut Device| -> anyhow::Result<bool> {
            let packs = d.call(json!({ "cmd": "sticker_packs" }))?;
            Ok(packs.as_array().into_iter().flatten().any(|p| p["pack"] == pack.as_str() && p["name"] == "Cats" && p["stickers"] == 1))
        };
        eventually(WAIT, "the laptop has the pack", || Ok(has(&mut laptop)?.then_some(())))?;
        laptop.call(json!({ "cmd": "remove_sticker_pack", "pack": pack }))?;
        eventually(WAIT, "the phone drops the pack", || Ok((!has(&mut alice)?).then_some(())))?;
        Ok(())
    })
}

/// A device that was off catches up on messages and on what the other devices did meanwhile.
#[test]
fn an_offline_device_catches_up() {
    Network::start().unwrap().run(|net| {
        let (mut alice, mut laptop, mut bob, a, b) = setup(net)?;
        let phone_chat = alice.find_chat(&b)?.unwrap();
        let laptop_chat = laptop.find_chat(&b)?.unwrap();
        let bob_chat = bob.find_chat(&a)?.unwrap();
        let nickname = format!("nickname:{b}");

        laptop.stop()?;
        bob.send(&bob_chat, "b2")?;
        bob.send(&bob_chat, "b3")?;
        arrive_once(&mut alice, &b, &["b1".into(), "b2".into(), "b3".into()])?;
        alice.call(json!({ "cmd": "pin", "conversation": phone_chat }))?;
        alice.call(json!({ "cmd": "mute", "conversation": phone_chat }))?;
        alice.call(json!({ "cmd": "read_all", "conversation": phone_chat }))?;
        alice.call(json!({ "cmd": "set_pref", "key": nickname, "value": "Bobby" }))?;
        alice.send(&phone_chat, "a2")?;

        laptop.start()?;
        arrive_once(&mut laptop, &b, &["b1".into(), "b2".into(), "b3".into()])?;
        eventually(WAIT, "the laptop has the phone's message", || has_text(&mut laptop, &laptop_chat, "a2"))?;
        eventually(WAIT, "the laptop has the pin, mute, read mark and nickname", || {
            let c = chat(&mut laptop, &laptop_chat)?;
            let unread = laptop.call(json!({ "cmd": "unread", "conversation": laptop_chat }))?;
            let nick = laptop.call(json!({ "cmd": "get_pref", "key": nickname }))?;
            Ok((c["pinned"] == true && c["muted"] == true && unread == 0 && nick == "Bobby").then_some(()))
        })?;

        alice.stop()?;
        laptop.call(json!({ "cmd": "pin", "conversation": laptop_chat, "on": false }))?;
        laptop.send(&laptop_chat, "a3")?;
        arrive_once(&mut bob, &a, &["a1".into(), "a2".into(), "a3".into()])?;
        alice.start()?;
        eventually(WAIT, "the phone has the laptop's message", || has_text(&mut alice, &phone_chat, "a3"))?;
        eventually(WAIT, "the phone has the unpin", || Ok((chat(&mut alice, &phone_chat)?["pinned"] == false).then_some(())))?;
        Ok(())
    })
}

fn saved(d: &mut Device) -> anyhow::Result<String> {
    Ok(d.call(json!({ "cmd": "saved" }))?.as_str().unwrap_or_default().to_owned())
}

/// Every text in `texts` shows exactly once in `d`'s Saved Messages.
fn saved_once(d: &mut Device, who: &str, texts: &[String]) -> anyhow::Result<()> {
    let chat = saved(d)?;
    eventually(WAIT, &format!("{who} has every Saved Messages post"), || {
        let rows = d.texts(&chat)?;
        for t in texts {
            let n = rows.iter().filter(|m| m["content"] == t.as_str()).count();
            assert!(n <= 1, "{who} shows {t} {n} times");
            if n == 0 {
                return Ok(None);
            }
        }
        Ok(Some(()))
    })
}

fn three_devices(net: &mut Network) -> anyhow::Result<(Device, Device, Device)> {
    let mut phone = net.device("alice")?;
    let mut laptop = net.device("alice-laptop")?;
    let mut tablet = net.device("alice-tablet")?;
    phone.enroll("Alice")?;
    laptop.link_to(&mut phone, "Laptop")?;
    tablet.link_to(&mut phone, "Tablet")?;
    Ok((phone, laptop, tablet))
}

fn post(d: &mut Device, texts: &[String]) -> anyhow::Result<()> {
    let chat = saved(d)?;
    texts.iter().try_for_each(|t| d.send(&chat, t))
}

fn posts(prefix: &str) -> Vec<String> {
    (1..=5).map(|i| format!("{prefix} {i}")).collect()
}

/// All three devices write at once, to Saved Messages and to one group: everything lands once,
/// everywhere.
#[test]
fn devices_writing_at_once_agree() {
    Network::start().unwrap().run(|net| {
        let (mut phone, mut laptop, mut tablet) = three_devices(net)?;
        let mut bob = net.device("bob")?;
        let mut carol = net.device("carol")?;
        let mut dave = net.device("dave")?;
        bob.enroll("Bob")?;
        carol.enroll("Carol")?;
        dave.enroll("Dave")?;
        let (b, c, d) = (bob.ipk()?, carol.ipk()?, dave.ipk()?);
        for invite in [bob.invite()?, carol.invite()?, dave.invite()?] {
            phone.pair(&invite)?;
        }
        eventually(WAIT, "the laptop knows Carol and Dave", || {
            Ok((laptop.find_chat(&c)?.is_some() && laptop.find_chat(&d)?.is_some()).then_some(()))
        })?;
        let group = phone.call(json!({ "cmd": "create_group", "title": "trip", "members": [b] }))?.as_str().unwrap().to_owned();
        let on_laptop = eventually(WAIT, "the laptop has the group", || group_chat(&mut laptop, "trip"))?;

        let (p, l, t) = (posts("phone"), posts("laptop"), posts("tablet"));
        std::thread::scope(|s| {
            let a = s.spawn(|| -> anyhow::Result<()> {
                post(&mut phone, &p)?;
                phone.call(json!({ "cmd": "add_members", "conversation": group, "members": [c] }))?;
                Ok(())
            });
            let b = s.spawn(|| -> anyhow::Result<()> {
                post(&mut laptop, &l)?;
                laptop.call(json!({ "cmd": "add_members", "conversation": on_laptop, "members": [d] }))?;
                Ok(())
            });
            let t = s.spawn(|| post(&mut tablet, &t));
            [a.join().unwrap(), b.join().unwrap(), t.join().unwrap()].into_iter().collect::<anyhow::Result<()>>()
        })?;

        let all: Vec<String> = [p, l, t].concat();
        for (d, who) in [(&mut phone, "the phone"), (&mut laptop, "the laptop"), (&mut tablet, "the tablet")] {
            saved_once(d, who, &all)?;
        }
        let tablet_g = eventually(WAIT, "the tablet has the group", || group_chat(&mut tablet, "trip"))?;
        for (dev, g, who) in [(&mut phone, &group, "the phone"), (&mut laptop, &on_laptop, "the laptop"), (&mut tablet, &tablet_g, "the tablet")] {
            eventually(WAIT, &format!("{who} has Carol and Dave in the group"), || {
                let members = chat(dev, g)?["members"].clone();
                let has = |m: &str| members.as_array().into_iter().flatten().any(|x| x == m);
                Ok((has(&c) && has(&d)).then_some(()))
            })?;
        }
        let carol_g = eventually(WAIT, "Carol has the group", || group_chat(&mut carol, "trip"))?;
        let dave_g = eventually(WAIT, "Dave has the group", || group_chat(&mut dave, "trip"))?;
        tablet.send(&tablet_g, "welcome both")?;
        eventually(WAIT, "Carol got the tablet's message", || has_text(&mut carol, &carol_g, "welcome both"))?;
        eventually(WAIT, "Dave got the tablet's message", || has_text(&mut dave, &dave_g, "welcome both"))?;
        Ok(())
    })
}

fn remove(main: &mut Device, name: &str) -> anyhow::Result<()> {
    let id = main.devices()?.into_iter().find(|d| d["name"] == name).expect("the device")["id"].clone();
    main.call(json!({ "cmd": "remove_device", "id": id }))?;
    Ok(())
}

/// The tablet keeps posting while main removes the laptop: the phone gets every post, and the
/// phone and tablet keep talking on the new sync key.
#[test]
fn a_removal_mid_sync_loses_nothing() {
    Network::start().unwrap().run(|net| {
        let (mut phone, mut laptop, mut tablet) = three_devices(net)?;
        let (before, after) = (posts("before"), posts("after"));
        std::thread::scope(|s| {
            let t = s.spawn(|| -> anyhow::Result<()> {
                post(&mut tablet, &before)?;
                std::thread::sleep(std::time::Duration::from_millis(300));
                post(&mut tablet, &after)
            });
            let r = remove(&mut phone, "Laptop");
            t.join().unwrap().and(r)
        })?;
        eventually(WAIT, "the laptop knows it was removed", || Ok((laptop.call(json!({ "cmd": "removed" }))? == true).then_some(())))?;
        let all: Vec<String> = [before, after].concat();
        saved_once(&mut phone, "the phone", &all)?;
        let late = posts("late");
        post(&mut tablet, &late)?;
        saved_once(&mut phone, "the phone", &late)?;
        post(&mut phone, &posts("reply"))?;
        saved_once(&mut tablet, "the tablet", &posts("reply"))?;
        Ok(())
    })
}

/// The tablet is closed while main removes the laptop and moves to a new sync key. Back, it gets
/// the key and what was posted meanwhile, and its own posts reach the phone.
#[test]
fn a_device_offline_past_a_new_key_catches_up() {
    Network::start().unwrap().run(|net| {
        let (mut phone, mut laptop, mut tablet) = three_devices(net)?;
        let warm = posts("warm");
        post(&mut phone, &warm)?;
        saved_once(&mut tablet, "the tablet", &warm)?;
        tablet.stop()?;
        remove(&mut phone, "Laptop")?;
        eventually(WAIT, "the laptop knows it was removed", || Ok((laptop.call(json!({ "cmd": "removed" }))? == true).then_some(())))?;
        let meanwhile = posts("meanwhile");
        post(&mut phone, &meanwhile)?;
        tablet.start()?;
        saved_once(&mut tablet, "the tablet", &meanwhile)?;
        let back = posts("back");
        post(&mut tablet, &back)?;
        saved_once(&mut phone, "the phone", &back)?;
        Ok(())
    })
}

fn person(d: &mut Device, ipk: &str) -> anyhow::Result<Value> {
    d.call(json!({ "cmd": "person", "ipk": ipk }))
}

#[test]
fn any_device_edits_the_profile_and_contacts_see_it() {
    Network::start().unwrap().run(|net| {
        let (mut alice, mut laptop, mut bob, a, _) = setup(net)?;
        laptop.call(json!({ "cmd": "set_profile", "name": "Alice L", "bio": "from the laptop" }))?;
        for (who, d) in [("the phone", &mut alice), ("Bob", &mut bob)] {
            eventually(WAIT, &format!("{who} sees the laptop's profile"), || {
                let p = person(d, &a)?;
                Ok((p["name"] == "Alice L" && p["bio"] == "from the laptop").then_some(()))
            })?;
        }
        alice.call(json!({ "cmd": "set_profile", "name": "Alice", "bio": "from the phone" }))?;
        for (who, d) in [("the laptop", &mut laptop), ("Bob", &mut bob)] {
            eventually(WAIT, &format!("{who} sees the phone's profile"), || {
                let p = person(d, &a)?;
                Ok((p["name"] == "Alice" && p["bio"] == "from the phone").then_some(()))
            })?;
        }
        Ok(())
    })
}


/// A locked or hidden chat reaches the other device with its code and keeps the same history.
#[test]
fn locked_and_hidden_chats_sync() {
    Network::start().unwrap().run(|net| {
        let (mut alice, mut laptop, mut bob, a, b) = setup(net)?;
        let phone_chat = alice.find_chat(&b)?.unwrap();
        let laptop_chat = laptop.find_chat(&b)?.unwrap();
        let bob_chat = bob.find_chat(&a)?.unwrap();
        bob.send(&bob_chat, "secret note")?;
        eventually(WAIT, "the note on the phone", || row(&mut alice, &phone_chat, "secret note"))?;
        eventually(WAIT, "the note on the laptop", || row(&mut laptop, &laptop_chat, "secret note"))?;

        alice.call(json!({ "cmd": "lock", "conversation": phone_chat, "code": "246813" }))?;
        eventually(WAIT, "the laptop locks with it", || {
            Ok((chat(&mut laptop, &laptop_chat)?["locked"] == true).then_some(()))
        })?;
        assert_eq!(
            laptop.call(json!({ "cmd": "unlock", "code": "246813" }))?.as_str(),
            Some(laptop_chat.as_str())
        );
        assert!(row(&mut laptop, &laptop_chat, "secret note")?.is_some());

        assert_eq!(
            alice.call(json!({ "cmd": "unlock", "code": "246813" }))?.as_str(),
            Some(phone_chat.as_str())
        );
        let tag = alice.call(json!({ "cmd": "hide", "conversation": phone_chat }))?;
        assert!(tag["code"].as_str().is_some_and(|c| c.len() == 2));
        eventually(WAIT, "the laptop hides it too", || {
            Ok((chat(&mut laptop, &laptop_chat)?["hidden"] == true).then_some(()))
        })?;
        laptop.call(json!({ "cmd": "lock_all" }))?;
        eventually(WAIT, "the laptop conceals it", || {
            Ok(direct(&mut laptop, &b)?.is_none().then_some(()))
        })?;
        assert_eq!(
            laptop.call(json!({ "cmd": "unlock", "code": "246813" }))?.as_str(),
            Some(laptop_chat.as_str())
        );
        let hidden = chat(&mut laptop, &laptop_chat)?;
        assert_eq!((hidden["locked"].as_bool(), hidden["hidden"].as_bool()), (Some(true), Some(true)));
        assert!(row(&mut laptop, &laptop_chat, "secret note")?.is_some());

        laptop.call(json!({ "cmd": "unhide", "conversation": laptop_chat }))?;
        eventually(WAIT, "the phone shows it unhidden", || {
            let c = chat(&mut alice, &phone_chat)?;
            Ok((c["locked"] == true && c["hidden"] == false).then_some(()))
        })?;
        laptop.call(json!({ "cmd": "remove_lock", "conversation": laptop_chat }))?;
        eventually(WAIT, "the phone lock goes too", || {
            Ok((chat(&mut alice, &phone_chat)?["locked"] == false).then_some(()))
        })?;
        assert!(row(&mut alice, &phone_chat, "secret note")?.is_some());
        Ok(())
    })
}
