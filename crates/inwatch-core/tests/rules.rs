//! Rules at the mail service and in InWatch, for every mail service.
mod common;
use common::*;
use fake_gmail::Server;
use inwatch_core::{
    changes::{self, Changer},
    provider::{Error, RuleProvider},
    rule_trial::{self, Account, OwnOnly, Patience},
    rule_work::{Config as RuleConfig, Question, RuleRunner, RuleSync, Runs, SavedRule},
    rules::{Conditions, Rule},
    search::Indexer,
    store::Store,
    sync::{Config, Engine},
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

for_every_service!(rules_the_service_cannot_run_work_here_once_for_each_message, a_rule_can_be_tried_on_the_inbox_and_undone);
for_every_service!(with_rules:
    a_rule_works_at_once_and_moves_to_the_service,
    rules_made_or_changed_elsewhere_show_up,
    lost_answers_never_make_a_second_rule,
    without_permission_everything_runs_here,
    a_rule_the_service_refuses_says_so,
    the_trial_for_real_accounts_leaves_nothing_behind,
);

struct Desk {
    st: Arc<Store>,
    a: i64,
    url: String,
    _sync: Engine<Mail>,
    _changer: Changer,
    _index: Indexer,
    _runner: RuleRunner,
    _d: Dir,
}
impl Desk {
    fn new(k: Kind, s: &Server, name: &str) -> Self {
        let d = Self::unasked(k, s, name);
        d.st.answer_rules(d.a, true).unwrap();
        d
    }
    /// Nobody has said yet whether rules may be kept at the service.
    fn unasked(k: Kind, s: &Server, name: &str) -> Self {
        s.lock().may_change = true;
        s.lock().on_time = true;
        let d = k.dir(name);
        let st = d.store();
        let a = st.add_account(k.provider(), "me@example.com").unwrap();
        let cfg = Config {
            poll: Duration::from_millis(50),
            retry_after: Duration::from_millis(200),
            watchdog: Duration::from_secs(5),
            ..Config::default()
        };
        let quick = changes::Config { retry: Duration::from_millis(50), retry_most: Duration::from_millis(400) };
        let changer = Changer::start(st.clone(), a, mail(s).changer(full(&s.url)), quick);
        Desk {
            _sync: Engine::start(st.clone(), a, mail(s), cfg),
            _changer: changer,
            _index: Indexer::start(st.clone(), Duration::from_millis(20)),
            _runner: RuleRunner::start(st.clone(), Duration::from_millis(20)),
            st,
            a,
            url: s.url.clone(),
            _d: d,
        }
    }
    fn rule_sync(&self, s: &Server) -> RuleSync {
        let quick =
            RuleConfig { every: Duration::from_millis(200), retry: Duration::from_millis(50), retry_most: Duration::from_millis(200) };
        RuleSync::start(self.st.clone(), self.a, mail(s).rules(full(&self.url)), quick)
    }
    async fn ready(&self) {
        until("the first sync", SOON, || self.st.status(self.a).unwrap().complete()).await;
    }
    fn rules(&self) -> Vec<SavedRule> {
        self.st.rules(self.a).unwrap()
    }
    fn save(&self, id: Option<i64>, r: &Rule) -> i64 {
        self.st.save_rule(id, self.a, r.clone()).unwrap().unwrap()
    }
    /// What the message with this subject carries here.
    fn labels(&self, subject: &str) -> Vec<String> {
        let q = "SELECT l.remote_id FROM message m JOIN membership x ON x.message = m.id JOIN label l ON l.id = x.label WHERE m.subject = ? ORDER BY 1";
        self.st.with_reader(|db| db.prepare(q)?.query_map([subject], |r| r.get(0))?.collect()).unwrap()
    }
    fn has(&self, subject: &str, label: &str) -> bool {
        self.labels(subject).iter().any(|l| l == label)
    }
}
fn from(who: &str) -> Conditions {
    Conditions { from: vec![who.into()], ..Default::default() }
}
fn rule(k: Kind, name: &str, when: Conditions) -> Rule {
    Rule { name: name.into(), enabled: true, when, add: vec![k.tag(1)], ..Default::default() }
}
fn letter(from: &str, subject: &str, body: &str) -> String {
    format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nDate: Wed, 1 Jan 2025 00:00:00 +0000\r\nMessage-ID: <{subject}@example.com>\r\nContent-Type: text/plain\r\n\r\n{body}\r\n"
    )
}
async fn a_rule_works_at_once_and_moves_to_the_service(k: Kind) {
    let s = k.start(20).await;
    let d = Desk::new(k, &s, "rule-moves");
    d.ready().await;
    let r = Rule { remove: vec!["INBOX".into()], ..rule(k, "Ana", from("ana@acme.example")) };
    let id = d.save(None, &r);
    assert!(matches!(&d.rules()[0].runs, Runs::Here(why) if why.contains("does not have this rule yet")));
    s.lock().receive(&letter("Ana <ana@acme.example>", "early", "x"));
    until("the rule here", SOON, || d.has("early", &k.tag(1)) && !d.has("early", "INBOX")).await;
    let _sync = d.rule_sync(&s);
    until("the rule at the service", SOON, || d.rules()[0].runs == Runs::AtService).await;
    let i = s.lock().receive(&letter("Ana <ana@acme.example>", "late", "x"));
    assert!(!s.lock().labels_of(i).contains("INBOX"), "the service did it");
    until("the late one", SOON, || d.has("late", &k.tag(1)) && !d.has("late", "INBOX")).await;

    // Changed, switched off and on, and deleted.
    d.save(Some(id), &Rule { when: from("bob"), ..r.clone() });
    until("the change", SOON, || {
        d.rules()[0].runs == Runs::AtService && s.lock().rules.len() == 1 && s.lock().rules[0].to_string().contains("bob")
    })
    .await;
    d.save(Some(id), &Rule { when: from("bob"), enabled: false, ..r.clone() });
    assert_eq!(d.rules()[0].runs, Runs::Nowhere);
    let on = |s: &Server| s.lock().rules.iter().filter(|r| r["isEnabled"] != false).count();
    until("it to be off", SOON, || on(&s) == 0).await;
    d.save(Some(id), &Rule { when: from("bob"), ..r });
    until("it to be on again", SOON, || on(&s) == 1 && s.lock().rules.len() == 1 && d.rules()[0].runs == Runs::AtService).await;
    d.st.delete_rule(id).unwrap().unwrap();
    until("the deletion", SOON, || s.lock().rules.is_empty()).await;
    assert_eq!(d.rules(), []);
}

async fn rules_the_service_cannot_run_work_here_once_for_each_message(k: Kind) {
    let s = k.start(20).await;
    let d = Desk::new(k, &s, "rule-here");
    s.lock().receive(&letter("Ana <ana@acme.example>", "before", "the budget"));
    d.ready().await;
    let _sync = (k != Kind::Imap).then(|| d.rule_sync(&s));
    // Gmail's filters put on one label. Outlook's rules cannot flag.
    let r = Rule {
        add: vec![k.tag(1), k.tag(2), "STARRED".into()],
        remove: vec!["INBOX".into(), "UNREAD".into()],
        ..rule(k, "Budget", Conditions { words: vec!["budget".into()], ..Default::default() })
    };
    tokio::time::sleep(Duration::from_millis(1100)).await; // Some services give only whole seconds.
    d.save(None, &r);
    let i = s.lock().receive(&letter("Ana <ana@acme.example>", "after", "about the budget"));
    let j = s.lock().receive(&letter("Ana <ana@acme.example>", "other", "about nothing"));
    until("the rule", SOON, || d.has("after", &k.tag(1)) && d.has("after", &k.tag(2)) && d.has("after", "STARRED")).await;
    until("the server", SOON, || {
        let l = s.lock().labels_of(i);
        !l.contains("INBOX") && !l.contains("UNREAD") && l.contains("STARRED") && l.contains("Label_2")
    })
    .await;
    assert!(
        matches!(&d.rules()[0].runs, Runs::Here(why) if ["cannot flag", "only one label", "no rules of its own"].iter().any(|w| why.contains(w)))
    );
    until("the other message", SOON, || !d.labels("other").is_empty()).await;
    assert!(s.lock().labels_of(j).contains("INBOX") && s.lock().labels_of(j).contains("UNREAD"));
    assert!(d.has("before", "INBOX") && !d.has("before", &k.tag(1)), "a rule begins with new mail");
    assert_eq!(s.lock().rules.len(), 0);

    // Back in the inbox by hand, it stays there, even after a rebuild.
    let m = d.st.with_reader(|db| db.query_row("SELECT id FROM message WHERE subject = 'after'", [], |r| r.get(0))).unwrap();
    d.st.change(&[m], &["INBOX"], &[]).unwrap();
    until("the move back", SOON, || s.lock().labels_of(i).contains("INBOX")).await;
    d.st.rebuild(d.a).unwrap();
    until("the rebuild", SOON, || d.st.status(d.a).unwrap().complete() && d.has("after", "INBOX")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(d.has("after", "INBOX") && s.lock().labels_of(i).contains("INBOX"));
    assert_eq!(d.rules().len(), 1);
}

async fn rules_made_or_changed_elsewhere_show_up(k: Kind) {
    let s = k.start(5).await;
    let (plain, odd) = if k == Kind::Gmail {
        (
            json!({"criteria": {"from": "ana@acme.example"}, "action": {"addLabelIds": ["TRASH"]}}),
            json!({"criteria": {"negatedQuery": "x"}, "action": {"addLabelIds": ["TRASH"]}}),
        )
    } else {
        let v = |c, name| json!({"displayName": name, "sequence": 1, "isEnabled": true, "conditions": c, "actions": {"delete": true}});
        (v(json!({"senderContains": ["ana@acme.example"]}), "Ana"), v(json!({"isSigned": true}), "Signed"))
    };
    let (first, second) = {
        let mut m = s.lock();
        (m.add_rule(plain), m.add_rule(odd))
    };
    let d = Desk::new(k, &s, "rule-elsewhere");
    let _sync = d.rule_sync(&s);
    until("both rules", SOON, || d.rules().len() == 2).await;
    let l = d.rules();
    assert_eq!((l[0].editable, &l[0].rule.when, &l[0].rule.add[..]), (true, &from("ana@acme.example"), &["TRASH".to_string()][..]));
    assert!(!l[1].editable && !l[1].rule.name.is_empty() && l[1].runs == Runs::AtService);
    assert!(d.st.save_rule(Some(l[1].id), d.a, l[0].rule.clone()).unwrap().is_err(), "InWatch must not simplify it");

    // Deleted elsewhere, and deleted here.
    s.lock().rules.retain(|r| r["id"] != first.as_str());
    until("the deletion", SOON, || d.rules().len() == 1).await;
    assert_eq!(s.lock().rules[0]["id"], second.as_str());
    d.st.delete_rule(d.rules()[0].id).unwrap().unwrap();
    until("the other deletion", SOON, || s.lock().rules.is_empty()).await;
}

async fn lost_answers_never_make_a_second_rule(k: Kind) {
    let s = k.start(5).await;
    let d = Desk::new(k, &s, "rule-lost");
    let _sync = d.rule_sync(&s);
    s.lock().faults.lose_rule_answers = 3;
    let mut ids = vec![];
    for n in ["ana", "bob", "eve"] {
        ids.push(d.save(None, &rule(k, n, from(n))));
    }
    let settled = || d.rules().iter().all(|r| r.runs == Runs::AtService) && s.lock().faults.lose_rule_answers == 0;
    until("three rules", SOON, || settled() && s.lock().rules.len() == 3).await;
    s.lock().faults.lose_rule_answers = 3;
    d.save(Some(ids[0]), &rule(k, "ana", from("anna")));
    d.st.delete_rule(ids[1]).unwrap().unwrap();
    until("two rules", SOON, || settled() && s.lock().rules.len() == 2).await;
    assert_eq!(d.rules().iter().map(|r| r.id).collect::<Vec<_>>(), [ids[0], ids[2]]);
    s.lock().faults.outage = Some(503);
    until("the problem", SOON, || d.st.rules_problem(d.a).unwrap().is_some()).await;
    s.lock().faults.outage = None;
    until("no problem", SOON, || d.st.rules_problem(d.a).unwrap().is_none()).await;
}

async fn without_permission_everything_runs_here(k: Kind) {
    let s = k.start(5).await;
    s.lock().faults.no_rules = true;
    let d = Desk::new(k, &s, "rule-permission");
    d.ready().await;
    let _sync = d.rule_sync(&s);
    until("the problem", SOON, || d.st.rules_problem(d.a).unwrap().is_some_and(|p| p.contains("no permission"))).await;
    d.save(None, &rule(k, "Ana", from("ana")));
    assert!(matches!(&d.rules()[0].runs, Runs::Here(why) if why.contains("no permission")));
    s.lock().receive(&letter("Ana <ana@acme.example>", "hello", "x"));
    until("the rule here", SOON, || d.has("hello", &k.tag(1))).await;
}

async fn a_rule_can_be_tried_on_the_inbox_and_undone(k: Kind) {
    let s = k.start(60).await;
    let ids: Vec<u64> = {
        let mut m = s.lock();
        ["one", "two", "three"].iter().map(|n| m.receive(&letter("Ana Müller <ana@acme.example>", n, "the BUDGET plan"))).collect()
    };
    s.lock().relabel(ids[2], "TRASH", true);
    let d = Desk::new(k, &s, "rule-try");
    d.ready().await;
    until("all texts", SOON, || d.st.unsearched(None).unwrap()[0].is_complete()).await;
    let r = Rule {
        remove: vec!["INBOX".into()],
        ..rule(k, "", Conditions { from: vec!["muller".into()], words: vec!["budget".into()], ..Default::default() })
    };
    let l = d.st.rule_matches(d.a, &r).unwrap();
    let subjects: Vec<String> = d.st.rows(&l, None).unwrap().into_iter().map(|r| r.subject).collect();
    assert_eq!(subjects, ["two", "one"], "newest first, and nothing from the trash");
    let part = Conditions { subject: vec!["wo".into()], ..Default::default() };
    assert_eq!(d.st.rule_matches(d.a, &rule(k, "", part)).unwrap().len(), usize::from(k != Kind::Gmail));
    let done = d.st.change(&l, &[&r.add[0]], &["INBOX"]).unwrap();
    until("the server", SOON, || ids[..2].iter().all(|i| !s.lock().labels_of(*i).contains("INBOX"))).await;
    d.st.undo(&done).unwrap();
    until("the undo", SOON, || {
        ids[..2].iter().all(|i| s.lock().labels_of(*i).contains("INBOX") && !s.lock().labels_of(*i).contains("Label_1"))
    })
    .await;
    assert!(d.st.save_rule(None, d.a, Rule::default()).unwrap().is_err());
}

async fn a_rule_the_service_refuses_says_so(k: Kind) {
    let s = k.start(5).await;
    let d = Desk::new(k, &s, "rule-refused");
    let _sync = d.rule_sync(&s);
    let gone = if k == Kind::Gmail { "Label_99" } else { "Folder_99" };
    let id = d.save(None, &Rule { add: vec![gone.into()], ..rule(k, "Ana", from("ana")) });
    until("the refusal", SOON, || d.rules()[0].problem.is_some()).await;
    assert_eq!(d.rules()[0].runs, Runs::Nowhere);
    let asked = |s: &Server| s.lock().requests.iter().filter(|r| r.0.ends_with("create")).map(|r| *r.1).sum::<u64>();
    let n = asked(&s);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(asked(&s), n, "it is not tried again and again");
    d.save(Some(id), &rule(k, "Ana", from("ana")));
    until("the corrected rule", SOON, || d.rules()[0].runs == Runs::AtService && d.rules()[0].problem.is_none()).await;
}

/// Changing rules at Microsoft can cost the person rules that Outlook for Windows keeps there.
#[tokio::test]
async fn nothing_changes_at_microsoft_before_the_person_agrees() {
    let k = Kind::Microsoft;
    let s = k.start(5).await;
    let theirs = json!({"displayName": "Bob", "sequence": 1, "isEnabled": true, "conditions": {"senderContains": ["bob"]}, "actions": {"delete": true}});
    s.lock().add_rule(theirs);
    let d = Desk::unasked(k, &s, "rule-agree");
    d.ready().await;
    let changed = |s: &Server| s.lock().rules.len() != 1 || !s.lock().rules[0].to_string().contains("bob");
    let reads = |s: &Server| s.lock().requests.iter().filter(|r| r.0.contains("messageRules")).map(|r| *r.1).sum::<u64>();
    let r = rule(k, "Ana", from("ana"));
    // As it is after an update: the rule is there, and nobody was asked.
    let id = d.save(None, &r);
    let _sync = d.rule_sync(&s);
    until("the rule made elsewhere", SOON, || d.rules().len() == 2).await;
    let held = |d: &Desk| {
        let l = d.rules();
        assert!(matches!(&l[0].runs, Runs::Here(why) if why.contains("only after you allow it")), "{:?}", l[0]);
        assert_eq!(l[1].runs, Runs::AtService);
        assert!(d.st.rules_held_back(d.a).unwrap());
    };
    held(&d);
    s.lock().receive(&letter("Ana <ana@acme.example>", "hello", "x"));
    until("the rule here", SOON, || d.has("hello", &k.tag(1))).await;
    let bob = d.rules()[1].clone();
    let ask = |id, r: Option<&Rule>| d.st.rule_question(d.a, id, r).unwrap();
    let only_here = Rule { add: vec!["STARRED".into()], ..r.clone() };
    assert_eq!((ask(None, Some(&r)), ask(None, Some(&only_here)), ask(Some(id), None)), (Question::Where, Question::None, Question::None));
    assert_eq!((ask(Some(bob.id), Some(&bob.rule)), ask(Some(bob.id), None)), (Question::There, Question::There));
    assert!(d.st.save_rule(Some(bob.id), d.a, Rule { enabled: false, ..bob.rule.clone() }).unwrap().is_err());
    assert!(d.st.delete_rule(bob.id).unwrap().is_err());

    // A no keeps rules here, and is not asked about again.
    d.st.answer_rules(d.a, false).unwrap();
    assert_eq!((ask(None, Some(&r)), ask(Some(bob.id), None)), (Question::None, Question::There));
    let n = reads(&s);
    until("two more looks", SOON, || reads(&s) >= n + 2).await;
    held(&d);
    assert!(!changed(&s));

    d.st.answer_rules(d.a, true).unwrap();
    until("the rule at the service", SOON, || d.rules()[0].runs == Runs::AtService && s.lock().rules.len() == 2).await;
    assert_eq!((ask(None, Some(&r)), ask(Some(bob.id), None)), (Question::None, Question::None));
    assert!(!d.st.rules_held_back(d.a).unwrap());
    d.st.answer_rules(d.a, false).unwrap();
    d.st.delete_rule(bob.id).unwrap().unwrap();
    until("the deletion", SOON, || s.lock().rules.len() == 1).await;
}

/// The answer before saving is the one that saving then gives.
#[tokio::test]
async fn the_place_of_a_rule_is_known_before_it_is_saved() {
    let d = Kind::Gmail.dir("place");
    let st = d.store();
    let a = st.add_account("google", "me@example.com").unwrap();
    let from = |s: &str| Conditions { from: vec![s.into()], ..Default::default() };
    let rule = Rule { enabled: true, when: from("a@example.org"), remove: vec!["INBOX".into()], ..Default::default() };
    assert_eq!(st.rule_place(a, &rule).unwrap(), Ok(Runs::AtService));
    assert_eq!(st.rule_place(a, &Rule { enabled: false, ..rule.clone() }).unwrap(), Ok(Runs::Nowhere));
    let stops = Rule { stop: true, ..rule.clone() };
    let id = st.save_rule(None, a, stops.clone()).unwrap().unwrap();
    let saved = st.rules(a).unwrap().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(st.rule_place(a, &stops).unwrap(), Ok(saved.runs));
    let nothing = Rule { when: Conditions::default(), ..rule };
    assert_eq!(st.rule_place(a, &nothing).unwrap(), st.save_rule(None, a, nothing).unwrap().map(|_| Runs::Nowhere));
}

/// The check itself runs here first, so that a mistake in it cannot reach a real account.
async fn the_trial_for_real_accounts_leaves_nothing_behind(k: Kind) {
    let s = k.start(20).await;
    let someones = if k == Kind::Gmail {
        json!({"criteria": {"from": "ana@acme.example"}, "action": {"addLabelIds": ["STARRED"]}})
    } else {
        json!({"displayName": "Mine", "sequence": 1, "isEnabled": false, "conditions": {"senderContains": ["ana"]}, "actions": {"markAsRead": true}})
    };
    let theirs = {
        let mut m = s.lock();
        (m.may_change, m.may_send, m.on_time, m.faults.deliver_to_self) = (true, true, true, true);
        m.add_rule(someones)
    };
    let d = k.dir("rule-trial");
    let st = d.store();
    let a = st.add_account(k.provider(), "me@example.com").unwrap();
    let rules = || OwnOnly::new(mail(&s).rules(full(&s.url)));
    let account = || Account {
        store: st.clone(),
        id: a,
        address: "me@example.com".into(),
        mail: mail(&s),
        sender: mail(&s).sender(&s.url, "refresh-2"),
        changer: mail(&s).changer(full(&s.url)),
        look: rules(),
    };
    let ms = Duration::from_millis;
    let hurry = Patience { look_again: ms(50), settle: ms(200), most: Duration::from_secs(10) };

    // Only its own rules, whatever it is asked for.
    let refused = |r: Result<(), Error>| assert!(matches!(r, Err(Error::Refused(_))), "{r:?}");
    let wide = Rule { remove: vec!["UNREAD".into()], ..rule(k, "x", from("ana")) };
    refused(rules().create_rule(&wide, None).await.map(drop));
    let own = |add: &str| Rule {
        when: Conditions { subject: vec!["InWatch rule test".into()], ..Default::default() },
        add: vec![add.into()],
        ..wide.clone()
    };
    refused(rules().create_rule(&own("TRASH"), None).await.map(drop));
    refused(rules().delete_rule(&theirs).await);
    assert_eq!(rules().rules().await.unwrap(), []);

    // Stopped at some point on the way, and then run to the end.
    for stop in [300, 900] {
        let _ = tokio::time::timeout(ms(stop), rule_trial::run(account(), rules(), hurry)).await;
    }
    let sent = s.lock().sent.len();
    let r = rule_trial::run(account(), rules(), hurry).await.unwrap();
    assert!(r.is_good(), "{r:#?}");
    assert_eq!((r.others, r.checks.len()), (1, 12), "{r:#?}");
    let left = s.lock().rules.clone();
    assert!(left.len() == 1 && left[0]["id"] == theirs.as_str(), "{left:?}");
    assert_eq!(s.lock().sent.len(), sent + 3);

    // At Microsoft a folder that answers late makes the position void while the messages arrive.
    if k == Kind::Microsoft {
        s.lock().faults.hang_label = Some("TRASH".into());
        let late = async {
            until("the first message", SOON, || s.lock().sent.len() > sent + 3).await;
            s.lock().faults.hang_label = None;
        };
        let (r, ()) = tokio::join!(rule_trial::run(account(), rules(), hurry), late);
        let r = r.unwrap();
        assert!(r.is_good(), "{r:#?}");
    }

    // It notices what goes wrong, and still cleans up.
    s.lock().faults.no_rules = true;
    assert!(rule_trial::run(account(), rules(), hurry).await.is_err());
    s.lock().faults.no_rules = false;
    s.lock().faults.idle_rules = true;
    let r = rule_trial::run(account(), rules(), hurry).await.unwrap();
    assert!(!r.is_good() && r.checks.iter().filter(|c| !c.0).count() == 2, "{r:#?}");
    assert_eq!((r.left_over, r.others_same), (Some(0), Some(true)));
}
