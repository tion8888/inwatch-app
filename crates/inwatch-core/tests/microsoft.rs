//! What only Microsoft does: one folder for each message, a position for each folder, limits shared by
//! everything that uses the mailbox, and files that are uploaded one by one.
mod common;
use common::*;
use fake_gmail::{Server, id_of, start_graph};
use inwatch_core::{
    auth::{App, MICROSOFT_SCOPES, SignIn, Tokens},
    changes::{self, Changer},
    check,
    compose::{Address, Draft, File},
    graph::{Graph, Method},
    outbox::{self, Outbox, State},
    provider::*,
    store::{Store, now_ms},
    sync::{Config, Engine},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

const K: Kind = Kind::Microsoft;

fn quick() -> Config {
    Config { poll: Duration::from_millis(50), watchdog: Duration::from_secs(3 * SLOW as u64), parallel: 16, ..Config::default() }
}
fn sending() -> outbox::Config {
    outbox::Config {
        retry: Duration::from_millis(20),
        retry_most: Duration::from_millis(200),
        settle: Duration::from_millis(1500) * SLOW,
        check: Duration::from_millis(500),
        parallel: 4,
    }
}
fn local(st: &Store, a: i64) -> BTreeMap<String, BTreeSet<String>> {
    st.with_reader(|db| {
        db.prepare(
            "SELECT m.remote_id, 'UNREAD' FROM message m WHERE account = ?1 AND unread = 1
             UNION ALL SELECT m.remote_id, l.remote_id FROM message m LEFT JOIN membership x ON x.message = m.id
                LEFT JOIN label l ON l.id = x.label WHERE m.account = ?1",
        )?
        .query_map([a], |r| Ok((r.get(0)?, r.get(1)?)))?
        .try_fold(BTreeMap::new(), |mut all: BTreeMap<String, BTreeSet<String>>, r| {
            let (id, label): (String, Option<String>) = r?;
            all.entry(id).or_default().extend(label);
            Ok(all)
        })
    })
    .unwrap()
}
async fn until_same(s: &Server, st: &Store, a: i64) {
    let t = std::time::Instant::now();
    loop {
        let here = local(st, a);
        let there: BTreeMap<_, _> = {
            let m = s.lock();
            m.live().map(|i| (id_of(i), m.shown_labels(i))).collect()
        };
        if here == there && st.status(a).unwrap().complete() {
            return;
        }
        if t.elapsed() > SOON * SLOW {
            let wrong: Vec<_> = there.iter().filter(|(k, v)| here.get(*k) != Some(v)).map(|(k, v)| (k, v, here.get(k))).take(3).collect();
            panic!("no match. {:?}\nhere {} there {}\n{wrong:#?}", st.status(a), here.len(), there.len());
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}
fn sync(s: &Server, d: &Dir) -> (Arc<Store>, i64, Engine<Mail>) {
    let st = d.store();
    let a = st.add_account("microsoft", "a").unwrap();
    (st.clone(), a, Engine::start(st, a, mail(s), quick()))
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_and_folders_that_move() {
    let (s, d) = (start_graph(3000).await, K.dir("moves"));
    let (st, a, _sync) = sync(&s, &d);
    until_same(&s, &st, a).await;
    assert!(s.lock().count("header") < 100, "headers come with the lists: {}", s.lock().count("header"));
    // Also without any hint from the folder list.
    for hidden in [false, true] {
        let inbox: Vec<u64> = {
            let mut m = s.lock();
            m.faults.hide_counts = hidden;
            m.live().filter(|i| m.folder_of(*i) == "INBOX").take(700).collect()
        };
        until("every text", SOON, || st.status(a).unwrap().content_left == 0).await;
        let content = s.lock().count("content");
        // A few, then too many to look up one by one.
        for part in [&inbox[..10], &inbox[10..400]] {
            for i in part {
                s.lock().relabel(*i, "Folder_0", true);
            }
            assert!(part.iter().all(|i| s.lock().folder_of(*i) == "Folder_0"));
            until_same(&s, &st, a).await;
        }
        for i in &inbox[..100] {
            s.lock().relabel(*i, "Folder_0", false);
        }
        until_same(&s, &st, a).await;
        assert!(s.lock().count("content") - content < 20, "messages that only moved were downloaded again");
        for part in [&inbox[400..410], &inbox[410..700]] {
            s.lock().delete(part.iter().copied());
            until_same(&s, &st, a).await;
        }
    }
    let name = |id: &str| st.folders(a).unwrap().into_iter().find(|f| f.remote_id == id).map(|f| f.name);
    s.lock().add_label("Folder_2", "Inner");
    s.lock().add_label("Folder_1", "Outer");
    s.lock().add_label("Folder_new", "Fresh");
    for i in 0..60 {
        s.lock().relabel(i, "Folder_new", true);
    }
    until_same(&s, &st, a).await;
    until("the folder names", SOON, || {
        name("Folder_new").as_deref() == Some("Fresh") && name("Folder_2").as_deref() == Some("Outer/Inner")
    })
    .await;
    // A whole folder goes, and nothing is said about the messages in it.
    s.lock().delete_folder("Folder_new");
    until_same(&s, &st, a).await;
    assert_eq!(name("Folder_new"), None);
    assert!(s.lock().count("return kept quiet") > 0, "the fault that this has to deal with did not happen");
    assert_eq!(s.lock().writes, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn categories_missing_from_the_list_do_no_harm() {
    let (s, d) = (start_graph(300).await, K.dir("categories"));
    s.lock().relabel(5, "Label_x", true);
    let (st, a, sync_) = sync(&s, &d);
    until_same(&s, &st, a).await;
    s.lock().relabel(6, "Label_x", true);
    s.lock().relabel(6, "STARRED", true);
    until_same(&s, &st, a).await;
    // The check for real accounts agrees. At the end, it notices a difference.
    let (facts, wrong) = check::differences(&st, a, &mail(&s)).await.unwrap();
    assert!(facts > 600 && wrong.is_empty(), "{facts} {wrong:?}");
    // Once it is on the list, it shows on every message that gets it.
    s.lock().add_label("Label_y", "Later");
    s.lock().relabel(7, "Label_y", true);
    until_same(&s, &st, a).await;
    drop(sync_);
    let unread = s.lock().shown_labels(8).contains("UNREAD");
    s.lock().relabel(8, "UNREAD", !unread);
    assert_eq!(check::differences(&st, a, &mail(&s)).await.unwrap().1.len(), 1);
}

/// Mail, sending and calendars together have to stay inside Microsoft's limit.
#[tokio::test(flavor = "multi_thread")]
async fn never_more_than_four_requests_at_once() {
    let (s, d) = (start_graph(4000).await, K.dir("four"));
    s.lock().may_send = true;
    let st = d.store();
    let a = st.add_account("microsoft", "me@example.com").unwrap();
    let reader = mail(&s);
    let sender = reader.sender(&s.url, "refresh-2");
    let _sync = Engine::start(st.clone(), a, reader, quick());
    let _o = Outbox::start(st.clone(), a, sender, sending());
    for n in 0..100 {
        let id = st.new_draft(a, &draft(&format!("{n}"))).unwrap();
        st.send(id, now_ms()).unwrap();
    }
    until("every message", SOON, || st.outbox(a, now_ms()).unwrap().is_empty()).await;
    until_same(&s, &st, a).await;
    let m = s.lock();
    assert_eq!(m.sent.len(), 100);
    assert!((2..=4).contains(&m.most_at_once), "{} at once", m.most_at_once);
}

fn draft(subject: &str) -> Draft {
    Draft {
        from: Address::new("Me", "me@example.com"),
        to: vec![Address::new("", "someone@example.com")],
        subject: subject.into(),
        text: "Text".into(),
        ..Draft::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn large_files_arrive_whole_or_not_at_all() {
    let (s, d) = (start_graph(10).await, K.dir("large"));
    s.lock().may_send = true;
    let st = d.store();
    let a = st.add_account("microsoft", "me@example.com").unwrap();
    let file = |name: &str, n: usize| File {
        name: name.into(),
        mime: "application/octet-stream".into(),
        content_id: None,
        data: (0..n).map(|i| (i * 31 % 251) as u8).collect(),
    };
    let files = [file("large.bin", 8_000_000), file("small.bin", 1000)];
    let write = |subject: &str| {
        let id = st.new_draft(a, &draft(subject)).unwrap();
        for f in &files {
            st.add_file(id, f).unwrap().unwrap();
        }
        st.send(id, now_ms()).unwrap();
        id
    };
    // The small file is refused twice, after the large one has been uploaded.
    s.lock().faults.refuse_files = 2;
    // The sent copy takes a while to appear, and the answer to the first send is lost.
    s.lock().faults.sent_delay = Duration::from_millis(700);
    s.lock().faults.lose_send_answers = 1;
    let start = || Outbox::start(st.clone(), a, mail(&s).sender(&s.url, "refresh-2"), sending());
    let o = start();
    let id = write("large");
    until("the message", SOON, || st.outgoing(id).unwrap().unwrap().state == State::Confirmed).await;
    {
        let m = s.lock();
        assert_eq!(m.sent.len(), 1);
        assert_eq!(Some(&m.sent[0].message_id), st.outgoing(id).unwrap().unwrap().message_id.as_ref());
        for f in &files {
            assert!(m.sent[0].files.iter().any(|x| *x == (f.name.clone(), f.data.clone())), "{} did not arrive whole", f.name);
        }
        assert_eq!(m.draft_ids(), Vec::<String>::new(), "an unfinished draft was left behind");
    }
    // Taken back while its files keep being refused.
    s.lock().faults.refuse_files = u32::MAX;
    let id = write("taken back");
    until("an unfinished draft", SOON, || s.lock().draft_ids().iter().any(|i| i.starts_with("unfinished-"))).await;
    drop(o);
    st.take_back(id).unwrap();
    let _o = start();
    until("no drafts", SOON, || s.lock().draft_ids().is_empty()).await;
    let m = s.lock();
    assert_eq!((m.sent.len(), m.writes.len()), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sent_message_is_never_deleted_as_a_draft() {
    let s = start_graph(10).await;
    s.lock().may_send = true;
    let o = mail(&s).sender(&s.url, "refresh-2");
    let raw = draft("x").build(&[], "x@example.com", 0).unwrap();
    let d = o.save_draft(&raw, None).await.unwrap();
    assert!(o.draft_exists(&d).await.unwrap() && !o.is_sent(&d).await.unwrap());
    assert_eq!(o.send_draft(&d).await.unwrap(), d);
    assert!(!o.draft_exists(&d).await.unwrap() && o.is_sent(&d).await.unwrap());
    assert_eq!(o.delete_draft(&d).await, Err(Error::NotFound));
    // A second request for a message that is already sent says nothing about the message itself.
    assert_eq!(o.send_draft(&d).await, Err(Error::NoAnswer));
    // Found even if Microsoft gave it another permanent ID.
    assert_eq!(o.find_sent("other@example.com", Some(&d)).await.unwrap(), Some(d));
    let m = s.lock();
    assert_eq!((m.sent.len(), m.writes.len()), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn addresses_to_send_from() {
    let s = start_graph(1).await;
    let Mail::Microsoft(o) = mail(&s) else { unreachable!() };
    let t = || Tokens::new(app(&s.url), "refresh-2".into(), DEADLINE);
    let all = |l: Vec<Identity>| l.into_iter().map(|i| (i.address, i.default)).collect::<Vec<_>>();
    // Aliases only on request, because Microsoft replaces them unless the organization allows them.
    assert_eq!(all(o.sender(t()).identities().await.unwrap()), [("me@example.com".into(), true)]);
    let l = all(o.sender(t()).with_aliases(true).identities().await.unwrap());
    assert_eq!(l, [("me@example.com".into(), true), ("support@example.com".into(), false)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_for_any_organization() {
    let live = App::microsoft("the-app");
    assert!(live.auth_url.contains("/organizations/") && live.token_url.contains("/organizations/"));
    assert!(live.microsoft_approval_link().contains("client_id=the-app"));

    let s = start_graph(10).await;
    let begin = || async {
        let flow = SignIn::microsoft(app(&s.url)).await.unwrap();
        let url = reqwest::Url::parse(&flow.url).unwrap();
        let q: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        // Microsoft accepts any port with the name localhost, but not with the number 127.0.0.1.
        assert!(q["redirect_uri"].starts_with("http://localhost:"));
        assert!(q["prompt"] == "select_account" && MICROSOFT_SCOPES.iter().all(|s| q["scope"].contains(s)));
        let back = q["redirect_uri"].replace("localhost", "127.0.0.1");
        (tokio::spawn(flow.finish(Duration::from_secs(5))), format!("{back}/?state={}", q["state"]))
    };
    let (done, back) = begin().await;
    reqwest::get(format!("{back}&error=access_denied&error_description=AADSTS90094%3A+x")).await.unwrap();
    assert!(matches!(done.await.unwrap(), Err(Error::SignIn(e)) if e.contains("administrator")));
    let (done, back) = begin().await;
    reqwest::get(format!("{back}&code=code-1")).await.unwrap();
    let lasting = done.await.unwrap().unwrap();

    // Each renewal brings a new lasting sign-in, which has to be saved.
    s.lock().renew_sign_in = true;
    let kept: Arc<Mutex<Vec<String>>> = Arc::default();
    let k = kept.clone();
    let t = Tokens::new(app(&s.url), lasting, DEADLINE).keeping(move |t| k.lock().unwrap().push(t.into()));
    let g = Graph::at(&s.url, t, DEADLINE, 1000);
    assert_eq!(g.address().await.unwrap(), "me@example.com");
    s.lock().expire_access_tokens();
    assert_eq!(g.address().await.unwrap(), "me@example.com");
    let l = kept.lock().unwrap().clone();
    assert!(l.len() == 2 && l[0] != l[1], "{l:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_never_goes_to_another_server() {
    let (s, other) = (start_graph(1).await, start_graph(1).await);
    let g = Graph::at(&s.url, Tokens::new(app(&s.url), "refresh-1".into(), DEADLINE), DEADLINE, 1000);
    for link in [format!("{}/v1.0/me", other.url), format!("{}.example.com/v1.0/me", s.url), format!("{}@example.com/", s.url)] {
        assert!(matches!(g.call(Method::GET, &link, Priority::Urgent).json().await, Err(Error::BadAnswer(_))), "{link}");
    }
    assert_eq!(other.lock().count("me"), 0);
}

/// Undo has to bring a message back to where it was, also when sync has long replaced its old folder.
#[tokio::test(flavor = "multi_thread")]
async fn moves_and_undo_keep_every_message_in_one_folder() {
    let (s, d) = (start_graph(300).await, K.dir("undo"));
    s.lock().may_change = true;
    let st = d.store();
    let a = st.add_account("microsoft", "a").unwrap();
    let reader = mail(&s);
    let change = Changer::start(st.clone(), a, reader.changer(full(&s.url)), changes::Config::default());
    let e = Engine::start(st.clone(), a, reader, quick());
    until_same(&s, &st, a).await;
    let ids: Vec<i64> = st.with_reader(|db| db.prepare("SELECT id FROM message")?.query_map([], |r| r.get(0))?.collect()).unwrap();
    let before = local(&st, a);
    for (add, remove) in [(vec![], vec!["INBOX"]), (vec!["TRASH"], vec![]), (vec!["Folder_1", "category:Project 5"], vec![])] {
        let done = st.change(&ids, &add, &remove).unwrap();
        let folders = |l: &BTreeSet<String>| l.iter().filter(|l| l.starts_with("Folder_") || *l == "INBOX" || *l == "SPAM").count();
        assert!(local(&st, a).values().all(|l| folders(l) <= 1));
        until("the server has it", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
        until_same(&s, &st, a).await;
        assert_ne!(local(&st, a), before);
        st.undo(&done).unwrap();
        // Sync is comparing at the same time. Nothing may vanish or jump back meanwhile, not even briefly.
        let t = std::time::Instant::now();
        while t.elapsed() < Duration::from_millis(1500) {
            assert_eq!(local(&st, a), before, "{:?}", st.status(a));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        until("undone on the server", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
        until_same(&s, &st, a).await;
        assert_eq!(local(&st, a), before);
    }
    // A folder that has gone meanwhile: the message stays, and the person hears why.
    st.change(&ids[..1], &["Folder_gone"], &[]).unwrap();
    until("a reason", SOON, || st.status(a).unwrap().last_error.is_some_and(|e| e.0.contains("folder does not exist"))).await;
    until_same(&s, &st, a).await;
    assert_eq!(local(&st, a), before);
    // Microsoft's limit holds for changes as well.
    assert!(s.lock().most_at_once <= 4 && s.lock().writes.is_empty());
    drop((e, change));
}

fn written(subject: &str, text: &str) -> String {
    format!("From: Me <me@example.com>\r\nTo: someone@example.com\r\nSubject: {subject}\r\nMessage-ID: <d@example.com>\r\n\r\n{text}")
}

/// A draft keeps its ID while it is written, also when it becomes a sent message.
#[tokio::test(flavor = "multi_thread")]
async fn drafts_that_change_are_downloaded_again() {
    let (s, d) = (start_graph(50).await, K.dir("drafts"));
    s.lock().may_send = true;
    let early = s.lock().write_draft(&written("early", "one"));
    let (st, a, sync_) = sync(&s, &d);
    let shown = |i: u64| {
        let of = |db: &rusqlite::Connection| {
            db.query_row(
                "SELECT m.subject, c.html, m.message_id FROM message m JOIN content c ON c.message = m.id WHERE remote_id = ?",
                [id_of(i)],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
        };
        st.with_reader(of).ok()
    };
    let is = |i, subject: &str, text: &str| shown(i).is_some_and(|x| x.0 == subject && x.1 == text);
    until("the first draft", SOON, || is(early, "early", "one")).await;
    let late = s.lock().write_draft(&written("late", "one"));
    until("the second draft", SOON, || is(late, "late", "one")).await;
    for n in 0..5 {
        let (subject, text) = (format!("subject {n}"), format!("text {n}"));
        s.lock().edit_draft(early, &written(&subject, &text));
        s.lock().edit_draft(late, &written("late", &text));
        until("the new text", SOON, || is(early, &subject, &text) && is(late, "late", &text)).await;
    }
    // Written on while InWatch was closed, for so long that its place is no longer accepted.
    drop(sync_);
    s.lock().edit_draft(early, &written("much later", "end"));
    s.lock().expire_history();
    let _sync = Engine::start(st.clone(), a, mail(&s), quick());
    until("the last text", SOON, || is(early, "much later", "end")).await;

    // A large message is first saved without its files, under another permanent ID.
    let o = mail(&s).sender(&s.url, "refresh-2");
    let big = File { name: "f".into(), mime: "a/b".into(), content_id: None, data: vec![7; 5_000_000] };
    let raw = draft("big").build(&[big], "big@example.com", 0).unwrap();
    s.lock().faults.refuse_files = 1;
    assert!(o.save_draft(&raw, None).await.is_err() || s.lock().faults.refuse_files == 1);
    s.lock().faults.refuse_files = 0;
    let id = o.save_draft(&raw, None).await.unwrap();
    o.send_draft(&id).await.unwrap();
    let kept = || st.with_reader(|db| db.query_row("SELECT message_id FROM message WHERE remote_id = ?", [&id], |r| r.get::<_, String>(0)));
    until("its real ID", SOON, || kept().is_ok_and(|i| i == "<big@example.com>")).await;
    until_same(&s, &st, a).await;
}

/// This has happened at Microsoft: the inbox is reported as deleted, and nothing is said when it is back.
#[tokio::test(flavor = "multi_thread")]
async fn an_inbox_that_seems_to_be_gone_is_kept() {
    let (s, d) = (start_graph(500).await, K.dir("lost"));
    let (st, a, _sync) = sync(&s, &d);
    until_same(&s, &st, a).await;
    until("every text", SOON, || st.status(a).unwrap().content_left == 0).await;
    let content = s.lock().count("content");
    for folder in ["INBOX", "Folder_1"] {
        let before = local(&st, a);
        s.lock().faults.lost_folder = Some(folder.into());
        let t = std::time::Instant::now();
        while t.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(folder != "INBOX" || local(&st, a) == before, "mail was lost here");
        }
        s.lock().faults.lost_folder = None;
        s.lock().relabel(3, "STARRED", true);
        s.lock().relabel(3, "STARRED", false);
        s.lock().deliver(3);
        until_same(&s, &st, a).await;
    }
    assert!(s.lock().count("content") - content < 200, "the inbox was downloaded again");
}

/// Large pages can take Microsoft longer than it allows itself.
#[tokio::test(flavor = "multi_thread")]
async fn pages_that_are_too_heavy_are_asked_for_in_smaller_parts() {
    let (s, d) = (start_graph(2000).await, K.dir("heavy"));
    s.lock().faults.heavy_page = 60;
    let (st, a, _sync) = sync(&s, &d);
    until_same(&s, &st, a).await;
    s.lock().deliver(10);
    until_same(&s, &st, a).await;
    let n = s.lock().count("too heavy");
    assert!(n < 60, "{n} requests in vain");
}

/// The limits for files are given in MB, without saying which kind of MB.
#[tokio::test(flavor = "multi_thread")]
async fn files_of_about_three_megabytes_always_fit_somewhere() {
    let s = start_graph(1).await;
    s.lock().may_send = true;
    let o = mail(&s).sender(&s.url, "refresh-2");
    let mut n = 0;
    for least in [3_000_000, 3 << 20] {
        s.lock().faults.upload_minimum = least;
        for size in [2_989_999, 2_990_000, 2_999_700, 3_000_000, 3_100_000, (3 << 20) - 200, 3 << 20] {
            let f = File { name: "f".into(), mime: "a/b".into(), content_id: None, data: vec![7; size] };
            let raw = draft("x").build(&[f], &format!("{n}@example.com"), 0).unwrap();
            let id = o.save_draft(&raw, None).await.unwrap_or_else(|e| panic!("{size} bytes, {least}: {e}"));
            o.send_draft(&id).await.unwrap();
            n += 1;
            assert_eq!(s.lock().sent.last().unwrap().files[0].1.len(), size);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_is_finished_before_the_comparison_starts_a_new_one() {
    let s = start_graph(3000).await;
    // Enough time for every answer, also on a busy computer.
    let o = K.reader_with(&s.url, 1_000_000_000, Duration::from_secs(20));
    let mut at = o.position().await.unwrap();
    let first = o.list(None, None).await.unwrap();
    let mut seen: BTreeSet<String> = first.ids.into_iter().collect();
    let walks_left = |p: &Position| {
        let v: serde_json::Value = serde_json::from_str(p.as_str()).unwrap();
        v["folders"].as_object().unwrap().values().filter(|f| f["link"].is_null() || f["part"] == true).count()
    };
    // The walks to the end of every change list are done long before the listing.
    while walks_left(&at) > 0 {
        at = o.changes(&at).await.expect("nothing may stop the listing").next;
    }
    for _ in 0..5 {
        at = o.changes(&at).await.expect("nothing may stop the listing").next;
    }
    let mut next = first.next;
    while let Some(t) = next {
        let page = o.list(None, Some(&t)).await.unwrap();
        seen.extend(page.ids);
        next = page.next;
    }
    assert_eq!(seen.len(), 3000);
    // On a busy computer a folder that did not answer in time gets another turn first.
    let mut turns = 0;
    loop {
        match o.changes(&at).await {
            Err(e) => {
                assert_eq!(e, Error::PositionRejected);
                break;
            }
            Ok(c) => at = c.next,
        }
        turns += 1;
        assert!(turns < 20, "now everything has to be compared");
        tokio::time::sleep(DEADLINE / 4).await;
    }
}

/// Real answers take a while. Headers that wait for one are wanted, and must not be downloaded one by one.
#[tokio::test(flavor = "multi_thread")]
async fn headers_waiting_for_a_slow_answer_are_kept() {
    let (s, d) = (start_graph(14_000).await, K.dir("slow-facts"));
    s.lock().faults.slow_facts = Duration::from_millis(700);
    let st = d.store();
    let a = st.add_account("microsoft", "a").unwrap();
    let _e = Engine::start(st.clone(), a, K.reader_with(&s.url, 1_000_000_000, Duration::from_secs(10)), quick());
    until("every header", SOON * 3, || {
        st.status(a).unwrap().messages == s.lock().live().count() as i64 && st.status(a).unwrap().headers_left == 0
    })
    .await;
    let single = s.lock().count("header");
    assert!(single < 1000, "{single} headers were downloaded one by one");
}

/// Microsoft gives a new link with every answer. That alone is no reason to ask again at once.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_new_means_waiting_for_the_next_turn() {
    let (s, d) = (start_graph(300).await, K.dir("quiet"));
    let st = d.store();
    let a = st.add_account("microsoft", "a").unwrap();
    let config = Config { poll: Duration::from_secs(1), ..quick() };
    let _e = Engine::start(st.clone(), a, mail(&s), config);
    until_same(&s, &st, a).await;
    until("every text", SOON, || st.status(a).unwrap().content_left == 0).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let before = s.lock().count("history");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let n = s.lock().count("history") - before;
    assert!((5..=60).contains(&n), "{n} requests for changes in 5 seconds");
}

/// Microsoft asks that nothing at all is requested before the time it names is over.
#[tokio::test(flavor = "multi_thread")]
async fn the_time_microsoft_names_is_kept() {
    let (s, d) = (start_graph(2000).await, Dir::new("named"));
    let (st, a, _sync) = sync(&s, &d);
    until("some mail", SOON, || st.status(a).unwrap().messages > 0).await;
    s.lock().faults.retry_after = Some(6);
    s.lock().faults.units_per_window = 1;
    until("a refusal", SOON, || s.lock().over_quota > 0).await;
    // What was already on its way.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = s.lock().over_quota;
    s.lock().deliver(3);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(s.lock().over_quota, before, "it was asked again too early");
    // Without a time, it is asked again soon, but not often.
    s.lock().faults.retry_after = None;
    tokio::time::sleep(Duration::from_secs(8)).await;
    let asked = s.lock().over_quota - before;
    assert!((1..30).contains(&asked), "{asked} requests");
    s.lock().faults = Default::default();
    until_same(&s, &st, a).await;
}
