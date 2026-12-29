//! A limit on old mail in a large mailbox. Run with `--ignored`; it takes most of a minute.
mod common;
use common::*;
use inwatch_core::{
    keep::Round,
    store::{Key, Store, now_ms},
};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn a_limit_on_a_large_mailbox_never_holds_anybody_up() {
    let d = Dir::new("keep-size");
    let st = Store::open(&d.db(), &Key(KEY)).unwrap();
    st.add_account("google", "me@example.com").unwrap();
    // A message every 10 minutes: 100,000 of them reach back almost two years.
    d.damage(&format!(
        "INSERT INTO label(id, account, remote_id, name) VALUES(1, 1, 'INBOX', 'INBOX');
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
         INSERT INTO message(id, account, remote_id, stage, date, thread, sender, recipients, subject, snippet)
         SELECT i, 1, printf('%016x', i), 2, {} - i * 600000, printf('%016x', i), 'Sender', 'Me', 'Subject ' || i, 'A preview' FROM n;
         INSERT INTO membership SELECT 1, id, date, unread FROM message;
         INSERT INTO content SELECT id, hex(randomblob(2500)), NULL FROM message;
         DELETE FROM search_todo;",
        now_ms()
    ));
    st.with_reader(|db| db.query_row("SELECT count(*) FROM content", [], |r| r.get::<_, i64>(0))).unwrap();
    let before = st.space().unwrap();
    let round = |what: &str| {
        let (mut steps, mut slowest, begun, mut round) = (0, Duration::ZERO, Instant::now(), Round::default());
        loop {
            let t = Instant::now();
            let more = st.keep_some(&mut round).unwrap() || st.free_some().unwrap();
            slowest = slowest.max(t.elapsed());
            steps += 1;
            if !more {
                break;
            }
        }
        println!("{what}: {steps} steps, {:?}, the slowest {slowest:?}", begun.elapsed());
        begun.elapsed()
    };
    round("without a limit");
    st.set_keep_days(Some(90)).unwrap();
    round("90 days");
    let left: i64 = st.with_reader(|db| db.query_row("SELECT count(*) FROM content", [], |r| r.get(0))).unwrap();
    assert!((12_900..=12_961).contains(&left), "{left}");
    let after = st.space().unwrap();
    println!("{before:?} {after:?}");
    assert!(after.used < before.used / 3 && after.on_disk < before.on_disk / 2);
    assert!(round("the same again") < Duration::from_secs(5));
    st.set_keep_days(None).unwrap();
    round("everything again");
    let s = st.status(1).unwrap();
    assert_eq!(s.content_left + left, 100_000);
    let t = Instant::now();
    let l = st.todo(1, 0, 100).unwrap();
    println!("choosing 100 messages: {:?}", t.elapsed());
    assert!(l.windows(2).all(|w| w[0].id < w[1].id) && l.len() == 100, "newest first");
}
