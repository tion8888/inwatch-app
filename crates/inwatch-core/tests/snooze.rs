//! Snoozing and flagging, for every mail service.
mod common;
use common::*;
use fake_gmail::Server;
use inwatch_core::{
    changes::{self, Changer},
    store::{Store, now_ms},
    sync::{Config, Engine},
    view::Query,
};
use std::{sync::Arc, time::Duration};

for_every_service!(
    a_snoozed_message_comes_back_unread_and_on_top,
    snoozes_survive_a_rebuild_and_a_restart,
    what_happens_elsewhere_ends_a_snooze,
    a_snooze_can_be_undone_and_moved,
    flags_reach_the_service_and_come_from_there,
);

struct Desk {
    st: Arc<Store>,
    a: i64,
    work: Option<(Engine<Mail>, Changer)>,
    d: Dir,
}
impl Desk {
    async fn new(k: Kind, s: &Server, name: &str) -> Self {
        s.lock().may_change = true;
        let d = k.dir(name);
        let st = d.store();
        let a = st.add_account(k.provider(), "me@example.com").unwrap();
        let mut d = Desk { work: None, st, a, d };
        d.start(s);
        d.complete().await;
        d
    }
    fn start(&mut self, s: &Server) {
        let cfg = Config {
            poll: Duration::from_millis(50),
            retry_after: Duration::from_millis(200),
            watchdog: Duration::from_secs(5),
            ..Config::default()
        };
        let quick = changes::Config { retry: Duration::from_millis(50), retry_most: Duration::from_millis(400) };
        let sync = Engine::start(self.st.clone(), self.a, mail(s), cfg);
        self.work = Some((sync, Changer::start(self.st.clone(), self.a, mail(s).changer(full(&s.url)), quick)));
    }
    async fn complete(&self) {
        until("the first sync", SOON * 4, || self.st.status(self.a).unwrap().complete()).await;
    }
    fn inbox(&self) -> Vec<i64> {
        let q = Query { label: Some("INBOX".into()), ..Query::default() };
        self.st.conversations(&q, None).unwrap().into_iter().map(|e| e.message).collect()
    }
    fn number(&self, message: i64) -> u64 {
        let q = "SELECT message_id FROM message WHERE id = ?";
        let id: String = self.st.with_reader(|db| db.query_row(q, [message], |r| r.get(0))).unwrap();
        id.trim_start_matches("<gen-").split('@').next().unwrap().parse().unwrap()
    }
    fn message(&self, n: u64) -> i64 {
        let id = format!("<gen-{n}@example.com>");
        self.st.with_reader(|db| db.query_row("SELECT id FROM message WHERE message_id = ?", [id], |r| r.get(0))).unwrap()
    }
    fn asleep(&self) -> Vec<i64> {
        self.st.snoozed(None).unwrap().into_iter().map(|s| s.message).collect()
    }
}
const HOUR: i64 = 3_600_000;

async fn a_snoozed_message_comes_back_unread_and_on_top(k: Kind) {
    let s = k.start(100).await;
    let d = Desk::new(k, &s, "snooze").await;
    let m = d.inbox()[8];
    let n = d.number(m);
    let before = s.lock().labels_of(n);
    d.st.change(&[m], &[], &["UNREAD"]).unwrap();
    let until_when = now_ms() + HOUR;
    d.st.snooze(&[m], until_when).unwrap();
    assert!(!d.inbox().contains(&m));
    assert_eq!(d.st.snoozed(Some(d.a)).unwrap()[0].until, until_when);
    until("the server", SOON, || !s.lock().labels_of(n).contains("INBOX")).await;
    until("no waiting change", SOON, || d.st.waiting_changes(d.a).unwrap().count == 0).await;
    assert_eq!(d.st.run_snoozes(until_when - 1).unwrap(), 0);
    assert_eq!(d.asleep(), [m]);

    let now = until_when + 5;
    assert_eq!(d.st.run_snoozes(now).unwrap(), 1);
    assert_eq!(d.inbox()[0], m, "on top");
    let row = d.st.rows(&[m], Some("INBOX")).unwrap().remove(0);
    assert_eq!((row.unread, row.date), (true, now));
    assert_eq!((d.asleep(), d.st.woken(now - 1).unwrap()), (vec![], vec![(m, now)]));
    assert_eq!(d.st.run_snoozes(now + 1).unwrap(), 0, "only once");
    until("the server again", SOON, || {
        let l = s.lock().labels_of(n);
        l.contains("INBOX") && l.contains("UNREAD")
    })
    .await;
    if k == Kind::Microsoft {
        assert_eq!(
            s.lock().labels_of(n).contains("CATEGORY_PROMOTIONS"),
            before.contains("CATEGORY_PROMOTIONS"),
            "Focused or Other as before"
        );
    }

    // It keeps its place, whatever else happens to it.
    d.st.change(&[m], &["STARRED"], &["UNREAD"]).unwrap();
    assert_eq!(d.inbox()[0], m);
    until("the flag at the server", SOON, || s.lock().labels_of(n).contains("STARRED")).await;
    s.lock().relabel(n, "STARRED", false);
    let q = "SELECT count(*) FROM membership x JOIN label l ON l.id = x.label WHERE l.remote_id = 'STARRED' AND x.message = ?";
    until("the flag to go", SOON, || d.st.with_reader(|db| db.query_row(q, [m], |r| r.get::<_, i64>(0))).unwrap() == 0).await;
    assert_eq!(d.inbox()[0], m);
}

async fn snoozes_survive_a_rebuild_and_a_restart(k: Kind) {
    let s = k.start(60).await;
    let mut d = Desk::new(k, &s, "snooze-rebuild").await;
    let l = d.inbox();
    let (a, b) = (d.number(l[3]), d.number(l[5]));
    d.st.snooze(&[l[3], l[5]], now_ms() + HOUR).unwrap();
    d.st.run_snoozes(now_ms()).unwrap();
    d.st.wake(&[l[5]]).unwrap();
    until("the server", SOON, || s.lock().labels_of(b).contains("UNREAD") && d.st.waiting_changes(d.a).unwrap().count == 0).await;
    d.st.rebuild(d.a).unwrap();
    // In the middle of a rebuild a missing message is no reason to forget it.
    d.st.run_snoozes(now_ms()).unwrap();
    d.complete().await;
    assert_eq!(d.asleep(), [d.message(a)]);
    assert_eq!(d.inbox()[0], d.message(b), "back at the top as before");

    // It comes due while InWatch is closed.
    d.work = None;
    let other = Store::open(&d.d.db(), &inwatch_core::store::Key(KEY)).unwrap();
    d.st = Arc::new(other);
    assert_eq!(d.st.run_snoozes(now_ms() + 2 * HOUR).unwrap(), 1);
    d.start(&s);
    until("the server", SOON, || s.lock().labels_of(a).contains("INBOX")).await;
    assert!(d.inbox().contains(&d.message(a)));
}

async fn what_happens_elsewhere_ends_a_snooze(k: Kind) {
    let s = k.start(60).await;
    let d = Desk::new(k, &s, "snooze-elsewhere").await;
    let l: Vec<i64> = d.inbox()[..4].to_vec();
    let n: Vec<u64> = l.iter().map(|m| d.number(*m)).collect();
    d.st.snooze(&l, now_ms() + HOUR).unwrap();
    d.st.run_snoozes(now_ms()).unwrap();
    assert_eq!(d.asleep().len(), 4, "a change that has not reached the server yet is not a return");
    until("the server", SOON, || n.iter().all(|n| !s.lock().labels_of(*n).contains("INBOX"))).await;
    until("no waiting change", SOON, || d.st.waiting_changes(d.a).unwrap().count == 0).await;
    {
        let mut m = s.lock();
        m.relabel(n[0], "INBOX", true);
        m.relabel(n[1], "TRASH", true);
        m.delete([n[2]]);
    }
    until("the rest", SOON, || {
        d.st.run_snoozes(now_ms()).unwrap();
        d.asleep() == [l[3]]
    })
    .await;
    assert_eq!(d.st.run_snoozes(now_ms() + 2 * HOUR).unwrap(), 1);
    until("everything handed over", SOON, || s.lock().labels_of(n[3]).contains("INBOX") && d.st.waiting_changes(d.a).unwrap().count == 0)
        .await;
    assert!(!s.lock().labels_of(n[1]).contains("INBOX") || s.lock().labels_of(n[1]).contains("TRASH"));
    assert!(d.st.status(d.a).unwrap().problem.is_none());
}

async fn a_snooze_can_be_undone_and_moved(k: Kind) {
    let s = k.start(60).await;
    let d = Desk::new(k, &s, "snooze-undo").await;
    let before = d.inbox();
    let l = before[2..4].to_vec();
    let done = d.st.snooze(&l, now_ms() + HOUR).unwrap();
    assert_eq!(d.st.snooze(&l[..1], now_ms() + 3 * HOUR).unwrap(), [], "nothing changes but the time");
    assert_eq!(d.asleep(), [l[1], l[0]]);
    d.st.undo(&done).unwrap();
    assert_eq!((d.asleep(), d.inbox()), (vec![], before.clone()));
    // Back in the inbox by hand, and deleted while asleep.
    d.st.snooze(&l, now_ms() + HOUR).unwrap();
    d.st.change(&l[..1], &["INBOX"], &[]).unwrap();
    d.st.change(&l[1..], &["TRASH"], &[]).unwrap();
    // One that gets a new ID at that very moment is forgotten in the next round. None may come back.
    until("both forgotten", SOON, || {
        assert_eq!(d.st.run_snoozes(now_ms() + 2 * HOUR).unwrap(), 0);
        d.asleep().is_empty()
    })
    .await;
    until("the server", SOON, || {
        s.lock().labels_of(d.number(l[1])).contains("TRASH") && s.lock().labels_of(d.number(l[0])).contains("INBOX")
    })
    .await;
}

async fn flags_reach_the_service_and_come_from_there(k: Kind) {
    let s = k.start(60).await;
    let d = Desk::new(k, &s, "flags").await;
    let l = d.inbox();
    let flagged = |m: i64| d.st.rows(&[m], None).unwrap()[0].flagged;
    let (a, b) = (*l.iter().find(|m| !flagged(**m)).unwrap(), *l.iter().rfind(|m| !flagged(**m)).unwrap());
    let done = d.st.change(&[a], &["STARRED"], &[]).unwrap();
    assert!(flagged(a));
    until("the server", SOON, || s.lock().labels_of(d.number(a)).contains("STARRED")).await;
    s.lock().relabel(d.number(b), "STARRED", true);
    until("the other flag", SOON, || flagged(b)).await;
    let q = Query { label: Some("STARRED".into()), ..Query::default() };
    let all: Vec<i64> = d.st.conversations(&q, None).unwrap().into_iter().map(|e| e.message).collect();
    assert!(all.contains(&a) && all.contains(&b));
    d.st.undo(&done).unwrap();
    until("the server again", SOON, || !s.lock().labels_of(d.number(a)).contains("STARRED")).await;
}
