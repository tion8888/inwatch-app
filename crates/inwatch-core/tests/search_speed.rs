//! The plan's search targets, at full size: the first results within 200 ms, and exactly the right ones.
mod common;
use common::*;
use inwatch_core::{
    search::Search,
    store::{Key, Store},
};
use std::time::{Duration, Instant};

/// Always the same numbers, spread like words are in real mail: few are common, most are rare.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn word(&mut self) -> u64 {
        let x = (self.next() % (1 << 30)) as f64 / (1u64 << 30) as f64;
        (60_000f64.powf(x)) as u64
    }
}
/// An invented word for each number.
fn word(mut n: u64) -> String {
    const PARTS: [&str; 40] = [
        "ba", "ce", "di", "fo", "gu", "ha", "jel", "kin", "lor", "mus", "na", "pe", "ri", "so", "tu", "va", "wen", "xi", "yor", "zu",
        "bra", "cle", "dri", "flo", "gru", "sta", "tre", "pli", "sho", "thu", "an", "er", "in", "on", "un", "ster", "ment", "tion", "able",
        "ing",
    ];
    let mut s = String::new();
    loop {
        s += PARTS[(n % 40) as usize];
        n /= 40;
        if n == 0 {
            return s;
        }
    }
}

/// INWATCH_MESSAGES makes it smaller while working on it.
#[test]
#[ignore = "takes some minutes, almost all of them to build the mailbox"]
fn searches_are_fast_and_right_with_300_000_messages() {
    let total: i64 = std::env::var("INWATCH_MESSAGES").ok().and_then(|n| n.parse().ok()).unwrap_or(300_000);
    let d = Dir::new("search-speed");
    let st = Store::open(&d.db(), &Key(KEY)).unwrap();
    st.add_account("google", "me@example.com").unwrap();
    st.add_account("microsoft", "me@example.org").unwrap();
    let t = Instant::now();
    let mut dice = Dice(7);
    let mut build = || -> rusqlite::Result<()> {
        let mut db = rusqlite::Connection::open(d.db())?;
        db.execute_batch(&format!("PRAGMA key = \"x'{}'\"; PRAGMA synchronous = OFF", "07".repeat(32)))?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "INSERT INTO label(id, account, remote_id, name) VALUES(1, 1, 'INBOX', 'I'), (2, 2, 'INBOX', 'I'), (3, 1, 'SPAM', 'S'), (4, 1, 'Label_1', 'Rare');",
        )?;
        {
            let mut message = tx.prepare(
                "INSERT INTO message(id, account, remote_id, stage, unread, date, thread, sender, recipients, subject, snippet, message_id, size)
                 VALUES(?1, ?2, printf('%016x', ?1), 2, ?1 % 5 = 0, ?1 * 60000, printf('%016x', ?1), ?3, 'Me <me@example.com>', ?4, 'A preview', '<' || ?1 || '@x>', 9)",
            )?;
            let mut content = tx.prepare("INSERT INTO content(message, text, html) VALUES(?, ?, NULL)")?;
            let mut member = tx.prepare("INSERT INTO membership SELECT ?2, id, date, unread FROM message WHERE id = ?1")?;
            for i in 1..=total {
                let mut text = |n: u64| (0..n).map(|_| word(dice.word())).collect::<Vec<_>>().join(" ");
                let subject = text(6);
                let mut body = text(20 + (i as u64 * 7919) % 400);
                if i % 1000 == 3 {
                    body += " the zebrafinch contract, signed";
                }
                if i == 77 {
                    body += " platypusnumberone";
                }
                let account = if i % 10 == 0 { 2 } else { 1 };
                let who = (i * i) % 4001;
                message.execute((i, account, format!("{} {} <p{who}@example.com>", word(who as u64), word(who as u64 * 7)), subject))?;
                content.execute((i, body))?;
                member.execute((i, if i % 97 == 0 && account == 1 { 3 } else { account }))?;
                if i % 5000 == 1 {
                    member.execute((i, 4))?;
                }
            }
        }
        tx.commit()
    };
    build().unwrap();
    println!("built in {:?}", t.elapsed());
    let (t, before) = (Instant::now(), std::fs::metadata(d.db()).unwrap().len());
    while st.index_some().unwrap() {}
    let took = t.elapsed();
    drop(st); // Moves everything into the main file.
    let after = std::fs::metadata(d.db()).unwrap().len();
    println!("indexed in {took:?}, {:?} each; mail {} MB, with indexes {} MB", took / total as u32, before >> 20, after >> 20);

    let st = Store::open(&d.db(), &Key(KEY)).unwrap();
    let words = |t: &str| Search { text: t.into(), ..Search::default() };
    let common = word(2);
    let spam = |i: &i64| i % 97 == 0 && i % 10 != 0;
    let zebra: Vec<i64> = (1..=total).filter(|i| i % 1000 == 3 && !spam(i)).rev().collect();
    let cases: Vec<(&str, Search, Option<Vec<i64>>)> = vec![
        ("a rare word", words("zebrafinch"), Some(zebra.clone())),
        ("part of a rare word", words("ebrafin"), Some(zebra.clone())),
        ("a phrase", words("\"zebrafinch contract\""), Some(zebra.clone())),
        ("one message", words("platypusnumberone"), Some(vec![77])),
        ("nothing", words("quixoticaardvark"), Some(vec![])),
        ("a very common word", words(&common), None),
        ("two common words", words(&format!("{common} {}", word(3))), None),
        ("a common and a rare word", words(&format!("{common} zebrafinch")), None),
        ("two letters", words("st"), None),
        ("three common letters", words("ing"), None),
        ("a phrase of common words", words(&format!("\"{} {}\"", word(2), word(3))), None),
        ("a common word from one person", Search { from: "p17@".into(), ..words("ing") }, None),
        ("everything from one person", Search { from: "p17@".into(), ..Search::default() }, None),
        ("a common word under a rare label", Search { label: Some("Label_1".into()), ..words("ing") }, None),
        ("a rare label alone", Search { label: Some("Label_1".into()), ..Search::default() }, None),
        ("a common word in the small account", Search { account: Some(2), ..words("ing") }, None),
        ("a common word in the oldest day", Search { before: Some(86_400_000), ..words("ing") }, None),
        ("a common word in spam", Search { label: Some("SPAM".into()), ..words("ing") }, None),
        ("a common word, flagged", Search { flagged: true, ..words("ing") }, None),
        ("letters that never meet", words("tionquix"), None),
    ];
    let mut slow = vec![];
    for (name, q, right) in cases {
        let t = Instant::now();
        let found = st.search(&q, None, 50, || true).unwrap();
        let first = t.elapsed();
        let mut l: Vec<Duration> = (0..20)
            .map(|_| {
                let t = Instant::now();
                st.search(&q, None, 50, || true).unwrap();
                t.elapsed()
            })
            .collect();
        l.sort();
        println!("{name}: {} found, first {first:?}, 95% {:?}", found.hits.len(), l[18]);
        if l[18] > Duration::from_millis(200) {
            slow.push(name);
        }
        if let Some(right) = right {
            let (mut got, mut next) = (vec![], None);
            loop {
                let f = st.search(&q, next, 50, || true).unwrap();
                got.extend(f.hits.iter().map(|h| h.message));
                next = f.next;
                if next.is_none() {
                    break;
                }
            }
            assert_eq!(got, right, "{name}");
        }
    }
    assert_eq!(slow, [""; 0]);
}

/// Whatever the person saves has to get through while a first sync fills the index: headers first, then
/// every message again with its text.
#[test]
#[ignore = "takes some minutes"]
fn nothing_waits_long_while_mail_is_indexed() {
    let total: i64 = std::env::var("INWATCH_MESSAGES").ok().and_then(|n| n.parse().ok()).unwrap_or(120_000);
    let d = Dir::new("search-waits");
    let st = d.store();
    st.add_account("google", "me@example.com").unwrap();
    let mut db = rusqlite::Connection::open(d.db()).unwrap();
    db.busy_timeout(Duration::from_secs(60)).unwrap();
    db.execute_batch(&format!("PRAGMA key = \"x'{}'\"; PRAGMA synchronous = OFF", "07".repeat(32))).unwrap();
    let mut dice = Dice(9);
    let mut text = |n: u64| (0..n).map(|_| word(dice.word())).collect::<Vec<_>>().join(" ");
    let (stop, begun) = (std::sync::atomic::AtomicBool::new(false), Instant::now());
    let mut waits: Vec<Duration> = std::thread::scope(|s| {
        let probe = s.spawn(|| {
            let mut l = vec![];
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let t = Instant::now();
                st.set_setting("probe", "x").unwrap();
                l.push(t.elapsed());
                std::thread::sleep(Duration::from_millis(5));
            }
            l
        });
        for round in ["headers", "texts"] {
            // The newest first, as sync brings them.
            for from in (0..total).step_by(500) {
                let tx = db.transaction().unwrap();
                for i in (total - from - 499).max(1)..=total - from {
                    if round == "headers" {
                        tx.prepare_cached("INSERT INTO message(id, account, remote_id, stage) VALUES(?1, 1, printf('%016x', ?1), 0)")
                            .unwrap()
                            .execute([i])
                            .unwrap();
                        tx.prepare_cached("UPDATE message SET stage = 1, date = id * 60000, sender = ?2, recipients = 'Me <me@example.com>', subject = ?3 WHERE id = ?1")
                            .unwrap().execute((i, format!("{} <p{}@example.com>", word(i as u64 % 4001), i % 4001), text(6))).unwrap();
                    } else {
                        tx.prepare_cached("INSERT INTO content(message, text, html) VALUES(?, ?, NULL)")
                            .unwrap()
                            .execute((i, text(20 + (i as u64 * 7919) % 400)))
                            .unwrap();
                    }
                }
                tx.commit().unwrap();
                while st.index_some().unwrap() {}
            }
            println!("{round} after {:?}", begun.elapsed());
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        probe.join().unwrap()
    });
    waits.sort_unstable();
    let at = |p: usize| waits[(waits.len() * p / 1000).min(waits.len() - 1)];
    println!("{} saves, median {:?}, 99% {:?}, 99.9% {:?}, longest {:?}", waits.len(), at(500), at(990), at(999), waits.last().unwrap());
    println!("longest ones: {:?}", waits.iter().rev().take(8).collect::<Vec<_>>());
    assert!(*waits.last().unwrap() < Duration::from_secs(1) * SLOW);
}
