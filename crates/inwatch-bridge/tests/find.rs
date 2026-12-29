//! Search, rules and snooze as the window uses them, against both fake services.
use inwatch_bridge::*;
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ME: &str = "someone@example.com";

struct Quiet;
impl Listener for Quiet {
    fn changed(&self) {}
}
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(40), "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}
fn words(text: &str) -> SearchQuery {
    SearchQuery {
        text: text.into(),
        account: None,
        label: None,
        from: String::new(),
        to: String::new(),
        since: None,
        before: None,
        with_files: false,
        unread: false,
        flagged: false,
    }
}
fn letter(from: &str, subject: &str, body: &str) -> String {
    format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{subject}@example.com>\r\nContent-Type: text/plain\r\n\r\n{body}\r\n"
    )
}

fn a_day(microsoft: bool) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(async { if microsoft { fake_gmail::start_graph(50).await } else { fake_gmail::start(50).await } });
    {
        let mut m = server.lock();
        (m.may_send, m.may_change, m.on_time) = (true, true, true);
        m.address = ME.into();
        m.receive(&letter("Ana Example <ana@acme.example>", "Plans", "the zebrafinch budget"));
    }
    let dir = std::env::temp_dir().join(format!("inwatch-find-{microsoft}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let servers = HashMap::from([(ME.to_string(), server.url.clone())]);
    let core = Core::open(dir.join("mail.db").to_str().unwrap().into(), vec![1; 32], servers, Box::new(Quiet)).unwrap();
    let (provider, registration) = if microsoft {
        ("microsoft", "app".to_string())
    } else {
        let url = &server.url;
        (
            "google",
            format!(r#"{{"installed":{{"client_id":"app","client_secret":"public","auth_uri":"{url}/auth","token_uri":"{url}/token"}}}}"#),
        )
    };
    let a = core.add_account(provider.into(), ME.into()).unwrap();
    core.connect(a, registration, "refresh-3".into()).unwrap();
    until("everything to be searchable", || core.accounts().unwrap()[0].complete && core.unsearched(None).unwrap()[0].complete);

    // Search, page by page
    let p = core.search(words("ebrafin"), None, 10).unwrap().unwrap();
    assert_eq!((p.hits.len(), p.next), (1, None));
    let hit = |t: &str, hit| Piece { text: t.into(), hit };
    assert_eq!(p.hits[0].excerpt, [hit("the z", false), hit("ebrafin", true), hit("ch budget", false)]);
    assert_eq!(mark_hits("plan".into(), "Plans".into()), [hit("Plan", true), hit("s", false)]);
    let p = core.search(words("body"), None, 7).unwrap().unwrap();
    let q = core.search(words("body"), p.next, 7).unwrap().unwrap();
    assert!(p.hits.len() == 7 && q.hits.len() == 7 && q.hits[0].date <= p.hits[6].date);
    let m = core.search(words("zebrafinch"), None, 1).unwrap().unwrap().hits[0].message;
    let there = rt.block_on(core.search_at_service(words("zebrafinch"), 20)).unwrap();
    assert_eq!((there.messages, there.problems.len()), (vec![m], 0));

    // A rule, tried first and then saved
    let when = RuleConditions { from: vec!["acme.example".into()], to: vec![], subject: vec![], words: vec![], with_files: false };
    let rule = MailRule { name: "Ana".into(), enabled: true, when, add: vec!["TRASH".into()], remove: vec![], stop: false };
    assert_eq!(core.rule_matches(a, rule.clone()).unwrap(), [m]);
    let nothing = MailRule { add: vec![], ..rule.clone() };
    assert!(matches!(core.save_rule(None, a, nothing), Err(CoreError::Correct { .. })));
    let question = if microsoft { RuleQuestion::Where } else { RuleQuestion::None };
    assert_eq!(core.rule_question(a, None, Some(rule.clone())).unwrap(), question);
    let id = core.save_rule(None, a, rule).unwrap();
    assert_eq!(core.rules_held_back(a).unwrap(), microsoft);
    core.answer_rules(a, true).unwrap();
    until("the service to have it", || core.rules(a).unwrap()[0].runs == RuleRuns::AtService);
    assert_eq!(server.lock().rules.len(), 1);
    core.delete_rule(id).unwrap();
    until("the service to have it no more", || server.lock().rules.is_empty());
    assert_eq!(core.rules_problem(a).unwrap(), None);

    // Snooze until a moment that comes soon
    let start = now();
    let back = core.snooze(vec![m], start + 3_600_000).unwrap();
    assert_eq!(core.snoozed(None).unwrap(), [Snoozed { message: m, until: start + 3_600_000 }]);
    core.undo(back).unwrap();
    assert_eq!(core.snoozed(Some(a)).unwrap(), []);
    core.snooze(vec![m], start + 1000).unwrap();
    until("it to come back by itself", || core.woken(start).unwrap().iter().any(|w| w.message == m));
    let q = Query { account: None, label: Some("INBOX".into()), focus: Focus::All, unread_only: false };
    let top = core.conversations(q, 1).unwrap();
    assert_eq!(i64::from_le_bytes(top[..8].try_into().unwrap()), m);
    until("the server to hear of it", || core.accounts().unwrap()[0].changes_waiting == 0);

    // Only newer mail stays on this device in full
    let l = core.search(words("body"), None, 2).unwrap().unwrap().hits;
    let (old, other) = (l[0].message, l[1].message);
    assert_eq!((core.keep_days().unwrap(), core.text_place(old).unwrap()), (None, TextPlace::Here));
    core.set_keep_days(Some(90)).unwrap();
    until("old text to go", || core.text_place(old).unwrap() == TextPlace::AtService && core.unsearched(None).unwrap()[0].older > 20);
    assert_eq!((core.keep_days().unwrap(), core.text_place(m).unwrap()), (Some(90), TextPlace::Here));
    // Leaving old text at the service is not a gap. A comparison can still be going on, at Microsoft above all.
    until("the account to be complete", || core.accounts().unwrap()[0].complete);
    let space = core.space().unwrap();
    assert!(space.used > 0 && space.on_disk > 0);
    server.lock().faults.outage = Some(503);
    until("the lost connection to show", || core.accounts().unwrap()[0].receive_problem.is_some());
    assert!(core.body(old).unwrap().is_none());
    assert!(matches!(core.text_place(old).unwrap(), TextPlace::NoConnection { .. }));
    assert_eq!(rt.block_on(core.search_at_service(words("body"), 20)).unwrap().problems.len(), 1);
    server.lock().faults.outage = None;
    until("the text", || core.body(old).unwrap().is_some());
    assert_eq!(core.text_place(old).unwrap(), TextPlace::Here);
    // Trying again works at once, and not only a minute after the message was opened.
    {
        let mut m = server.lock();
        let ids: Vec<_> = m.live().map(|i| m.known_as(i)).collect();
        m.faults.error_ids.extend(ids);
    }
    assert!(core.body(other).unwrap().is_none());
    until("the failure to show", || matches!(core.text_place(other).unwrap(), TextPlace::Failed { .. }));
    server.lock().faults.error_ids.clear();
    let t = Instant::now();
    core.try_again(other).unwrap();
    until("the text after trying again", || core.body(other).unwrap().is_some());
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    drop(core);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_day_with_gmail() {
    a_day(false);
}
#[test]
fn a_day_with_microsoft() {
    a_day(true);
}

/// While someone types, each new search ends the one before.
#[test]
fn a_newer_search_ends_an_older_one() {
    let dir = std::env::temp_dir().join(format!("inwatch-newer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let core = Core::open(dir.join("mail.db").to_str().unwrap().into(), vec![1; 32], HashMap::new(), Box::new(Quiet)).unwrap();
    let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..50 {
                    answered.fetch_add(usize::from(core.search(words("x"), None, 5).unwrap().is_some()), Ordering::Relaxed);
                }
            });
        }
    });
    assert!(answered.load(Ordering::Relaxed) > 0);
    assert!(core.search(words("x"), None, 5).unwrap().is_some(), "the last one always gets its answer");
    drop(core);
    let _ = std::fs::remove_dir_all(dir);
}
