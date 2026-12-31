use super::*;

#[tokio::test]
async fn a_failed_sync_write_rolls_back_the_preference() {
    let scope = crate::test_support::ScopedCore::new();
    scope.core.db.messages().lock().execute_batch(
        "CREATE TEMP TRIGGER refuse_sync BEFORE INSERT ON sync_state BEGIN SELECT RAISE(ABORT, 'full'); END;",
    ).unwrap();
    let key = "profile-sharing:1";
    let result = write_with(1, Collection::Settings, key.as_bytes().to_vec(), Some(vec![1]), |conn| {
        app_prefs::set_tx(conn, key, "1")
    });
    assert!(result.is_err());
    assert_eq!(app_prefs::get(key), None);
}

fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE sync_state (collection INTEGER NOT NULL, key BLOB NOT NULL, value BLOB NOT NULL,
            deleted INTEGER NOT NULL, hlc INTEGER NOT NULL, origin INTEGER NOT NULL,
            PRIMARY KEY (collection, key)) WITHOUT ROWID;
         CREATE TABLE app_prefs (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .unwrap();
    conn
}

fn e(c: Collection, key: &str, value: &[u8], deleted: bool, hlc: u64, origin: DeviceId) -> Entry {
    Entry { collection: c, key: key.as_bytes().to_vec(), value: value.to_vec(), deleted, hlc, origin }
}

fn state(conn: &Connection) -> Vec<Entry> {
    let mut all: Vec<Entry> = ALL.iter().flat_map(|c| entries(conn, *c).unwrap()).collect();
    all.sort_by(|a, b| (a.collection, &a.key).cmp(&(b.collection, &b.key)));
    all
}

/// Every rule is a function of the entries, so any arrival order ends in the same state.
#[test]
fn merges_commute_and_follow_each_rule() {
    use Collection::*;
    let now = now_ms();
    let set = [
        // Last writer wins, ties broken by origin.
        e(Settings, "receipts", b"\x01", false, 10, 1),
        e(Settings, "receipts", b"\x00", false, 10, 2),
        // The later read mark wins whatever its stamp.
        e(ChatState, "read:a", b"\x00\x00\x00\x09", false, 50, 1),
        e(ChatState, "read:a", b"\x00\x00\x00\x05", false, 90, 2),
        // On an equal clock a block beats an unblock, even from a lower origin.
        e(Contacts, "blocked:bob", b"Bob", false, 20, 1),
        e(Contacts, "blocked:bob", b"", true, 20, 2),
        // A later unblock still wins: the block only breaks a tie.
        e(Contacts, "blocked:carol", b"Carol", false, 20, 2),
        e(Contacts, "blocked:carol", b"", true, 21, 1),
        // Delete-for-me outlives a later tombstone.
        e(Deleted, "m1", b"", false, 5, 1),
        e(Deleted, "m1", b"", true, 99, 2),
        // accepted > declined > pending, before the clock.
        e(Requests, "r1", &[2], false, 1, 1),
        e(Requests, "r1", &[1], false, 9, 2),
        e(Requests, "r1", &[0], false, 99, 3),
    ];
    let mut want = None;
    for seed in 0..24u64 {
        let mut order: Vec<_> = set.to_vec();
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        for i in (1..order.len()).rev() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            order.swap(i, (x % (i as u64 + 1)) as usize);
        }
        let conn = db();
        for entry in &order {
            merge(&conn, entry).unwrap();
            merge(&conn, entry).unwrap();
        }
        let got = state(&conn);
        let tops: Vec<_> = ALL.iter().map(|c| top(&buckets(&conn, *c, now).unwrap())).collect();
        match &want {
            None => want = Some((got, tops)),
            Some(w) => assert_eq!(&(got, tops), w, "order from seed {seed}"),
        }
    }
    let (got, _) = want.unwrap();
    let value = |c: Collection, k: &str| got.iter().find(|x| x.collection == c && x.key == k.as_bytes()).unwrap();
    assert_eq!(value(Settings, "receipts").value, b"\x00");
    assert_eq!(value(ChatState, "read:a").value, b"\x00\x00\x00\x09");
    assert!(!value(Contacts, "blocked:bob").deleted);
    assert!(value(Contacts, "blocked:carol").deleted);
    assert!(!value(Deleted, "m1").deleted);
    assert_eq!(value(Requests, "r1").value, [2]);
}

/// Two devices that each missed the other's writes agree after one bucket exchange each way.
#[test]
fn a_bucket_exchange_converges_both_ways() {
    let now = now_ms();
    let (a, b) = (db(), db());
    for i in 0..600u64 {
        let key = format!("k{i}");
        let entry = e(Collection::Contacts, &key, &[1], false, i + 1, 1);
        match i % 3 {
            0 => merge(&a, &entry).unwrap(),
            1 => merge(&b, &entry).unwrap(),
            _ => {
                merge(&a, &entry).unwrap();
                merge(&b, &Entry { hlc: i + 2, value: vec![0], origin: 2, ..entry }).unwrap()
            },
        };
    }
    let c = Collection::Contacts;
    assert_ne!(top(&buckets(&a, c, now).unwrap()), top(&buckets(&b, c, now).unwrap()));
    let (da, db_) = (buckets(&a, c, now).unwrap(), buckets(&b, c, now).unwrap());
    let differ: Vec<u8> = (0..=255u8).filter(|x| da[usize::from(*x)] != db_[usize::from(*x)]).collect();
    let from_a = in_buckets(&a, c, &differ, now).unwrap();
    let from_b = in_buckets(&b, c, &differ, now).unwrap();
    from_a.iter().for_each(|x| { merge(&b, x).unwrap(); });
    from_b.iter().for_each(|x| { merge(&a, x).unwrap(); });
    assert_eq!(state(&a), state(&b));
    assert_eq!(buckets(&a, c, now).unwrap(), buckets(&b, c, now).unwrap());
}

/// Stamps don't enter digests, expired tombstones neither; a stamp a day ahead is refused.
#[test]
fn digests_skip_stamps_and_expired_tombstones_and_far_clocks_are_refused() {
    let now = now_ms();
    let (a, b) = (db(), db());
    merge(&a, &e(Collection::Settings, "x", b"v", false, 5, 1)).unwrap();
    merge(&b, &e(Collection::Settings, "x", b"v", false, 7, 2)).unwrap();
    merge(&a, &e(Collection::Settings, "gone", b"", true, now - HORIZON_MS - 1, 1)).unwrap();
    assert_eq!(buckets(&a, Collection::Settings, now).unwrap(), buckets(&b, Collection::Settings, now).unwrap());

    let ahead = e(Collection::Settings, "x", b"w", false, now + DAY_MS + 60_000, 3);
    assert!(!accept(&a, &ahead, now).unwrap());
    let near = Entry { hlc: now + 60_000, ..ahead };
    assert!(accept(&a, &near, now).unwrap());
    assert!(next_hlc(&a).unwrap() > near.hlc, "our clock moves past the highest stamp seen");
}

fn exchange(to: &Connection, me: DeviceId, msg: SyncMsg, now: u64) -> Vec<SyncMsg> {
    handle(to, me, msg, now).unwrap().0.into_iter().map(|(msg, _)| msg).collect()
}

/// A device back after the horizon sends nothing first and takes the peer's state, so a
/// deletion the peer already let expire doesn't come back.
#[test]
fn a_stale_device_takes_state_without_bringing_deletions_back() {
    let now = now_ms();
    let c = Collection::Settings;
    let (a, stale) = (db(), db());
    app_prefs::set_tx(&a, MATCHED, &now.to_string()).unwrap();
    app_prefs::set_tx(&stale, MATCHED, &(now - HORIZON_MS - DAY_MS).to_string()).unwrap();
    // `a` deleted "x" long ago and the tombstone is gone; `stale` still holds it live.
    merge(&stale, &e(c, "x", b"old", false, 1, 7)).unwrap();
    merge(&a, &e(c, "y", b"new", false, now - 1000, 1)).unwrap();

    let digests = buckets(&a, c, now).unwrap();
    let ask = exchange(&stale, 7, SyncMsg::Buckets { from: 1, to: 7, collection: c, digests }, now);
    let [SyncMsg::Entries { entries, reply: true, .. }] = ask.as_slice() else { panic!("expected a request") };
    assert!(entries.is_empty(), "a stale device sends nothing first");
    let answer = exchange(&a, 1, ask.into_iter().next().unwrap(), now);
    exchange(&stale, 7, answer.into_iter().next().unwrap(), now);
    assert_eq!(state(&a), state(&stale));
    assert!(load(&a, c, b"x").unwrap().is_none());
    TAKEN.lock().retain(|t| !(t.from == 1 && t.collection == c));
    LATEST.lock().retain(|(f, col, _, _)| !(*f == 1 && *col == c));
}

/// A replacement spread over chunks deletes only what no chunk carried, and only at the end.
#[test]
fn a_chunked_replacement_drops_only_what_no_chunk_carried() {
    let now = now_ms();
    let c = Collection::Settings;
    let stale = db();
    app_prefs::set_tx(&stale, MATCHED, &(now - HORIZON_MS - DAY_MS).to_string()).unwrap();
    for k in ["keep", "drop"] {
        merge(&stale, &e(c, k, b"old", false, 1, 8)).unwrap();
    }
    let all: Vec<u8> = (0..=255).collect();
    let chunk = |entries, last| SyncMsg::Entries { from: 2, to: 8, collection: c, buckets: all.clone(), entries, reply: true, last };
    assert!(exchange(&stale, 8, chunk(vec![e(c, "other", b"v", false, 5, 2)], false), now).is_empty(),
        "only the last chunk asks for a reply");
    assert!(load(&stale, c, b"keep").unwrap().is_some() && load(&stale, c, b"drop").unwrap().is_some());
    let replies = exchange(&stale, 8, chunk(vec![e(c, "keep", b"v", false, 5, 2)], true), now);
    assert_eq!(replies.len(), 1);
    let keys: Vec<Vec<u8>> = state(&stale).into_iter().map(|x| x.key).collect();
    assert_eq!(keys, [b"keep".to_vec(), b"other".to_vec()]);
    TAKEN.lock().retain(|t| !(t.from == 2 && t.collection == c));
    LATEST.lock().retain(|(f, col, _, _)| !(*f == 2 && *col == c));
}

/// Replacement chunks carry their own id: an interleaved digest keeps earlier chunks, and an
/// abandoned replacement cannot protect its keys from the next one.
#[test]
fn a_replacement_keeps_its_chunks_and_drops_abandoned_taken_keys() {
    const FROM: DeviceId = 0x51A7_E001;
    const ME: DeviceId = 0x51A7_E002;
    let now = now_ms();
    let c = Collection::Settings;
    let stale = db();
    app_prefs::set_tx(&stale, MATCHED, &(now - HORIZON_MS - DAY_MS).to_string()).unwrap();
    for k in ["a", "b", "c"] {
        merge(&stale, &e(c, k, b"old", false, 1, 8)).unwrap();
    }
    let all: Vec<u8> = (0..=255).collect();
    let chunk = |stamp: u64, id: [u8; 8], index: u32, total: u32, entries: Vec<Entry>, last: bool| {
        let mut entries = entries;
        entries.push(chunk_marker(c, id, index, total, FROM, stamp));
        SyncMsg::Entries {
            from: FROM,
            to: ME,
            collection: c,
            buckets: all.clone(),
            entries,
            reply: false,
            last,
        }
    };
    let ab = [e(c, "a", b"new", false, 2, FROM), e(c, "b", b"new", false, 2, FROM)];
    assert!(exchange(&stale, ME, chunk(10, [1; 8], 0, 2, vec![ab[0].clone()], false), now).is_empty());
    assert!(!exchange(&stale, ME, SyncMsg::Digests { from: FROM, tops: vec![(c, [9; 32])] }, now).is_empty());
    assert!(exchange(&stale, ME, chunk(10, [1; 8], 1, 2, vec![ab[1].clone()], true), now).is_empty());
    let keys: Vec<Vec<u8>> = state(&stale).into_iter().map(|x| x.key).collect();
    assert_eq!(keys, [b"a".to_vec(), b"b".to_vec()]);

    exchange(&stale, ME, chunk(20, [2; 8], 0, 2, vec![e(c, "d", b"gone", false, 3, FROM)], false), now);
    let next = vec![ab[0].clone(), ab[1].clone(), e(c, "e", b"next", false, 4, FROM)];
    exchange(&stale, ME, chunk(30, [3; 8], 0, 1, next, true), now);
    let keys: Vec<Vec<u8>> = state(&stale).into_iter().map(|x| x.key).collect();
    assert_eq!(keys, [b"a".to_vec(), b"b".to_vec(), b"e".to_vec()]);

    // A newer replacement wins even when an older one finishes later.
    exchange(&stale, ME, chunk(50, [5; 8], 0, 1, vec![ab[0].clone()], true), now);
    exchange(&stale, ME, chunk(40, [4; 8], 0, 1, vec![e(c, "z", b"old", false, 5, FROM)], true), now);
    let keys: Vec<Vec<u8>> = state(&stale).into_iter().map(|x| x.key).collect();
    assert_eq!(keys, [b"a".to_vec()]);
    TAKEN.lock().retain(|t| t.from != FROM || t.collection != c);
    LATEST.lock().retain(|(f, col, _, _)| *f != FROM || *col != c);
}


/// A replacement replies only once every chunk arrived, even when the last chunk was first.
#[test]
fn a_replacement_replies_after_out_of_order_chunks_are_whole() {
    const FROM: DeviceId = 0x51A7_E101;
    const ME: DeviceId = 0x51A7_E102;
    let now = now_ms();
    let c = Collection::Settings;
    let stale = db();
    app_prefs::set_tx(&stale, MATCHED, &(now - HORIZON_MS - DAY_MS).to_string()).unwrap();
    for k in ["a", "b"] {
        merge(&stale, &e(c, k, b"old", false, 1, 8)).unwrap();
    }
    let all: Vec<u8> = (0..=255).collect();
    let chunk = |index: u32, total: u32, entries: Vec<Entry>, reply: bool, last: bool| {
        let mut entries = entries;
        entries.push(chunk_marker(c, [7; 8], index, total, FROM, 10));
        exchange(&stale, ME, SyncMsg::Entries {
            from: FROM,
            to: ME,
            collection: c,
            buckets: all.clone(),
            entries,
            reply,
            last,
        }, now)
    };
    assert!(chunk(1, 2, vec![e(c, "b", b"new", false, 2, FROM)], true, true).is_empty());
    let replies = chunk(0, 2, vec![e(c, "a", b"new", false, 2, FROM)], false, false);
    assert!(matches!(replies.as_slice(), [SyncMsg::Entries { entries, .. }] if entries.len() == 2));
    TAKEN.lock().retain(|t| t.from != FROM || t.collection != c);
    LATEST.lock().retain(|(f, col, _, _)| *f != FROM || *col != c);
}

/// A delete-for-me made elsewhere refuses the message even if this chat never held it.
#[tokio::test]
async fn a_message_deleted_elsewhere_is_refused_when_it_arrives() {
    let _scope = crate::test_support::ScopedCore::new();
    let peer = [5; 32];
    let conversation = Conversation::for_peer(&peer).unwrap();
    let conn = core().db.messages().lock();
    let key = [peer.as_slice(), &[7; 16]].concat();
    store(&conn, &Entry { key, value: peer.to_vec(), ..e(Collection::Deleted, "", b"", false, 1, 1) }).unwrap();
    assert!(deleted::refused(&conn, &conversation, &[7; 16]).unwrap());
    assert!(!deleted::refused(&conn, &conversation, &[8; 16]).unwrap());
    assert!(crate::chats::message::Message::save_incoming_tx(&conn, conversation, peer, &[7; 16], "hi", 1, None)
        .unwrap()
        .is_none());
}

/// A read mark from another device reads what arrived through its message, here in arrival
/// order whatever the stamps say, and waits for that message if it hasn't arrived. It leaves no
/// read receipt to send.
#[tokio::test]
async fn a_read_mark_reads_through_its_message_in_arrival_order() {
    let _scope = crate::test_support::ScopedCore::new();
    let peer = [5; 32];
    let conversation = Conversation::for_peer(&peer).unwrap();
    let conn = core().db.messages().lock();
    let save = |d: u8, ms: u64| {
        // Arrival order is the ULID's millisecond.
        std::thread::sleep(std::time::Duration::from_millis(2));
        crate::chats::message::Message::save_incoming_tx(&conn, conversation, peer, &[d; 16], "hi", ms / 1000, None)
            .unwrap();
        chat_state::arrived(&conn, &conversation, &peer, &[d; 16], ms).unwrap();
    };
    let read = |d: u8| -> (bool, Option<u64>) {
        conn.query_row(
            "SELECT r.is_read, r.read_at FROM incoming_receipts r JOIN messages m ON m.id = r.message_id WHERE m.dispatch_id = ?1",
            [[d; 16].as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    let mark = |d: u8, ms: u64| {
        let mark = Entry {
            key: [b"read:".as_slice(), &peer].concat(),
            value: [ms.to_be_bytes().as_slice(), &[d; 16]].concat(),
            ..e(Collection::ChatState, "", b"", false, ms, 1)
        };
        merge(&conn, &mark).unwrap();
        chat_state::apply(&conn, &mark).unwrap();
    };
    save(1, 100_000);
    save(2, 300_000);
    // Stamped earlier by another relay, but arrived after the mark's message.
    save(3, 200_000);
    mark(2, 300_000);
    assert_eq!([read(1), read(2), read(3)], [(true, None), (true, None), (false, None)]);
    mark(5, 500_000);
    save(4, 400_000);
    assert!(!read(4).0, "the mark waits for its own message");
    save(5, 500_000);
    assert_eq!([read(3), read(4), read(5)], [(true, None), (true, None), (true, None)]);
}

#[tokio::test]
async fn a_mark_that_came_before_an_update_shows_after_it() {
    let _scope = crate::test_support::ScopedCore::new();
    let key = format!("checked:{}", hex::encode([5; 32]));
    store(&core().db.messages().lock(), &e(Collection::Contacts, &key, b"1", false, 1, 1)).unwrap();
    assert_eq!(app_prefs::get(&key), None);
    super::reapply().unwrap();
    assert_eq!(app_prefs::get(&key).as_deref(), Some("1"));
}
