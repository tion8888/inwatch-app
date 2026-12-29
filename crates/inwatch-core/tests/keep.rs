//! Keeping only newer mail in full on this device, for every mail service.
mod common;
use common::*;
use fake_gmail::Server;
use inwatch_core::{
    keep::{Keeper, Place, Round},
    search::{Indexer, Search},
    store::{Key, Store},
    sync::{Config, Engine},
    view::STARRED,
};
use std::{sync::Arc, time::Duration};

for_every_service!(
    only_newer_mail_is_downloaded_in_full,
    a_limit_set_later_removes_and_a_larger_one_brings_back,
    what_matters_stays,
    opening_an_old_message_downloads_it,
    opening_without_a_connection_says_so,
    searches_for_old_text_ask_the_service,
    changes_elsewhere_reach_old_messages,
);

fn quick() -> Config {
    Config {
        poll: Duration::from_millis(50),
        retry_after: Duration::from_millis(200),
        watchdog: Duration::from_secs(5),
        ..Config::default()
    }
}
struct Desk {
    st: Arc<Store>,
    a: i64,
    _keep: Keeper,
    _index: Indexer,
    sync: Engine<Mail>,
    d: Dir,
}
impl Desk {
    fn new(k: Kind, s: &Server, name: &str, days: Option<u32>) -> Self {
        let d = k.dir(name);
        let st = d.store();
        st.set_keep_days(days).unwrap();
        let a = st.add_account(k.provider(), "me@example.com").unwrap();
        Desk {
            _keep: Keeper::start(st.clone(), Duration::from_millis(100)),
            _index: Indexer::start(st.clone(), Duration::from_millis(20)),
            sync: Engine::start(st.clone(), a, mail(s), quick()),
            st,
            a,
            d,
        }
    }
    fn n(&self, sql: &str) -> i64 {
        self.st.with_reader(|db| db.query_row(sql, [], |r| r.get(0))).unwrap()
    }
    fn id(&self, s: &Server, i: u64) -> i64 {
        let known = s.lock().known_as(i);
        self.st.with_reader(|db| db.query_row("SELECT id FROM message WHERE remote_id = ?", [known], |r| r.get(0))).unwrap()
    }
    fn place(&self, s: &Server, i: u64) -> Place {
        self.st.text_place(self.id(s, i)).unwrap().unwrap()
    }
    fn full(&self) -> i64 {
        self.n("SELECT count(*) FROM content")
    }
    async fn settled(&self, messages: i64, full: i64) {
        until("the wanted part of the mail", SOON, || {
            let s = self.st.status(self.a).unwrap();
            (s.messages, s.content_left, s.complete(), self.full()) == (messages, 0, true, full)
                && self.n("SELECT count(*) FROM search_todo") == 0
        })
        .await;
    }
    fn typed(&self, text: &str) -> usize {
        self.st.search(&Search { text: text.into(), ..Search::default() }, None, 100, || true).unwrap().hits.len()
    }
}
/// The last `new` of these messages are from the last days.
async fn mailbox(k: Kind, total: u64, new: u64) -> Server {
    let s = k.start(total).await;
    let mut m = s.lock();
    (total - new..total).for_each(|i| m.dated(i, 5));
    // So that none of them is here for another reason.
    for i in 0..total {
        for l in [STARRED, "DRAFT", "SPAM", "TRASH"] {
            if m.labels_of(i).contains(l) {
                m.relabel(i, l, false);
            }
        }
    }
    drop(m);
    s
}

async fn only_newer_mail_is_downloaded_in_full(k: Kind) {
    let s = mailbox(k, 120, 20).await;
    let d = Desk::new(k, &s, "k1", Some(30));
    d.settled(120, 20).await;
    if k != Kind::Imap {
        assert_eq!(s.lock().count("content"), 20, "old mail was downloaded for nothing");
    }
    // Lists and folders are complete, with the first words.
    assert_eq!(d.n("SELECT count(*) FROM message WHERE date > 0 AND subject <> ''"), 120);
    assert_eq!((d.place(&s, 3), d.place(&s, 119)), (Place::AtService, Place::Here));
    assert_eq!(d.typed("generated number"), 0);
    assert_eq!(d.typed("subject number"), 100);
    // New mail comes in full.
    {
        let mut m = s.lock();
        m.deliver(2);
        (120..122).for_each(|i| m.dated(i, 0));
    }
    until("new mail", SOON, || d.st.status(d.a).unwrap().messages == 122 && d.st.status(d.a).unwrap().content_left == 0).await;
}

async fn a_limit_set_later_removes_and_a_larger_one_brings_back(k: Kind) {
    let s = mailbox(k, 150, 30).await;
    s.lock().dated(119, 60);
    let d = Desk::new(k, &s, "k2", None);
    d.settled(150, 150).await;
    let files = d.n("SELECT count(*) FROM attachment");
    let first = d.n("SELECT a.id FROM attachment a JOIN message m ON m.id = a.message ORDER BY m.date LIMIT 1");
    d.st.save_attachment(first, Ok(&vec![7; 5_000_000])).unwrap();
    let pages = d.n("PRAGMA page_count");
    assert!(files > 5 && d.typed("body") == 100);
    d.st.set_keep_days(Some(30)).unwrap();
    d.settled(150, 30).await;
    let l = d.st.list_version().unwrap();
    assert_eq!(d.n("SELECT count(*) FROM attachment"), files, "the names of the files stay");
    let old = "(SELECT id FROM message WHERE stage = 3)";
    until("nothing left of the old ones", SOON, || {
        d.n(&format!("SELECT count(data) FROM attachment WHERE message IN {old}")) == 0
            && d.n(&format!("SELECT count(*) FROM file_text WHERE message IN {old}")) == 0
            && d.typed("body") == 30
    })
    .await;
    until("room on the disk", SOON, || d.n("PRAGMA page_count") < pages - 900 && d.n("PRAGMA freelist_count") <= 256).await;
    // Both ways, and nothing else changed.
    d.st.set_keep_days(Some(90)).unwrap();
    d.settled(150, 31).await;
    assert_eq!(d.place(&s, 119), Place::Here);
    d.st.set_keep_days(None).unwrap();
    d.settled(150, 150).await;
    assert_eq!(d.typed("body"), 100);
    assert_eq!(d.st.list_version().unwrap(), l, "the lists never changed");
    assert_eq!(d.n("SELECT count(*) FROM pragma_integrity_check WHERE integrity_check <> 'ok'"), 0);
}

async fn what_matters_stays(k: Kind) {
    let s = mailbox(k, 60, 10).await;
    let d = Desk::new(k, &s, "k3", None);
    d.settled(60, 60).await;
    let [flagged, snoozed, changed, opened, forgotten] = [30, 31, 32, 33, 34].map(|i| d.id(&s, i));
    // Nothing here sends changes, so this one keeps waiting.
    d.st.snooze(&[snoozed], inwatch_core::store::now_ms() + 86_400_000).unwrap();
    d.d.damage("DELETE FROM waiting_change");
    s.lock().relabel(30, STARRED, true);
    until("the flag", SOON, || d.n("SELECT count(*) FROM membership x JOIN label l ON l.id = x.label WHERE l.remote_id = 'STARRED'") == 1)
        .await;
    d.st.change(&[changed], &[&k.tag(1)], &[]).unwrap();
    let day = 86_400_000;
    let now = inwatch_core::store::now_ms();
    d.d.damage(&format!(
        "UPDATE message SET opened = {} WHERE id = {opened}; UPDATE message SET opened = {} WHERE id = {forgotten}",
        now - 13 * day,
        now - 15 * day
    ));
    d.st.set_keep_days(Some(30)).unwrap();
    d.settled(60, 14).await;
    for i in 30..=33 {
        assert_eq!(d.place(&s, i), Place::Here, "{i}");
    }
    assert_eq!(d.place(&s, 34), Place::AtService);
    // Flagged on another device: it comes here.
    s.lock().relabel(5, STARRED, true);
    until("the flagged one", SOON, || d.place(&s, 5) == Place::Here).await;
    let _ = flagged;
}

async fn opening_an_old_message_downloads_it(k: Kind) {
    let s = mailbox(k, 60, 10).await;
    let old = (0..50).find(|i| fake_gmail::has_attachment(*i)).unwrap();
    let d = Desk::new(k, &s, "k4", Some(30));
    d.settled(60, 10).await;
    let m = d.id(&s, old);
    let hold = fake_gmail::id_of(old);
    s.lock().faults.hold_content.insert(hold);
    d.st.want(m).unwrap();
    d.sync.look();
    assert_eq!(d.st.text_place(m).unwrap(), Some(Place::Coming));
    s.lock().faults.hold_content.clear();
    until("the text", SOON, || d.st.text_place(m).unwrap() == Some(Place::Here)).await;
    // Its file waits until somebody wants it.
    let f = d.st.attachments(m).unwrap().remove(0);
    assert!(!f.ready);
    d.sync.download_attachment(f.id).await.unwrap();
    assert_eq!(d.st.attachment_data(f.id).unwrap().unwrap(), fake_gmail::attachment_bytes(old));
    // It stays, also through the next rounds, and wanting it again writes nothing.
    d.settled(60, 11).await;
    let v = d.st.version().unwrap();
    d.st.want(m).unwrap();
    assert_eq!(d.st.version().unwrap(), v);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((d.place(&s, old), d.st.attachment_data(f.id).unwrap().is_some()), (Place::Here, true));
    // Two weeks later it goes, and can come back.
    d.d.damage("UPDATE message SET opened = opened - 15 * 86400000");
    until("it is gone", SOON, || d.place(&s, old) == Place::AtService).await;
    assert_eq!(d.st.attachment_data(f.id).unwrap(), None);
    s.lock().expire_attachment_ids();
    d.st.want(m).unwrap();
    until("the text again", SOON, || d.place(&s, old) == Place::Here).await;
    d.sync.download_attachment(f.id).await.unwrap();
    assert!(d.st.attachment(f.id).unwrap().unwrap().ready);
}

async fn opening_without_a_connection_says_so(k: Kind) {
    let s = mailbox(k, 40, 10).await;
    let d = Desk::new(k, &s, "k5", Some(30));
    d.settled(40, 10).await;
    s.lock().faults.outage = Some(503);
    let m = d.id(&s, 4);
    d.st.want(m).unwrap();
    d.sync.look();
    until("the reason", SOON, || d.st.status(d.a).unwrap().problem.is_some()).await;
    assert_ne!(d.st.text_place(m).unwrap(), Some(Place::Here));
    s.lock().faults.outage = None;
    until("the text", SOON, || d.st.text_place(m).unwrap() == Some(Place::Here)).await;
    // One that the service cannot give.
    let bad = d.id(&s, 5);
    let known = fake_gmail::id_of(5);
    s.lock().faults.error_ids.insert(known);
    d.st.want(bad).unwrap();
    until("the failure", SOON, || matches!(d.st.text_place(bad).unwrap(), Some(Place::Failed(r)) if !r.is_empty())).await;
}

async fn searches_for_old_text_ask_the_service(k: Kind) {
    let s = mailbox(k, 40, 10).await;
    let raw = "From: Ana <ana@acme.example>\r\nTo: me@example.com\r\nSubject: Old plan\r\nMessage-ID: <old@example.com>\r\n\r\nthe hidden budget\r\n";
    let i = s.lock().receive(raw);
    let d = Desk::new(k, &s, "k6", Some(30));
    d.settled(41, 10).await;
    assert_eq!((d.typed("budget"), d.typed("old plan")), (0, 1));
    let u = d.st.unsearched(None).unwrap().remove(0);
    assert_eq!((u.is_complete(), u.without_text, u.older), (false, 31, 31));
    let q = Search { text: "budget".into(), ..Search::default() };
    assert_eq!(d.sync.search_server(&q, 50).await.unwrap().unwrap(), [d.id(&s, i)]);
    assert_eq!(d.place(&s, i), Place::AtService, "being found is not being opened");
}

async fn changes_elsewhere_reach_old_messages(k: Kind) {
    let s = mailbox(k, 40, 10).await;
    let d = Desk::new(k, &s, "k7", Some(30));
    d.settled(40, 10).await;
    {
        let mut m = s.lock();
        m.relabel(3, &k.tag(2), true);
        m.delete([4]);
        m.expire_history();
        m.relabel(6, &k.tag(2), true);
    }
    let tagged = format!(
        "SELECT count(*) FROM membership x JOIN label l ON l.id = x.label JOIN message m ON m.id = x.message
        WHERE l.remote_id = '{}' AND m.date < 1500000000000 AND m.stage = 3",
        k.tag(2)
    );
    let want = (0..30).filter(|i| *i != 4 && s.lock().labels_of(*i).contains("Label_2")).count() as i64;
    until("the changes", SOON, || d.n(&tagged) == want && d.st.status(d.a).unwrap().messages == 39).await;
    d.settled(39, 10).await;
}

#[test]
fn a_new_database_can_give_room_back() {
    let d = Dir::new("keep-room");
    let st = Store::open(&d.db(), &Key(KEY)).unwrap();
    let mode: i64 = st.with_reader(|db| db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))).unwrap();
    assert_eq!(mode, 2);
    let s = st.space().unwrap();
    assert!(s.used > 0 && s.on_disk > 0);
    assert!(!st.keep_some(&mut Round::default()).unwrap(), "without a limit there is nothing to do");
}
