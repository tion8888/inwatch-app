//! Removing an account from this computer.
mod common;
use common::*;
use inwatch_core::{
    compose::{Address, Draft, File},
    leaving::{Kind as Only, Refused},
    rules::{Conditions, Rule},
    store::Store,
    sync::{Config, Engine},
};
use std::sync::Arc;

fn count(st: &Store, q: &str) -> i64 {
    st.with_reader(|db| db.query_row(q, [], |r| r.get(0))).unwrap()
}
/// Every table that names an account, and how many rows this one has.
fn rows_of(st: &Store, a: i64) -> Vec<(String, i64)> {
    let tables: Vec<String> = st
        .with_reader(|db| {
            db.prepare(
                "SELECT DISTINCT t.name FROM sqlite_schema t, pragma_table_info(t.name) c WHERE t.type = 'table' AND c.name = 'account'",
            )?
            .query_map([], |r| r.get(0))?
            .collect()
        })
        .unwrap();
    assert!(tables.len() > 12, "{tables:?}");
    tables.into_iter().map(|t| (t.clone(), count(st, &format!("SELECT count(*) FROM {t} WHERE account = {a}")))).collect()
}
fn draft(subject: &str) -> Draft {
    Draft {
        from: Address { name: "Me".into(), address: "me@example.com".into() },
        subject: subject.into(),
        text: "words".into(),
        ..Default::default()
    }
}
fn finish(st: &Store) {
    for a in st.leaving().unwrap() {
        while st.leave_some(a).unwrap() {}
    }
}
fn keys(st: &Store, a: i64) -> Vec<String> {
    st.only_here(a).unwrap().into_iter().map(|x| x.key).collect()
}

/// Two accounts with mail, and something of every kind that exists only here in the first one.
async fn two(name: &str) -> (Dir, Arc<Store>, i64, i64) {
    let (s1, s2) = (Kind::Gmail.start(1300).await, Kind::Gmail.start(900).await);
    let d = Kind::Gmail.dir(name);
    let st = d.store();
    let (a, b) = (st.add_account("google", "me@example.com").unwrap(), st.add_account("google", "b@example.com").unwrap());
    {
        let _one = Engine::start(st.clone(), a, mail(&s1), Config::default());
        let _two = Engine::start(st.clone(), b, mail(&s2), Config::default());
        until("both", SOON * 4, || [a, b].iter().all(|x| st.status(*x).unwrap().complete() && st.status(*x).unwrap().content_left == 0))
            .await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let m: Vec<i64> = st
        .with_reader(|db| {
            db.prepare("SELECT id FROM message WHERE account = ? ORDER BY id LIMIT 2")?.query_map([a], |r| r.get(0))?.collect()
        })
        .unwrap();
    st.change(&m[..1], &["STARRED"], &[]).unwrap();
    st.snooze(&m[1..], 9_000_000_000_000).unwrap();
    st.new_draft(a, &draft("a draft")).unwrap();
    st.set_signature(a, "me@example.com", Some("<b>me</b>")).unwrap();
    st.set_setting(&format!("account.{a}.name"), "x").unwrap();
    st.set_setting(&format!("account.{b}.name"), "y").unwrap();
    let when = Conditions { from: vec!["ann".into()], ..Default::default() };
    st.save_rule(None, a, Rule { name: "a rule".into(), enabled: true, when, remove: vec!["INBOX".into()], ..Default::default() })
        .unwrap()
        .unwrap();
    d.damage(&format!(
        "INSERT INTO calendar(id, account, remote_id, name, color, zone, main, own, can_edit, reminders, lists_times, always_tells)
             VALUES(70, {a}, 'c', 'C', '', 'UTC', 1, 1, 1, '[]', 0, 0);
         INSERT INTO event(calendar, remote_id, kind, removed, starts, ends, asks, updated, generation, data) VALUES(70, 'e', 0, 0, 1, 2, 0, 0, 0, '{{}}');
         INSERT INTO event_change(calendar, kind, key, fields, tell, since) VALUES(70, 'create', 'k', '{{\"title\":\"Lunch\"}}', 0, 1);"
    ));
    assert!(st.only_here(a).unwrap().iter().any(|x| x.kind == Only::CalendarChange && x.title == "Lunch"));
    (d, st, a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_account_leaves_nothing_and_the_other_one_stays() {
    let (_d, st, a, b) = two("leave").await;
    let other = rows_of(&st, b);
    let kinds: Vec<Only> = st.only_here(a).unwrap().iter().map(|x| x.kind).collect();
    for k in [Only::Draft, Only::MailChange, Only::Snooze, Only::Signature, Only::Rule, Only::CalendarChange] {
        assert!(kinds.contains(&k), "{k:?} is missing in {kinds:?}");
    }
    assert!(st.only_here(b).unwrap().is_empty());
    assert_eq!(st.begin_leaving(a, &keys(&st, a)).unwrap(), Ok(()));
    assert_eq!(st.accounts().unwrap().iter().map(|x| x.0).collect::<Vec<_>>(), [b], "it is gone from view at once");
    assert!(st.places().unwrap().iter().all(|p| p.account == b));
    finish(&st);
    assert!(rows_of(&st, a).iter().all(|x| x.1 == 0), "{:?}", rows_of(&st, a));
    assert_eq!(rows_of(&st, b), other);
    for (q, n) in [
        ("SELECT count(*) FROM account", 1),
        ("SELECT count(*) FROM message", 900),
        ("SELECT count(*) FROM content", 900),
        ("SELECT count(*) FROM search_doc WHERE message NOT IN (SELECT id FROM message)", 0),
        ("SELECT count(*) FROM setting WHERE name LIKE 'account.%.name'", 1),
        ("SELECT count(*) FROM pragma_foreign_key_check", 0),
    ] {
        assert_eq!(count(&st, q), n, "{q}");
    }
    let new = st.add_account("google", "me@example.com").unwrap();
    assert!(new > a && new > b, "an ID is never used twice");
    // The highest one, which SQLite would give away again.
    assert_eq!(st.begin_leaving(new, &[]).unwrap(), Ok(()));
    finish(&st);
    assert_eq!(st.add_account("google", "c@example.com").unwrap(), new + 1);
    assert_eq!(st.add_account("google", "c@example.com").unwrap(), new + 1, "adding it again finds it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_cut_short_is_finished_later() {
    let (d, st, a, b) = two("leave-crash").await;
    assert_eq!(st.begin_leaving(a, &keys(&st, a)).unwrap(), Ok(()));
    assert!(st.leave_some(a).unwrap());
    let left = count(&st, "SELECT count(*) FROM message");
    assert!(left > 900 && left < 2200, "{left}");
    drop(st);
    let st = d.store();
    assert_eq!((st.leaving().unwrap(), st.accounts().unwrap().len()), (vec![a], 1));
    // Added again before the rest is gone: it starts from nothing.
    let new = st.add_account("google", "me@example.com").unwrap();
    assert!(new > b && st.leaving().unwrap().is_empty());
    assert_eq!((count(&st, "SELECT count(*) FROM message"), st.status(new).unwrap().messages), (900, 0));
    assert!(!st.leave_some(b).unwrap(), "only an account that is leaving loses anything");
    assert_eq!(st.status(b).unwrap().messages, 900);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_that_the_person_was_not_shown() {
    let d = Kind::Gmail.dir("leave-new");
    let st = d.store();
    let a = st.add_account("google", "me@example.com").unwrap();
    let first = st.new_draft(a, &draft("first")).unwrap();
    let shown = keys(&st, a);
    let refused = |shown: &[String]| match st.begin_leaving(a, shown).unwrap() {
        Err(Refused::More(l)) => l.into_iter().map(|x| x.title).collect::<Vec<_>>(),
        x => panic!("{x:?}"),
    };
    let second = st.new_draft(a, &draft("second")).unwrap();
    assert_ne!(first, second);
    assert_eq!(refused(&shown), ["first", "second"]);
    let shown = keys(&st, a);
    st.save_draft(first, &draft("first")).unwrap();
    assert_eq!(keys(&st, a), shown, "saved again as it was");
    // Edited, or given a file, since it was shown.
    st.save_draft(first, &draft("first, longer")).unwrap();
    refused(&shown);
    let shown = keys(&st, a);
    let f = File { name: "f.txt".into(), mime: "text/plain".into(), content_id: None, data: b"file words".to_vec() };
    st.add_file(first, &f).unwrap();
    refused(&shown);
    assert_eq!(st.accounts().unwrap().len(), 1);

    // A copy works without recipients, and has the file.
    let copy = String::from_utf8(st.copy_of_outgoing(first).unwrap().unwrap()).unwrap();
    assert!(copy.contains("Subject: first, longer") && copy.contains("f.txt"), "{copy}");

    // While the service may be sending it, it never goes, shown or not.
    let mut to = draft("on its way");
    to.to = vec![Address { name: String::new(), address: "x@example.com".into() }];
    let id = st.new_draft(a, &to).unwrap();
    st.send(id, 0).unwrap();
    assert_eq!(st.only_here(a).unwrap().last().unwrap().kind, Only::Unsent);
    d.damage("UPDATE outgoing SET state = 'submitting', remote_draft = 'r' WHERE state = 'queued'");
    assert_eq!(st.begin_leaving(a, &keys(&st, a)).unwrap(), Err(Refused::Sending));
    d.damage("UPDATE outgoing SET state = 'uncertain' WHERE state = 'submitting'");
    assert_eq!(st.begin_leaving(a, &keys(&st, a)).unwrap(), Ok(()));
    finish(&st);
    assert_eq!(
        count(&st, "SELECT (SELECT count(*) FROM outgoing) + (SELECT count(*) FROM outgoing_file) + (SELECT count(*) FROM account)"),
        0
    );
}
