//! Each test replays a failure from docs/reliability.md.
use fake_gmail::{Server, id_of, start};
use m0_sync::{Api, How, Position, Store};
use std::{
    collections::HashSet,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

struct Tmp(PathBuf);
impl Tmp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("inwatch-m0-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
    fn db(&self) -> PathBuf {
        self.0.join("t.db")
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn api(s: &Server) -> Api {
    Api::new(&s.url, Duration::from_millis(400))
}
fn assert_same(s: &Server, st: &Store) {
    let remote: HashSet<String> = s.lock().live().map(id_of).collect();
    assert!(st.ids() == remote, "local and server IDs differ");
    // Labels too, for everything that was fetched.
    let m = s.lock();
    let mut q = st
        .db
        .prepare("SELECT id,labels FROM msg WHERE state='done'")
        .unwrap();
    let rows = q
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    let base = u64::from_str_radix(&id_of(0), 16).unwrap();
    for (id, labels) in rows.map(Result::unwrap) {
        let i = u64::from_str_radix(&id, 16).unwrap() - base;
        let want = format!(
            "[{}]",
            m.labels_of(i)
                .iter()
                .map(|l| format!("\"{l}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(labels, want, "labels of {id}");
    }
}

#[test]
fn empty_position_cannot_be_built() {
    for s in ["", "0", " ", "abc", "-1"] {
        assert_eq!(Position::parse(s), None);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_apply_and_an_expired_position_repairs_itself() {
    let (s, t) = (start(5000, 0).await, Tmp::new("expire"));
    let mut st = Store::open(&t.db()).unwrap();
    let a = api(&s);
    assert_eq!(st.sync(&a, 16, 500).await.unwrap().fetched, 5000);
    s.lock().deliver(20);
    s.lock().delete(10..1300);
    s.lock().mark_read(7);
    let r = st.sync(&a, 16, 500).await.unwrap();
    assert_eq!((r.fetched, r.removed, r.resynced), (20, 1290, false));
    assert_same(&s, &st);

    s.lock().deliver(30);
    s.lock().delete(2000..2500);
    s.lock().mark_read(8);
    s.lock().expire_history();
    let before = s.lock().requests["history.list"];
    assert!(st.sync(&a, 16, 500).await.unwrap().resynced);
    assert_eq!(
        s.lock().requests["history.list"],
        before + 1,
        "the rejected request was repeated"
    );
    assert_same(&s, &st);
    assert!(!st.sync(&a, 16, 500).await.unwrap().resynced);
}

#[tokio::test(flavor = "multi_thread")]
async fn fifty_bad_messages_do_not_block_ten_thousand() {
    let (s, t) = (start(10_000, 0).await, Tmp::new("poison"));
    {
        let mut m = s.lock();
        m.faults.hang_ids = (0..25).map(|i| id_of(9000 + i * 11)).collect();
        m.faults.error_ids = (0..25).map(|i| id_of(5000 + i * 13)).collect();
    }
    let mut st = Store::open(&t.db()).unwrap();
    let r = st.sync(&api(&s), 16, 500).await.unwrap();
    assert_eq!((r.fetched, r.set_aside), (9950, 50));
    assert_same(&s, &st);
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_sync_always_recovers() {
    let (s, t) = (start(40_000, 0).await, Tmp::new("kill-sync"));
    let mut kills = 0;
    for n in 0..60u64 {
        let mut c = Command::new(env!("CARGO_BIN_EXE_m0-sync"))
            .args([&s.url, t.db().to_str().unwrap(), "sync"])
            .spawn()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(15 + n * 37 % 120)).await;
        kills += c.try_wait().unwrap().is_none() as u32;
        let _ = c.kill();
        c.wait().unwrap();
        let mut m = s.lock();
        m.deliver(5);
        m.delete(n * 60..n * 60 + 20);
        m.mark_read(4000 + n);
        if n % 15 == 14 {
            m.expire_history();
        }
    }
    let mut st = Store::open(&t.db()).unwrap();
    st.sync(&api(&s), 16, 500).await.unwrap();
    assert_same(&s, &st);
    println!("killed mid-run {kills} of 60 times");
    assert!(kills >= 50, "too few kills to prove anything");
}

#[tokio::test(flavor = "multi_thread")]
async fn sending_works_while_all_reads_hang() {
    let (s, t) = (start(1000, 0).await, Tmp::new("send-hang"));
    s.lock().faults.hang_reads = true;
    let path = t.db();
    let st = Store::open(&path).unwrap();
    let a = api(&s);
    let b = a.clone();
    let sync =
        tokio::spawn(
            async move { while Store::open(&path).unwrap().sync(&b, 4, 50).await.is_err() {} },
        );
    st.enqueue("x@inwatch.invalid").unwrap();
    let start = Instant::now();
    st.flush(&a, How::Draft).await.unwrap();
    assert_eq!(st.outbox("confirmed"), 1);
    assert!(start.elapsed() < Duration::from_secs(1));
    sync.abort();
}

/// Loses requests and replies at random points while the sender is being killed.
async fn send_trial(how: How, name: &str) -> (usize, i64) {
    const N: i64 = 6000;
    let (s, t) = (start(10, 0).await, Tmp::new(name));
    let st = Store::open(&t.db()).unwrap();
    for i in 0..N {
        st.enqueue(&format!("m{i}@inwatch.invalid")).unwrap();
    }
    let mode = if matches!(how, How::Direct) {
        "direct"
    } else {
        "draft"
    };
    let (mut n, mut kills) = (0u64, 0);
    let begin = Instant::now();
    while st.outbox("queued") + st.outbox("submitting") > 0 {
        assert!(
            begin.elapsed() < Duration::from_secs(60),
            "sender did not finish"
        );
        n += 1;
        {
            let mut m = s.lock();
            m.faults.drop_send_replies = (n % 3 == 0) as u32;
            m.faults.drop_send_requests = (n % 4 == 0) as u32;
        }
        let mut c = Command::new(env!("CARGO_BIN_EXE_m0-sync"))
            .args([&s.url, t.db().to_str().unwrap(), mode])
            .spawn()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(if n % 8 == 0 {
            600
        } else {
            12 + n * 53 % 60
        }))
        .await;
        kills += c.try_wait().unwrap().is_none() as u32;
        let _ = c.kill();
        c.wait().unwrap();
    }
    let m = s.lock();
    let unique: HashSet<_> = m.sent.iter().map(|x| x.rfc_id.clone()).collect();
    assert_eq!(unique.len(), m.sent.len(), "a message was sent twice");
    let uncertain = st.outbox("uncertain");
    assert_eq!(st.outbox("confirmed") + uncertain, N);
    assert!(m.sent.len() as i64 >= st.outbox("confirmed"));
    println!(
        "{how:?}: killed {kills} times, {} sent once, {uncertain} need a decision",
        m.sent.len()
    );
    assert!(kills >= 20, "too few kills to prove anything");
    (m.sent.len(), uncertain)
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_send_never_duplicates() {
    send_trial(How::Direct, "direct").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_send_never_duplicates_and_needs_no_decision() {
    assert_eq!(send_trial(How::Draft, "draft").await, (6000, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unfindable_send_is_held_not_repeated() {
    let (s, t) = (start(10, 0).await, Tmp::new("uncertain"));
    s.lock().faults.drop_send_replies = 1;
    s.lock().faults.hide_from_search = true;
    let st = Store::open(&t.db()).unwrap();
    st.enqueue("y@inwatch.invalid").unwrap();
    for _ in 0..5 {
        st.flush(&api(&s), How::Draft).await.unwrap();
    }
    assert_eq!((st.outbox("uncertain"), s.lock().sent.len()), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limits_slow_sync_but_lose_nothing() {
    let (s, t) = (start(2000, 0).await, Tmp::new("quota"));
    s.lock().faults.units_per_window = 6000;
    s.lock().faults.window = Some(Duration::from_millis(500));
    let mut st = Store::open(&t.db()).unwrap();
    let r = st.sync(&api(&s), 16, 500).await.unwrap();
    assert_eq!((r.fetched, r.set_aside), (2000, 0));
    assert_same(&s, &st);
}

/// The December failure at full size. Run with `--ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes most of a minute"]
async fn three_hundred_thousand_messages_with_a_mass_delete() {
    let (s, t) = (start(300_000, 0).await, Tmp::new("full"));
    let run = |ms: u64| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_m0-sync"))
            .args([&s.url, t.db().to_str().unwrap(), "sync"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(ms));
        assert!(
            c.try_wait().unwrap().is_none(),
            "finished before it was killed"
        );
        c.kill().unwrap();
        c.wait().unwrap();
    };
    for ms in [300, 300, 1500, 1500] {
        run(ms);
    }
    let listed = s.lock().requests["messages.list"];
    println!("listing took {listed} requests, and needs 600 uninterrupted");
    assert!(listed <= 604, "a kill restarted the listing");
    let kept = Store::open(&t.db()).unwrap().count("done");
    let before = s.lock().requests["messages.get"];
    s.lock().delete(20_000..149_000);
    let begin = Instant::now();
    let mut st = Store::open(&t.db()).unwrap();
    let r = st.sync(&api(&s), 16, 500).await.unwrap();
    println!(
        "kept {kept} after 4 kills, then removed {} and fetched {} in {:?}",
        r.removed,
        r.fetched,
        begin.elapsed()
    );
    assert_same(&s, &st);
    assert_eq!(st.count("done"), 171_000);
    let wasted = before - kept as u64;
    println!("downloads repeated because of the kills: {wasted}");
    assert!(wasted < 4 * 200);
    let quiet = Instant::now();
    st.sync(&api(&s), 16, 500).await.unwrap();
    println!("check with nothing new: {:?}", quiet.elapsed());
}
