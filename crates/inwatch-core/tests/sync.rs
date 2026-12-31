//! Replays the failures in docs/reliability.md against fake servers.
mod common;
use common::*;
use fake_gmail::{Server, attachment_bytes, has_attachment, id_of, start};
use inwatch_core::{
    auth::SignIn,
    check::differences,
    provider::*,
    store::{Key, Status, Store},
    sync::{Config, Engine},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

fn quick() -> Config {
    Config {
        poll: Duration::from_millis(50),
        compare: Duration::from_secs(3600),
        retry_after: Duration::from_secs(3600),
        watchdog: Duration::from_secs(3 * SLOW as u64),
        parallel: 16,
        patience: Duration::from_millis(100),
    }
}
fn sync(s: &Server, st: &Arc<Store>, address: &str) -> (i64, Engine<Mail>) {
    let a = st.add_account("google", address).unwrap();
    (a, Engine::start(st.clone(), a, mail(s), quick()))
}

type Labels = BTreeMap<String, BTreeSet<String>>;
fn local(st: &Store, account: i64) -> Labels {
    st.with_reader(|db| {
        let db = db.unchecked_transaction()?; // One moment in time.
        let mut all = Labels::new();
        let mut q = db.prepare("SELECT remote_id, unread FROM message WHERE account = ?")?;
        for r in q.query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (id, unread): (String, bool) = r?;
            all.entry(id).or_default().extend(unread.then(|| UNREAD.to_string()));
        }
        let mut q = db.prepare(
            "SELECT m.remote_id, l.remote_id, x.unread = m.unread AND x.date = m.date FROM membership x
             JOIN message m ON m.id = x.message JOIN label l ON l.id = x.label WHERE m.account = ?",
        )?;
        for r in q.query_map([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
            let (id, label, same): (String, String, bool) = r?;
            assert!(same, "a folder row disagrees with its message");
            all.get_mut(&id).unwrap().insert(label);
        }
        Ok(all)
    })
    .unwrap()
}
fn remote(s: &Server) -> Labels {
    let m = s.lock();
    m.live().map(|i| (m.known_as(i), m.shown_labels(i))).collect()
}
fn settled(x: &Status) -> bool {
    x.complete() && x.problem.is_none() && x.content_left == 0
}
async fn until_same(s: &Server, st: &Store, a: i64) {
    let t = Instant::now();
    loop {
        let x = st.status(a).unwrap();
        if settled(&x) && local(st, a) == remote(s) {
            return;
        }
        if t.elapsed() > Duration::from_secs(30) * SLOW {
            let (l, r) = (local(st, a), remote(s));
            let wrong: Vec<_> = r.iter().filter(|(k, v)| l.get(*k) != Some(v)).map(|(k, v)| (k, v, l.get(k))).take(3).collect();
            panic!("no match. {x:?}\nlocal {} server {}\n{wrong:#?}", l.len(), r.len());
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn first_sync_and_ordinary_changes(k: Kind) {
    let (s, d) = (k.start(4000).await, k.dir("basic"));
    let st = d.store();
    let (a, _sync) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    {
        let mut m = s.lock();
        m.deliver(30);
        m.delete(100..160);
        for i in 200..300 {
            m.relabel(i, "UNREAD", i % 2 == 0);
            m.relabel(i, "STARRED", true);
        }
        m.relabel(301, "INBOX", false);
        m.relabel(302, "TRASH", true);
        m.add_label("Label_new", "Fresh label");
        m.relabel(303, "Label_new", true);
    }
    until_same(&s, &st, a).await;
    let f = st.folders(a).unwrap();
    // IMAP's keywords have no separate name.
    let name = if k == Kind::Imap { "Label_new" } else { "Fresh label" };
    until("the new label's name", SOON, || st.folders(a).unwrap().iter().any(|f| f.name == name)).await;
    let inbox = f.iter().find(|f| f.remote_id == "INBOX").unwrap().id;
    // Page through the inbox, newest first, without gaps or repeats.
    let (mut n, mut after, mut last) = (0, None, i64::MAX);
    loop {
        let p = st.messages(inbox, after, 170).unwrap();
        let Some(end) = p.last() else { break };
        after = Some((end.date, end.id));
        for m in &p {
            assert!(m.date <= last);
            last = m.date;
        }
        n += p.len();
    }
    assert_eq!(n, remote(&s).values().filter(|l| l.contains("INBOX")).count());
    let m = st.messages(inbox, None, 1).unwrap().remove(0);
    let (text, html) = st.content(m.id).unwrap().unwrap();
    assert!(text.is_none_or(|t| t.starts_with("Body of message")) && html.unwrap().starts_with("<p>"));
    s.lock().delete_label("Label_new");
    until_same(&s, &st, a).await;
    assert_eq!(s.lock().writes, Vec::<String>::new(), "a read-only sync tried to change something");
}

/// Not a test by itself: the program that the next test kills.
#[tokio::test(flavor = "multi_thread")]
async fn worker() {
    let Some((k, url, db)) = Kind::from_worker() else { return };
    let st = Arc::new(Store::open(&db, &Key(KEY)).unwrap());
    let a = st.add_account("google", "a").unwrap();
    let cfg = Config { poll: Duration::from_millis(1), compare: Duration::from_millis(300), ..quick() };
    let _s = Engine::start(st, a, k.reader(&url, 1_000_000_000), cfg);
    std::future::pending::<()>().await;
}
async fn sync_1_killed_during_a_thousand_batches(k: Kind) {
    let (s, d) = (k.start(3000).await, k.dir("s1"));
    s.lock().faults.history_page = 3;
    let (mut n, begin) = (0u64, Instant::now());
    // Every page of three changes is one batch. Expired positions add full comparisons.
    while s.lock().count("history") < 1000 || n < 100 {
        assert!(begin.elapsed() < Duration::from_secs(300), "too slow: {n} kills, {} batches", s.lock().count("history"));
        let before = s.lock().count("history");
        let mut c = k.worker("worker", &s, &d);
        // Most are killed while they work. A slow machine would otherwise spend all its time starting them.
        let start = Instant::now();
        while n % 4 != 0 && s.lock().count("history") == before && start.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        for step in 0..4 {
            // After the first hundred kills, a slow machine gets longer turns for the batches it still lacks.
            let turn = SLOW * if n < 100 { 1 } else { 8 };
            tokio::time::sleep(Duration::from_millis(12 + (n * 37 + step * 11) % 25) * turn).await;
            let mut m = s.lock();
            m.deliver(4);
            let k = n * 4 + step;
            m.delete([k * 5, k * 5 + 1]);
            for i in 0..12 {
                m.relabel(1500 + (k * 7 + i) % 1400, "UNREAD", (k + i) % 2 == 0);
                m.relabel(1500 + (k * 11 + i) % 1400, "STARRED", (k + i) % 3 == 0);
            }
        }
        assert!(c.0.try_wait().unwrap().is_none(), "the worker stopped by itself");
        drop(c);
        if n % 25 == 24 {
            s.lock().expire_history();
        }
        n += 1;
    }
    println!("{n} kills, {} batches", s.lock().count("history"));
    let st = d.store();
    let (a, _sync) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
}

async fn sync_2_a_rejected_position_repairs_itself_once(k: Kind) {
    let (s, d) = (k.start(3000).await, k.dir("s2"));
    let st = d.store();
    let (a, sync_) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    drop(sync_);
    {
        let mut m = s.lock();
        m.deliver(40);
        m.delete(500..1500);
        for i in 1600..1900 {
            m.relabel(i, "UNREAD", false);
            m.relabel(i, "Label_3", true);
        }
        m.expire_history();
    }
    let headers = s.lock().count("header");
    let (a, _sync) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    let m = s.lock();
    // Microsoft has a position for each folder, and sends headers along with its lists.
    // A server with IMAP names everything that is gone instead, so InWatch need not start over.
    let (rejected, needed) = match k {
        Kind::Gmail => (1..=1, 40..=40),
        Kind::Microsoft => (1..=10, 0..=40),
        Kind::Imap => (0..=0, 0..=40),
    };
    assert!(rejected.contains(&m.count("history rejected")));
    assert!(needed.contains(&(m.count("header") - headers)), "only new mail should need downloading");
}

async fn sync_3_broken_messages_are_set_aside_and_retried(k: Kind) {
    let (s, d) = (k.start(10_000).await, k.dir("s3"));
    {
        let mut m = s.lock();
        m.faults.hang_ids = (0..20).map(|i| id_of(9990 - i * 3)).collect();
        m.faults.error_ids = (0..20).map(|i| id_of(5000 + i * 13)).collect();
        m.faults.garbage_ids = (0..10).map(|i| id_of(700 + i)).collect();
    }
    let st = d.store();
    let (a, sync_) = sync(&s, &st, "a");
    // With IMAP they are asked for in groups, so a silent one is found by asking again for each alone.
    until("the other 9,950", if k == Kind::Imap { SOON * 3 } else { SOON * 2 }, || {
        let x = st.status(a).unwrap();
        x.set_aside == 50 && x.content_left == 0
    })
    .await;
    let x = st.status(a).unwrap();
    assert!(!x.complete() && x.messages == 10_000, "the 50 must stay visible: {x:?}");
    // Once their wait is over and the server is healthy, they arrive without help.
    s.lock().faults = Default::default();
    drop(sync_);
    d.damage("UPDATE message SET retry_at = 1 WHERE retry_at IS NOT NULL");
    let (a, _sync) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
}

async fn sync_4_silence_outages_and_lost_network_recover_alone(k: Kind) {
    let (s, d) = (k.start(3000).await, k.dir("s4"));
    let st = d.store();
    let (a, _sync) = sync(&s, &st, "a");
    until("some mail", SOON, || st.status(a).unwrap().messages > 0).await;
    for fault in 0..3 {
        match fault {
            0 => s.lock().faults.hang_all = true,
            1 => s.lock().faults.outage = Some(503),
            _ => s.lock().faults.units_per_window = 1,
        }
        s.lock().deliver(5);
        until("the problem to show", SOON, || st.status(a).unwrap().problem.is_some()).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        s.lock().faults = Default::default();
        until_same(&s, &st, a).await;
        assert_eq!(st.status(a).unwrap().set_aside, 0, "an outage was blamed on a message");
    }
}

/// A provider that ignores its own deadline, crashes on one message and once in its main job.
struct Bad {
    inner: Mail,
    calls: Arc<std::sync::Mutex<Vec<&'static str>>>,
    broken: String,
}
impl MailProvider for Bad {
    async fn position(&self) -> Result<Position> {
        self.inner.position().await
    }
    async fn labels(&self) -> Result<Vec<Label>> {
        self.inner.labels().await
    }
    async fn list(&self, l: Option<&str>, p: Option<&str>) -> Result<Page> {
        self.inner.list(l, p).await
    }
    async fn changes(&self, p: &Position) -> Result<Changes> {
        let n = {
            let mut c = self.calls.lock().unwrap();
            c.push("changes");
            c.len()
        };
        match n {
            3 => std::future::pending().await,
            5 => panic!("on purpose"),
            _ => self.inner.changes(p).await,
        }
    }
    async fn header(&self, id: &str, p: Priority) -> Result<Header> {
        assert!(id != self.broken, "on purpose");
        self.inner.header(id, p).await
    }
    async fn content(&self, id: &str, p: Priority) -> Result<Content> {
        self.inner.content(id, p).await
    }
    async fn attachment(&self, m: &str, id: &str, p: Priority) -> Result<Vec<u8>> {
        self.inner.attachment(m, id, p).await
    }
}

async fn sync_4_the_watchdog_restarts_a_stuck_or_crashed_job(k: Kind) {
    let (s, d) = (k.start(100).await, k.dir("s4b"));
    let st = d.store();
    let a = st.add_account("bad", "a").unwrap();
    let calls = Arc::default();
    let p = Bad { inner: mail(&s), calls: Arc::clone(&calls), broken: s.lock().known_as(50) };
    let _sync = Engine::start(st.clone(), a, p, Config { watchdog: Duration::from_millis(600) * SLOW, ..quick() });
    until("checks after the hang and the crash", SOON, || calls.lock().unwrap().len() > 8).await;
    s.lock().deliver(3);
    until("everything but the one message", SOON, || {
        let x = st.status(a).unwrap();
        (x.messages, x.set_aside, x.content_left) == (103, 1, 0)
    })
    .await;
    assert!(st.status(a).unwrap().last_error.is_some());
}

async fn sync_5_a_stuck_folder_or_account_delays_nothing_else(k: Kind) {
    let (one, two, d) = (k.start(3000).await, k.start(3000).await, k.dir("s5"));
    {
        let mut m = one.lock();
        // At Microsoft, new mail arrives through the inbox, so another folder is the stuck one there.
        m.faults.hang_label = Some(if k == Kind::Gmail { "INBOX" } else { "TRASH" }.into());
        // Every recent download slot is stuck as well.
        m.faults.hang_ids = (2000..3000).map(id_of).collect();
    }
    let st = d.store();
    let (a, _s1) = sync(&one, &st, "a");
    let (b, _s2) = sync(&two, &st, "b");
    until_same(&two, &st, b).await;
    one.lock().deliver(1);
    two.lock().deliver(1);
    let t = Instant::now();
    let id = one.lock().known_as(3000);
    let arrived = |a: i64| {
        st.with_reader(|db| {
            db.query_row("SELECT count(*) FROM message WHERE account = ? AND remote_id = ? AND stage = 2", rusqlite::params![a, id], |r| {
                r.get::<_, i64>(0)
            })
        })
        .unwrap()
            == 1
    };
    until("new mail in both accounts", SOON, || arrived(a) && arrived(b)).await;
    println!("new mail took {:?}", t.elapsed());
    assert!(t.elapsed() < Duration::from_secs(1) * SLOW);
}

async fn sync_6_random_local_damage_is_repaired(k: Kind) {
    let (s, d) = (k.start(5000).await, k.dir("s6"));
    for i in 0..200 {
        s.lock().relabel(i * 20, "SENT", true);
    }
    let st = d.store();
    let (a, sync_) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    for round in 0..3 {
        d.damage(&format!(
            "DELETE FROM message WHERE abs(random()) % 10 = 0;
             INSERT INTO message(account, remote_id, stage) SELECT {a}, 'extra' || id, 2 FROM message WHERE abs(random()) % 20 = 0;
             UPDATE message SET unread = 1 - unread WHERE abs(random()) % 5 = 0;
             DELETE FROM membership WHERE abs(random()) % 5 = 0;
             INSERT OR IGNORE INTO membership SELECT (SELECT id FROM label WHERE remote_id = 'SENT'), id, date, unread FROM message WHERE abs(random()) % 9 = 0;"
        ));
        assert!(local(&st, a) != remote(&s), "round {round}: the damage did nothing");
        assert!(!differences(&st, a, sync_.provider()).await.unwrap().1.is_empty(), "the independent check missed it");
        // Mail keeps arriving and changing during the comparison.
        sync_.compare_now();
        for i in 0..20 {
            let mut m = s.lock();
            m.deliver(2);
            m.delete([round * 100 + i]);
            m.relabel(4000 + i, "UNREAD", i % 2 == 0);
        }
        until_same(&s, &st, a).await;
        let (facts, wrong) = differences(&st, a, sync_.provider()).await.unwrap();
        assert!(facts > 10_000 && wrong.is_empty());
    }
}

async fn sync_7_counts_always_add_up(k: Kind) {
    let (one, two, d) = (k.start(4000).await, k.start(2500).await, k.dir("s7"));
    let st = d.store();
    let (a, _s1) = sync(&one, &st, "a");
    let (b, _s2) = sync(&two, &st, "b");
    let (mut checks, mut partial, t) = (0, 0, Instant::now());
    loop {
        let x = [st.status(a).unwrap(), st.status(b).unwrap()];
        st.with_reader(|db| {
            // One moment in time, since sync goes on underneath.
            db.execute_batch("BEGIN")?;
            let n = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0));
            let folder = "SELECT count(*) FROM membership x JOIN label l ON l.id = x.label WHERE l.remote_id = 'INBOX' AND x.unread = 1";
            let all = n(folder)?;
            let each = n(&format!("{folder} AND account = {a}"))? + n(&format!("{folder} AND account = {b}"))?;
            let truth = n("SELECT count(*) FROM message m WHERE unread = 1 AND EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id = 'INBOX')")?;
            db.execute_batch("COMMIT")?;
            assert_eq!((all, all), (each, truth));
            Ok(())
        })
        .unwrap();
        checks += 1;
        partial += x.iter().any(|x| !x.complete()) as i32;
        if x.iter().all(settled) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(60) * SLOW, "still syncing: {x:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let want = |s: &Server| remote(s).values().filter(|l| l.contains("INBOX") && l.contains("UNREAD")).count() as i64;
    assert_eq!(st.unread("INBOX", Some(a)).unwrap(), want(&one));
    assert_eq!(st.unread("INBOX", None).unwrap(), want(&one) + want(&two));
    println!("{checks} checks, {partial} while partly synced");
    assert!(partial > 5);
}

async fn sync_8_status_states_the_facts(k: Kind) {
    let (s, d) = (k.start(300).await, k.dir("s8"));
    let st = d.store();
    let a = st.add_account("google", "a").unwrap();
    assert!(!st.status(a).unwrap().complete(), "nothing has been checked yet");
    let (a, _sync) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    let problem = || st.status(a).unwrap().problem;
    let shows = |t: &'static str| move |p: Option<String>| p.is_some_and(|p| p.contains(t));
    type Case = (&'static str, fn(&mut fake_gmail::Mailbox));
    let cases: [Case; 4] = [
        ("did not answer", |m| m.faults.hang_all = true),
        ("internal error (503)", |m| m.faults.outage = Some(503)),
        ("slow down", |m| {
            m.faults.units_per_window = 1;
            m.faults.window = Some(Duration::from_millis(200));
        }),
        ("Sign in again", |m| {
            m.expire_access_tokens();
            m.faults.revoked = true;
        }),
    ];
    for (text, fault) in cases {
        fault(&mut s.lock());
        until(text, SOON, || shows(text)(problem())).await;
        let stale = st.status(a).unwrap().last_ok.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(st.status(a).unwrap().last_ok, Some(stale), "claimed a successful check during: {text}");
        s.lock().faults = Default::default();
        until("recovery", SOON, || problem().is_none() && st.status(a).unwrap().last_ok > Some(stale)).await;
        assert!(st.status(a).unwrap().last_error.unwrap().0.contains(text));
    }
    s.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_8_no_network_is_named() {
    let d = Dir::new("s8b");
    let st = d.store();
    let a = st.add_account("google", "a").unwrap();
    let _sync = Engine::start(st.clone(), a, gmail("http://127.0.0.1:9"), quick());
    until("offline", SOON, || st.status(a).unwrap().problem.is_some_and(|p| p.contains("Cannot reach"))).await;
}

async fn sync_9_a_rebuild_keeps_local_work(k: Kind) {
    let (s, d) = (k.start(1000).await, k.dir("s9"));
    let st = d.store();
    let (a, sync_) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    d.damage(&format!(
        "INSERT INTO outgoing(account, state, draft, changed, message_id, raw, send_at) VALUES
            ({a}, 'queued', 'x', 0, 'i', x'00', 0), ({a}, 'draft', 'y', 0, NULL, NULL, NULL)"
    ));
    st.rebuild(a).unwrap();
    until_same(&s, &st, a).await;
    drop(sync_);
    let kept = st.with_reader(|db| db.query_row("SELECT group_concat(draft, '') FROM outgoing", [], |r| r.get::<_, String>(0))).unwrap();
    assert_eq!(kept, "xy");
}

async fn sync_11_attachments_are_whole_or_explained(k: Kind) {
    let (s, d) = (k.start(200).await, k.dir("s11"));
    let st = d.store();
    let (a, sync_) = sync(&s, &st, "a");
    until_same(&s, &st, a).await;
    let all: Vec<(i64, String)> = st
        .with_reader(|db| {
            db.prepare("SELECT a.id, m.remote_id FROM attachment a JOIN message m ON m.id = a.message")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .unwrap();
    assert_eq!(all.len(), (0..200).filter(|i| has_attachment(*i)).count());
    let index: BTreeMap<String, u64> = (0..200).map(|i| (s.lock().known_as(i), i)).collect();
    let mut failures = 0;
    for (n, (id, message)) in all.iter().enumerate() {
        match n % 3 {
            0 => s.lock().faults.cut_attachments = 2,
            1 => s.lock().faults.short_attachments = 1,
            _ => s.lock().expire_attachment_ids(),
        }
        while let Err(e) = sync_.download_attachment(*id).await {
            failures += 1;
            assert!(e.contains("did not answer") || e.contains("expected"), "{e}");
            assert_eq!(st.attachment_data(*id).unwrap(), None, "a partial file was kept");
            assert_eq!(st.attachment(*id).unwrap().unwrap().error, Some(e));
        }
        assert!(st.attachment_data(*id).unwrap().unwrap() == attachment_bytes(index[message]));
    }
    println!("{} files after {failures} failed downloads", all.len());
    assert!(failures > all.len() / 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_through_the_browser() {
    let s = start(10).await;
    let flow = SignIn::start(app(&s.url), &["read"]).await.unwrap();
    let url = reqwest::Url::parse(&flow.url).unwrap();
    let q: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["code_challenge_method"], "S256");
    let (back, state) = (q["redirect_uri"].clone(), q["state"].clone());
    let done = tokio::spawn(flow.finish(Duration::from_secs(5)));
    // Another program guessing at the port gets nowhere.
    assert_eq!(reqwest::get(format!("{back}/?code=code-1&state=wrong")).await.unwrap().status(), 404);
    assert_eq!(reqwest::get(format!("{back}/?code=code-1&state={state}")).await.unwrap().status(), 200);
    assert_eq!(done.await.unwrap().unwrap(), "refresh-1");
    let g = gmail(&s.url);
    assert_eq!(g.address().await.unwrap(), "me@example.com");
    // An access token that stops working early is renewed without anyone noticing.
    s.lock().expire_access_tokens();
    assert_eq!(g.address().await.unwrap(), "me@example.com");
    s.lock().faults.revoked = true;
    s.lock().expire_access_tokens();
    assert!(matches!(g.address().await, Err(Error::SignIn(_))));
}

/// On a phone the system hands the browser's answer to the app.
#[tokio::test(flavor = "multi_thread")]
async fn sign_in_on_a_phone() {
    let s = start(10).await;
    let begin = || {
        let mut a = app(&s.url);
        a.client_id = "12-ab.apps.googleusercontent.com".into();
        let flow = SignIn::on_phone(a, &["read"]).unwrap();
        let q: BTreeMap<_, _> = reqwest::Url::parse(&flow.url).unwrap().query_pairs().into_owned().collect();
        assert_eq!(q["redirect_uri"], "com.googleusercontent.apps.12-ab:/oauth2redirect");
        assert!(q["code_challenge_method"] == "S256" && q["access_type"] == "offline");
        (flow, q["redirect_uri"].clone(), q["state"].clone())
    };
    let (flow, back, state) = begin();
    assert_eq!(flow.finish_with(&format!("{back}?state={state}&code=code-1")).await.unwrap(), "refresh-1");
    // Another app guessing gets nowhere, and neither does an answer for another address.
    let (flow, back, _) = begin();
    assert!(matches!(flow.finish_with(&format!("{back}?state=wrong&code=code-1")).await, Err(Error::SignIn(_))));
    let (flow, _, state) = begin();
    assert!(matches!(flow.finish_with(&format!("other:/x?state={state}&code=code-1")).await, Err(Error::SignIn(_))));
    let (flow, back, state) = begin();
    let e = flow.finish_with(&format!("{back}?state={state}&error=access_denied")).await;
    assert!(matches!(e, Err(Error::SignIn(e)) if e.contains("cancelled")));
    // This kind has nobody waiting for the browser.
    assert!(begin().0.finish(Duration::from_secs(5)).await.is_err());

    let flow = SignIn::microsoft_on_phone(app(&s.url), "app.inwatch.ios").unwrap();
    assert!(flow.url.contains("msauth.app.inwatch.ios%3A%2F%2Fauth"));
}

/// Seen on real Gmail: downloads used up the quota, and the list of messages barely moved.
async fn listing_is_not_held_up_by_downloads(k: Kind) {
    let n = if k == Kind::Gmail { 60_000 } else { 20_000 };
    let (s, d) = (k.start(n).await, k.dir("quota"));
    let st = d.store();
    let a = st.add_account("google", "a").unwrap();
    // Checking for mail 20 times a second would use up the limit by itself on a busy computer.
    let cfg = Config { poll: Duration::from_secs(1), ..quick() };
    let _sync = Engine::start(st.clone(), a, k.reader(&s.url, k.quota()), cfg);
    // The speed limit alone makes this take a while. If downloads went first, it would take many minutes.
    until("the whole list at the real speed limit", SOON * 2, || st.status(a).unwrap().messages == n as i64).await;
}

/// Google counts everything a person's devices do together, so being asked to slow down is ordinary.
/// It becomes a problem only when nothing has come through for a while.
#[tokio::test(flavor = "multi_thread")]
async fn being_asked_to_slow_down_is_no_problem_at_first() {
    let (s, d) = (start(100).await, Dir::new("patience"));
    let st = d.store();
    let a = st.add_account("google", "a").unwrap();
    let cfg = Config { patience: Duration::from_secs(4), ..quick() };
    let _sync = Engine::start(st.clone(), a, mail(&s), cfg);
    until_same(&s, &st, a).await;
    let begun = Instant::now();
    {
        let mut m = s.lock();
        m.faults.units_per_window = 1;
        m.faults.window = Some(Duration::from_millis(200));
    }
    until("a request is refused", SOON, || s.lock().over_quota > 0).await;
    until("a problem is shown", SOON, || st.status(a).unwrap().problem.is_some()).await;
    assert!(begun.elapsed() > Duration::from_secs(3), "shown too early: {:?}", begun.elapsed());
    s.lock().faults.units_per_window = u64::MAX;
    until("the problem is gone", SOON, || st.status(a).unwrap().problem.is_none()).await;
}

/// A service without a limit of its own here, such as IMAP. It may lock an account that signs in too often.
struct Refusing(Mail, Arc<std::sync::Mutex<Vec<Instant>>>);
impl MailProvider for Refusing {
    async fn position(&self) -> Result<Position> {
        self.1.lock().unwrap().push(Instant::now());
        Err(Error::RateLimited)
    }
    async fn labels(&self) -> Result<Vec<Label>> {
        self.0.labels().await
    }
    async fn list(&self, l: Option<&str>, p: Option<&str>) -> Result<Page> {
        self.0.list(l, p).await
    }
    async fn changes(&self, p: &Position) -> Result<Changes> {
        self.0.changes(p).await
    }
    async fn header(&self, id: &str, p: Priority) -> Result<Header> {
        self.0.header(id, p).await
    }
    async fn content(&self, id: &str, p: Priority) -> Result<Content> {
        self.0.content(id, p).await
    }
    async fn attachment(&self, m: &str, id: &str, p: Priority) -> Result<Vec<u8>> {
        self.0.attachment(m, id, p).await
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_refuses_a_sign_in_is_not_asked_more_often() {
    let (s, d) = (start(10).await, Dir::new("refusing"));
    let st = d.store();
    let a = st.add_account("imap", "a").unwrap();
    let asked = Arc::default();
    let cfg = Config { poll: Duration::from_millis(500), watchdog: Duration::from_secs(60), ..quick() };
    let _sync = Engine::start(st.clone(), a, Refusing(mail(&s), Arc::clone(&asked)), cfg);
    tokio::time::sleep(Duration::from_secs(8)).await;
    // After 1, 2, 4 and then 4 seconds.
    let l = asked.lock().unwrap();
    let waits: Vec<_> = l.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(waits.len() >= 2 && waits.iter().zip([1, 2, 4]).all(|(w, least)| *w >= Duration::from_secs(least)), "{waits:?}");
}

for_every_service! {
    first_sync_and_ordinary_changes,
    sync_1_killed_during_a_thousand_batches,
    sync_2_a_rejected_position_repairs_itself_once,
    sync_3_broken_messages_are_set_aside_and_retried,
    sync_4_silence_outages_and_lost_network_recover_alone,
    sync_4_the_watchdog_restarts_a_stuck_or_crashed_job,
    sync_5_a_stuck_folder_or_account_delays_nothing_else,
    sync_6_random_local_damage_is_repaired,
    sync_7_counts_always_add_up,
    sync_8_status_states_the_facts,
    sync_9_a_rebuild_keeps_local_work,
    sync_11_attachments_are_whole_or_explained,
    listing_is_not_held_up_by_downloads,
}
