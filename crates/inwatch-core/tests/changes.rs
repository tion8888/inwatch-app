//! Archive, delete, flag and move, and the lists the app shows.
mod common;
use common::*;
use fake_gmail::{Server, id_of};
use inwatch_core::{
    changes::{Changer, Config},
    compose::Reply,
    provider::Change,
    store::{Key, Store},
    sync::{Config as Sync, Engine},
    view::{Focus, INBOX, Query, SPAM, STARRED, TRASH},
};
use std::{
    collections::{BTreeSet, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

const FAST: Config = Config { retry: Duration::from_millis(50), retry_most: Duration::from_millis(200) };

fn sync() -> Sync {
    Sync { poll: Duration::from_millis(50), compare: Duration::from_millis(700), ..Sync::default() }
}
fn begin(st: &Arc<Store>, s: &Server) -> (i64, Engine<Mail>, Changer) {
    let url = &s.url;
    let a = st.add_account(Kind::of(s).provider(), "me@example.com").unwrap();
    let e = Engine::start(st.clone(), a, mail(s), sync());
    let c = Changer::start(st.clone(), a, e.provider().changer(full(url)), FAST);
    (a, e, c)
}
async fn synced(st: &Store, a: i64) {
    until("sync", SOON, || {
        let s = st.status(a).unwrap();
        s.last_ok.is_some() && s.messages > 0 && s.content_left == 0 && st.last_scan(a).unwrap().is_some()
    })
    .await;
}
fn labels(st: &Store, m: i64) -> BTreeSet<String> {
    let mut l: BTreeSet<String> = st
        .with_reader(|db| {
            db.prepare("SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?")?
                .query_map([m], |r| r.get(0))?
                .collect()
        })
        .unwrap();
    if st.with_reader(|db| db.query_row("SELECT unread FROM message WHERE id = ?", [m], |r| r.get(0))).unwrap() {
        l.insert("UNREAD".into());
    }
    l
}
/// Found by the ID that survives a move.
fn find(st: &Store, i: u64) -> Option<i64> {
    let id = format!("<gen-{i}@example.com>");
    st.with_reader(|db| db.query_row("SELECT max(id) FROM message WHERE message_id = ?", [id], |r| r.get(0))).unwrap()
}
fn local(st: &Store, i: u64) -> i64 {
    find(st, i).unwrap()
}

/// Ends the sync. A look at the server that was just being saved still gets saved, and would move the position later on.
async fn stop(e: Engine<Mail>, st: &Store, a: i64) {
    drop(e);
    let mut since = Instant::now();
    let mut at = st.position(a).unwrap();
    while since.elapsed() < Duration::from_millis(300) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let now = st.position(a).unwrap();
        if now != at {
            (at, since) = (now, Instant::now());
        }
    }
}

async fn a_change_shows_at_once_reaches_the_server_and_undo_restores_everything(k: Kind) {
    let s = k.start(300).await;
    s.lock().may_change = true;
    let d = k.dir("change");
    let st = d.store();
    let (a, _e, _c) = begin(&st, &s);
    synced(&st, a).await;
    let ids: Vec<i64> = (0..60).map(|i| local(&st, i)).collect();
    let before: Vec<_> = ids.iter().map(|m| labels(&st, *m)).collect();

    let changed = st.change(&ids, &[TRASH], &[INBOX, "UNREAD"]).unwrap();
    for m in &ids {
        let l = labels(&st, *m);
        assert!(l.contains(TRASH) && !l.contains(INBOX) && !l.contains("UNREAD"));
    }
    until("the server has it", SOON, || (0..60).all(|i| s.lock().shown_labels(i).contains(TRASH))).await;
    until("nothing waits", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    // Microsoft has no request for several messages.
    assert!(s.lock().count("batchModify") <= 5, "one request should cover many messages");
    assert!(s.lock().count("move") <= 60, "each message moves once");

    st.undo(&changed).unwrap();
    assert_eq!(before, ids.iter().map(|m| labels(&st, *m)).collect::<Vec<_>>());
    until("undone on the server", SOON, || (0..60).all(|i| s.lock().shown_labels(i) == before[i as usize])).await;
    // Later syncs leave it alone.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(before, ids.iter().map(|m| labels(&st, *m)).collect::<Vec<_>>());
    assert_eq!(s.lock().writes, Vec::<String>::new());
}

/// A report of changes can be on its way while the server accepts a change of ours, and not have it yet.
async fn an_outdated_report_cannot_take_a_change_back(k: Kind) {
    let s = k.start(50).await;
    s.lock().may_change = true;
    let d = k.dir("outdated");
    let st = d.store();
    let (a, e, _c) = begin(&st, &s);
    synced(&st, a).await;
    stop(e, &st, a).await; // From here on, the reports come from this test.
    let i = (0..50).find(|i| s.lock().shown_labels(*i).contains(INBOX)).unwrap();
    let m = local(&st, i);
    let before = labels(&st, m);

    let asked = Instant::now();
    let changed = st.change(&[m], &[TRASH], &[INBOX]).unwrap();
    until("accepted", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    let at = st.position(a).unwrap().unwrap();
    // Over IMAP the move gave it another ID.
    let id: String = st.with_reader(|db| db.query_row("SELECT remote_id FROM message WHERE id = ?", [m], |r| r.get(0))).unwrap();
    let old = [Change::LabelsAdded(id.clone(), vec![INBOX.into()]), Change::LabelsRemoved(id, vec![TRASH.into()])];
    assert!(st.apply(a, &at, asked, &old, &at).unwrap());
    let l = labels(&st, m);
    assert!(l.contains(TRASH) && !l.contains(INBOX), "an old report brought it back: {l:?}");

    // One asked for later is news, for example from a phone.
    assert!(st.apply(a, &at, Instant::now(), &old, &at).unwrap());
    let l = labels(&st, m);
    assert!(!l.contains(TRASH) && l.contains(INBOX), "news was ignored: {l:?}");
    // Undo tells the server, even though nothing seems left to do here.
    assert!(s.lock().shown_labels(i).contains(TRASH));
    st.undo(&changed).unwrap();
    until("undone on the server", SOON, || s.lock().shown_labels(i) == before).await;
}

/// Somebody removes our star elsewhere while our own request is still under way. The report of that looks
/// just like an outdated one, so the message is asked for again.
async fn a_change_elsewhere_right_after_ours_is_not_lost(k: Kind) {
    let s = k.start(50).await;
    s.lock().may_change = true;
    let d = k.dir("crossing");
    let st = d.store();
    let (a, e, _c) = begin(&st, &s);
    synced(&st, a).await;
    stop(e, &st, a).await; // From here on, the reports come from this test.
    let id =
        |m: i64| -> String { st.with_reader(|db| db.query_row("SELECT remote_id FROM message WHERE id = ?", [m], |r| r.get(0))).unwrap() };
    let refetched =
        |m: i64| st.with_reader(|db| db.query_row("SELECT stage FROM message WHERE id = ?", [m], |r| r.get::<_, i64>(0))).unwrap() == 0;
    let at = st.position(a).unwrap().unwrap();

    let all = || st.conversations(&Query::default(), None).unwrap().into_iter().map(|e| e.message).collect::<Vec<_>>();
    let before = all();
    let l: Vec<u64> =
        (0..50).filter(|i| !s.lock().shown_labels(*i).contains(STARRED) && before.contains(&local(&st, *i))).take(2).collect();

    // The report arrives after the answer to our request.
    let (m, asked) = (local(&st, l[0]), Instant::now());
    st.change(&[m], &[STARRED], &[]).unwrap();
    until("accepted", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    let news = [Change::LabelsRemoved(id(m), vec![STARRED.into()])];
    assert!(st.apply(a, &at, asked, &news, &at).unwrap());
    assert!(labels(&st, m).contains(STARRED), "it may be old, so nothing flickers");
    assert!(refetched(m));
    assert_eq!(all(), before, "it stays in the list of all mail");

    // It arrives before the answer.
    s.lock().faults.hang_changes = true;
    let n = local(&st, l[1]);
    st.change(&[n], &[STARRED], &[]).unwrap();
    let news = [Change::LabelsRemoved(id(n), vec![STARRED.into()])];
    assert!(st.apply(a, &at, Instant::now(), &news, &at).unwrap());
    assert!(labels(&st, n).contains(STARRED) && !refetched(n));
    s.lock().faults.hang_changes = false;
    until("asked for again once accepted", SOON, || st.waiting_changes(a).unwrap().count == 0 && refetched(n)).await;

    for i in &l {
        s.lock().relabel(*i, STARRED, false);
    }
    let _e = Engine::start(st.clone(), a, mail(&s), sync());
    until("both stars to go", SOON, || !labels(&st, m).contains(STARRED) && !labels(&st, n).contains(STARRED)).await;
}

/// While the server cannot be told, its own older view must not bring the message back.
async fn a_waiting_change_survives_sync_comparison_rebuild_and_restart(k: Kind) {
    let s = k.start(200).await;
    s.lock().may_change = true;
    s.lock().faults.hang_changes = true;
    let d = k.dir("waiting");
    let a;
    {
        let st = d.store();
        let (id, e, _c) = begin(&st, &s);
        a = id;
        synced(&st, a).await;
        let m = local(&st, 5);
        st.change(&[m], &[STARRED], &[INBOX]).unwrap();
        for n in 0..8 {
            s.lock().relabel(5, "Label_1", n % 2 == 0);
            e.compare_now();
            tokio::time::sleep(Duration::from_millis(150)).await;
            let l = labels(&st, m);
            assert!(l.contains(STARRED) && !l.contains(INBOX), "came back: {l:?}");
        }
        until("a reason", SOON, || st.waiting_changes(a).unwrap().problem.is_some()).await;
        st.rebuild(a).unwrap();
        until("downloaded again", SOON, || st.status(a).unwrap().messages == 200 && st.status(a).unwrap().content_left == 0).await;
        let l = labels(&st, local(&st, 5));
        assert!(l.contains(STARRED) && !l.contains(INBOX), "lost in the rebuild: {l:?}");
    }
    s.lock().faults.hang_changes = false;
    let st = d.store();
    // At Microsoft, leaving the inbox also means arriving in the archive.
    assert_eq!(st.waiting_changes(a).unwrap().count, if k == Kind::Gmail { 2 } else { 3 });
    let _all = begin(&st, &s);
    until("delivered after the restart", SOON, || {
        let l = s.lock().shown_labels(5);
        l.contains(STARRED) && !l.contains(INBOX)
    })
    .await;
    until("nothing waits", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
}

async fn one_refused_message_goes_back_and_does_not_hold_up_the_rest(k: Kind) {
    let s = k.start(100).await;
    s.lock().may_change = true;
    s.lock().faults.refuse_change_ids.insert(id_of(7));
    let d = k.dir("refused");
    let st = d.store();
    let (a, _e, _c) = begin(&st, &s);
    synced(&st, a).await;
    let ids: Vec<i64> = (0..40).map(|i| local(&st, i)).collect();
    st.change(&ids, &[&k.tag(3), STARRED], &[]).unwrap();
    until("the others arrive", SOON, || (0..40).filter(|i| *i != 7).all(|i| s.lock().shown_labels(i).contains(STARRED))).await;
    until("nothing waits", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    until("the refused one shows the truth", SOON, || !labels(&st, ids[7]).contains(STARRED)).await;
    assert!(st.status(a).unwrap().last_error.is_some());
}

/// A header that somebody waits for is fetched at once, not when the sync happens to look again.
async fn a_header_wanted_again_does_not_wait_for_the_next_look(k: Kind) {
    let s = k.start(50).await;
    s.lock().may_change = true;
    let d = k.dir("wanted");
    let st = d.store();
    let a = st.add_account(k.provider(), "me@example.com").unwrap();
    let rare = Duration::from_secs(600);
    let e = Engine::start(st.clone(), a, mail(&s), Sync { poll: rare, watchdog: rare * 4, ..Sync::default() });
    let _c = Changer::start(st.clone(), a, e.provider().changer(full(&s.url)), FAST);
    synced(&st, a).await;
    tokio::time::sleep(Duration::from_millis(300)).await; // Every job waits by now.

    // The service refuses a change, so only the header tells what is true.
    let i = (0..50).find(|i| !s.lock().shown_labels(*i).contains(STARRED)).unwrap();
    s.lock().faults.refuse_change_ids.insert(id_of(i));
    let m = local(&st, i);
    st.change(&[m], &[STARRED], &[]).unwrap();
    assert!(labels(&st, m).contains(STARRED));
    until("the truth", SOON, || !labels(&st, m).contains(STARRED)).await;

    // An answer to a message needs its header.
    d.damage("UPDATE message SET reply_to = NULL");
    assert_eq!(st.reply_to(m, Reply::Sender).unwrap(), None);
    until("the header", SOON, || st.reply_to(m, Reply::Sender).unwrap().is_some()).await;
}

/// Quick changes of mind, while mail arrives and changes elsewhere. Both sides must end up the same.
async fn many_changes_during_sync_end_up_the_same_on_both_sides(k: Kind) {
    let s = k.start(400).await;
    s.lock().may_change = true;
    let d = k.dir("churn");
    let st = d.store();
    let (a, _e, _c) = begin(&st, &s);
    synced(&st, a).await;
    for n in 0..200u64 {
        let i = n * 37 % 50;
        let tag = k.tag(2);
        let (l, there) = [(STARRED, STARRED), (INBOX, INBOX), ("UNREAD", "UNREAD"), (tag.as_str(), "Label_2")][(n % 4) as usize];
        let on = n / 4 % 2 == 0;
        let one = [l];
        let (add, remove): (&[&str], &[&str]) = if on { (&one, &[]) } else { (&[], &one) };
        st.change(&[local(&st, i)], add, remove).unwrap();
        s.lock().relabel(100 + i, there, !on);
        if n % 10 == 0 {
            s.lock().deliver(1);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    until("nothing waits", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    until("both sides match", SOON, || {
        let total = s.lock().total;
        st.status(a).unwrap().content_left == 0
            // One that was just delivered may not be here yet.
            && (0..total).all(|i| find(&st, i).is_some_and(|m| s.lock().shown_labels(i) == labels(&st, m)))
    })
    .await;
}

async fn lists_hold_each_conversation_once_and_in_the_right_tab(k: Kind) {
    let s = k.start(900).await;
    let d = k.dir("lists");
    let st = d.store();
    let (a, _e, _c) = begin(&st, &s);
    synced(&st, a).await;
    let q = |label: Option<&str>, focus| Query { label: label.map(Into::into), focus, ..Query::default() };
    let all = st.conversations(&q(Some(INBOX), Focus::All), None).unwrap();
    assert!(all.windows(2).all(|w| w[0].date >= w[1].date));
    assert_eq!(all.iter().map(|e| e.conversation).collect::<HashSet<_>>().len(), all.len());
    assert_eq!(all[..50], st.conversations(&q(Some(INBOX), Focus::All), Some(50)).unwrap());
    let f = st.conversations(&q(Some(INBOX), Focus::Focused), None).unwrap();
    let o = st.conversations(&q(Some(INBOX), Focus::Other), None).unwrap();
    assert_eq!(f.len() + o.len(), all.len());
    assert_eq!(f[..50], st.conversations(&q(Some(INBOX), Focus::Focused), Some(50)).unwrap());
    let rows = st.rows(&o.iter().map(|e| e.message).collect::<Vec<_>>(), Some(INBOX)).unwrap();
    assert!(rows.iter().all(|r| r.category.is_some() == (k == Kind::Gmail) && r.address == "me@example.com" && !r.own));
    // All Mail leaves out spam and trash.
    let everything = st.conversations(&q(None, Focus::All), None).unwrap();
    let spam: HashSet<i64> = st.conversations(&q(Some(SPAM), Focus::All), None).unwrap().iter().map(|e| e.message).collect();
    assert!(!spam.is_empty() && everything.iter().all(|e| !spam.contains(&e.message)));
    for e in all.iter().take(50) {
        let c = st.conversation(e.message).unwrap();
        assert!(c.iter().any(|m| m.id == e.message) && c.len() <= 3 && c.iter().all(|m| m.ready));
        assert!(st.body(e.message).unwrap().unwrap().html.unwrap().contains("Body of message"));
    }
}

/// The plan's targets for the finished screens, at full size.
#[test]
#[ignore]
fn lists_are_fast_with_300_000_messages() {
    let d = Dir::new("fast");
    let st = Store::open(&d.db(), &Key(KEY)).unwrap();
    st.add_account("google", "me@example.com").unwrap();
    d.damage(
        "INSERT INTO label(id, account, remote_id, name) VALUES(1, 1, 'INBOX', 'INBOX'), (2, 1, 'SPAM', 'SPAM'), (3, 1, 'CATEGORY_UPDATES', 'U');
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300000)
         INSERT INTO message(id, account, remote_id, stage, unread, date, thread, sender, recipients, subject, snippet, message_id, size)
         SELECT i, 1, printf('%016x', i), 1, i % 5 = 0, i * 60000, printf('%016x', i - i % 3), 'Sender ' || i || ' <s' || (i % 4000) || '@example.com>',
            'Me <me@example.com>', 'Subject of message ' || i, 'A preview that is about as long as they usually are, for message ' || i, '<' || i || '@x>', 9 FROM n;
         INSERT INTO membership SELECT CASE WHEN id % 97 = 0 THEN 2 ELSE 1 END, id, date, unread FROM message;
         INSERT INTO membership SELECT 3, id, date, unread FROM message WHERE id % 3 = 0;",
    );
    drop(st);
    let st = Store::open(&d.db(), &Key(KEY)).unwrap();
    let time = |what: &str, most: u64, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        let first = t.elapsed();
        let mut l: Vec<_> = (0..20)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed()
            })
            .collect();
        l.sort();
        println!("{what}: first {first:?}, 95% {:?}", l[18]);
        assert!(l[18] < Duration::from_millis(most), "{what}");
    };
    for (name, label, focus) in
        [("inbox", Some(INBOX), Focus::All), ("focused", Some(INBOX), Focus::Focused), ("all mail", None, Focus::All)]
    {
        let q = Query { label: label.map(Into::into), focus, ..Query::default() };
        time(&format!("{name}, first screen"), 20, &mut || drop(st.conversations(&q, Some(200)).unwrap()));
        time(&format!("{name}, whole list"), 1000, &mut || drop(st.conversations(&q, None).unwrap()));
    }
    let e = st.conversations(&Query { label: Some(INBOX.into()), ..Query::default() }, None).unwrap();
    let ids: Vec<i64> = e.iter().skip(40_000).take(50).map(|e| e.message).collect();
    time("50 rows", 20, &mut || drop(st.rows(&ids, Some(INBOX)).unwrap()));
    time("folders", 100, &mut || drop(st.places().unwrap()));
    time("counts of the account", 5, &mut || assert_eq!(st.status(1).unwrap().messages, 300_000));
    time("version of the lists", 5, &mut || assert!(st.list_version().unwrap() > 0));
}

for_every_service! {
    a_change_shows_at_once_reaches_the_server_and_undo_restores_everything,
    an_outdated_report_cannot_take_a_change_back,
    a_change_elsewhere_right_after_ours_is_not_lost,
    a_header_wanted_again_does_not_wait_for_the_next_look,
    a_waiting_change_survives_sync_comparison_rebuild_and_restart,
    one_refused_message_goes_back_and_does_not_hold_up_the_rest,
    many_changes_during_sync_end_up_the_same_on_both_sides,
    lists_hold_each_conversation_once_and_in_the_right_tab,
}
