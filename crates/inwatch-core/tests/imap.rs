//! What differs between mail services that speak IMAP. The tests that all services share cover the rest.
mod common;
use common::*;
use fake_gmail::{
    Server,
    imap::{Offers, start},
};
use inwatch_core::{
    changes::{self, Changer},
    compose::{Address, Draft},
    imap::{
        Host, Imap, Security, Settings,
        trial::{self, Patience},
    },
    outbox::{self, Outbox, State},
    provider::{Error, MailProvider, Priority, SendProvider},
    store::{Store, now_ms},
    sync::{Config, Engine},
    view::{INBOX, STARRED, TRASH},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn quick() -> Config {
    Config { poll: Duration::from_millis(50), compare: Duration::from_secs(3600), ..Config::default() }
}
fn client(s: &Server) -> Imap {
    Imap::with(settings(&s.url), "refresh-3".into(), DEADLINE)
}
const ARCHIVE: &str = "ARCHIVE";
type Labels = BTreeMap<String, BTreeSet<String>>;
fn local(st: &Store) -> Labels {
    st.with_reader(|db| {
        let db = db.unchecked_transaction()?;
        let mut q = db.prepare(
            "SELECT m.remote_id, 'UNREAD' FROM message m WHERE unread = 1 UNION ALL
             SELECT m.remote_id, l.remote_id FROM message m LEFT JOIN membership x ON x.message = m.id LEFT JOIN label l ON l.id = x.label",
        )?;
        let mut all = Labels::new();
        for r in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))? {
            let (id, l) = r?;
            all.entry(id).or_default().extend(l);
        }
        Ok(all)
    })
    .unwrap()
}
fn remote(s: &Server) -> Labels {
    let m = s.lock();
    m.live().map(|i| (m.known_as(i), m.shown_labels(i))).collect()
}
async fn same(what: &str, s: &Server, st: &Store) {
    let ready = || st.status(1).unwrap().content_left == 0 && st.status(1).unwrap().complete();
    let t = std::time::Instant::now();
    while !(ready() && local(st) == remote(s)) {
        if t.elapsed() > SOON * SLOW {
            let (l, r) = (local(st), remote(s));
            let wrong: Vec<_> = r.iter().filter(|(k, v)| l.get(*k) != Some(v)).map(|(k, v)| (k, v, l.get(k))).take(3).collect();
            panic!("{what}: {:?} local {} server {} {wrong:?}", st.status(1), l.len(), r.len());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
fn message(st: &Store, i: u64) -> i64 {
    let id = format!("<gen-{i}@example.com>");
    st.with_reader(|db| db.query_row("SELECT id FROM message WHERE message_id = ?", [id], |r| r.get(0))).unwrap()
}

/// Reading, changes made elsewhere, changes made here, and sending.
async fn a_whole_day(name: &str, offers: Offers) {
    let s = start(700, offers).await;
    (s.lock().may_change, s.lock().may_send) = (true, true);
    let d = Dir::new(name);
    let st = d.store();
    let a = st.add_account("imap", "me@example.com").unwrap();
    let mail = client(&s);
    let (changer, sender) = (mail.changer(), mail.sender());
    let e = Engine::start(st.clone(), a, mail, quick());
    same("first sync", &s, &st).await;
    {
        let mut m = s.lock();
        m.deliver(5);
        m.delete(100..120);
        // The newest, because basic servers do not tell about marks on older ones.
        for i in 650..690 {
            m.relabel(i, "UNREAD", i % 2 == 0);
            m.relabel(i, "STARRED", i % 3 == 0);
            m.relabel(i, "Label_1", i % 5 == 0);
        }
        m.put(200, "TRASH");
        m.put(201, "Folder_1");
        m.put(202, "ARCHIVE");
    }
    if !offers.condstore {
        tokio::time::sleep(Duration::from_millis(500)).await;
        e.compare_now();
    }
    same("changes made elsewhere", &s, &st).await;

    let c = Changer::start(
        st.clone(),
        a,
        changer,
        changes::Config { retry: Duration::from_millis(50), retry_most: Duration::from_millis(200) },
    );
    let ids: Vec<i64> = (300..340).map(|i| message(&st, i)).collect();
    let downloads = s.lock().count("content");
    st.change(&ids[..10], &[ARCHIVE], &[INBOX]).unwrap();
    st.change(&ids[10..20], &[TRASH], &[INBOX]).unwrap();
    st.change(&ids[20..30], &[STARRED, "category:Label_2"], &["UNREAD"]).unwrap();
    until("the server has it", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    same("changes made here", &s, &st).await;
    // The same rows as before, under their new IDs.
    assert_eq!(ids, (300..340).map(|i| message(&st, i)).collect::<Vec<_>>());
    // On a busy computer sync can meet a few in their new place before the server has told what became of them.
    let again = s.lock().count("content") - downloads;
    assert!(again <= 12, "{again} of 20 moved messages were downloaded again");
    drop(c);

    let o = Outbox::start(st.clone(), a, sender, outbox::Config { settle: Duration::from_millis(500), ..outbox::Config::default() });
    let text = Draft {
        from: Address::new("Me", "me@example.com"),
        to: vec![Address::new("Someone", "someone@example.com")],
        bcc: vec![Address::new("", "secret@example.com")],
        subject: "Grüße".into(),
        text: ".\r\n.. a line with dots\r\n".into(),
        ..Draft::default()
    };
    let id = st.new_draft(a, &text).unwrap();
    st.send(id, now_ms()).unwrap();
    until("the message", SOON, || st.outgoing(id).unwrap().unwrap().state == State::Confirmed).await;
    // The draft goes a moment after the message is known to be sent.
    if offers.uidplus {
        until("the draft to go", SOON, || s.lock().draft_ids().is_empty()).await;
    }
    {
        let m = s.lock();
        // Without UIDPLUS, removing one message would remove everything that any program marked. So the
        // draft stays there, marked.
        assert_eq!((m.sent.len(), m.filed().len(), m.draft_ids().len()), (1, 1, usize::from(!offers.uidplus)));
        assert!(!m.sent[0].raw.contains("secret@"), "hidden recipients must stay hidden");
        assert!(m.sent[0].raw.contains("\r\n.. a line with dots") || m.sent[0].raw.contains("base64"), "{}", m.sent[0].raw);
    }
    same("the sent message", &s, &st).await;
    drop(o);
    assert_eq!(s.lock().writes, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_day_at_icloud() {
    a_whole_day("icloud", Offers::ICLOUD).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_day_at_fastmail() {
    a_whole_day("fastmail", Offers::FASTMAIL).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_day_at_a_middling_server() {
    a_whole_day("middling", Offers::MIDDLING).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_day_at_a_very_basic_server() {
    a_whole_day("plain", Offers::PLAIN).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_day_where_the_server_files_sent_mail() {
    a_whole_day("files", Offers { files_sent: true, ..Offers::FASTMAIL }).await;
}

/// Some services close the door after a few connections.
#[tokio::test(flavor = "multi_thread")]
async fn a_few_connections_are_enough() {
    for most in [1, 2, 3, 5] {
        let s = start(500, Offers::ICLOUD).await;
        s.lock().may_change = true;
        s.lock().imap.as_mut().unwrap().most = most;
        let d = Dir::new(&format!("few{most}"));
        let st = d.store();
        let a = st.add_account("imap", "me@example.com").unwrap();
        let mail = client(&s);
        let changer = mail.changer();
        let _e = Engine::start(st.clone(), a, mail, quick());
        same("first sync", &s, &st).await;
        let _c = Changer::start(st.clone(), a, changer, changes::Config::default());
        st.change(&[message(&st, 7)], &[STARRED], &[]).unwrap();
        s.lock().deliver(3);
        until("the change", SOON, || s.lock().shown_labels(7).contains(STARRED)).await;
        same("both", &s, &st).await;
    }
}

/// Checking a quiet mailbox is one request, however many folders there are.
#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_check_opens_no_folder() {
    for offers in [Offers::ICLOUD, Offers::FASTMAIL] {
        let s = start(100, offers).await;
        let d = Dir::new(&format!("quiet{}", offers.objectid));
        let st = d.store();
        let a = st.add_account("imap", "me@example.com").unwrap();
        let _e = Engine::start(st.clone(), a, client(&s), quick());
        same("first sync", &s, &st).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let opened = s.lock().count("open");
        let checks = s.lock().count("folders");
        until("more checks", SOON, || s.lock().count("folders") > checks + 5).await;
        assert_eq!(s.lock().count("open"), opened);
        s.lock().deliver(1);
        same("new mail", &s, &st).await;
        // The check, the headers and the text each open the inbox.
        let more = s.lock().count("open") - opened;
        assert!(more <= 4, "{more}");
    }
}

/// The numbers of a folder start over, so everything known about it is worthless. Nothing may be mixed up.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_numbered_anew_or_deleted() {
    for (offers, odd) in [(Offers::ICLOUD, false), (Offers::PLAIN, false), (Offers::FASTMAIL, true)] {
        let s = start(400, offers).await;
        s.lock().imap.as_mut().unwrap().odd_ids = odd;
        let d = Dir::new(&format!("anew{}{odd}", offers.condstore));
        let st = d.store();
        let a = st.add_account("imap", "me@example.com").unwrap();
        let _e = Engine::start(st.clone(), a, client(&s), quick());
        same("first sync", &s, &st).await;
        s.lock().renumber("INBOX");
        same("new numbers", &s, &st).await;
        s.lock().delete_folder("Folder_1");
        same("a deleted folder", &s, &st).await;
        until("its name gone", SOON, || !st.folders(a).unwrap().iter().any(|f| f.name.contains("Folder 1"))).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn problems_with_the_sign_in_are_named() {
    let s = start(10, Offers::ICLOUD).await;
    let wrong = Imap::with(settings(&s.url), "wrong".into(), DEADLINE);
    assert!(matches!(wrong.check().await, Err(Error::SignIn(_))));
    assert!(matches!(wrong.sender().identities().await, Err(Error::SignIn(_))));
    client(&s).check().await.unwrap();
    let host = Host { name: "mail.example.com".into(), port: 143, security: Security::None, user: "me".into() };
    let open = Imap::with(Settings { imap: host, ..settings(&s.url) }, "x".into(), DEADLINE);
    assert!(matches!(open.check().await, Err(Error::Refused(m)) if m.contains("without encryption")));
}

/// Someone in between adds words before the connection is secure, hoping that they count afterwards.
#[tokio::test]
async fn nothing_said_before_encryption_counts() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let mut heard = vec![];
        for _ in 0..2 {
            let (mut io, _) = l.accept().await.unwrap();
            let mut b = [0; 500];
            io.write_all(b"220 ready\r\n").await.unwrap();
            for answer in ["250-fake\r\n250 STARTTLS\r\n", "220 go\r\n235 signed in\r\n250 injected\r\n"] {
                let n = io.read(&mut b).await.unwrap_or(0);
                heard.extend_from_slice(&b[..n]);
                let _ = io.write_all(answer.as_bytes()).await;
            }
            while let Ok(n @ 1..) = io.read(&mut b).await {
                heard.extend_from_slice(&b[..n]);
            }
        }
        heard
    });
    let s = start(10, Offers::ICLOUD).await;
    let smtp = Host { name: "127.0.0.1".into(), port, security: Security::StartTls, user: "me".into() };
    let mail = Imap::with(Settings { smtp, ..settings(&s.url) }, "refresh-3".into(), DEADLINE);
    for _ in 0..2 {
        let e = mail.sender().identities().await.unwrap_err();
        assert!(
            matches!(&e, Error::BadAnswer(m) if m.contains("before the connection was secure")) || matches!(e, Error::Offline(_)),
            "{e:?}"
        );
    }
    let heard = String::from_utf8_lossy(&server.await.unwrap()).to_string();
    assert!(!heard.contains("AUTH") && heard.contains("STARTTLS"), "the password was sent without encryption: {heard}");
}

/// The trial for real accounts runs against fake servers first, so that a mistake in it cannot reach real mail.
#[tokio::test(flavor = "multi_thread")]
async fn the_trial_for_real_accounts() {
    for (name, offers) in [
        ("trial-icloud", Offers::ICLOUD),
        ("trial-fastmail", Offers { files_sent: true, ..Offers::FASTMAIL }),
        ("trial-plain", Offers::PLAIN),
    ] {
        let s = start(50, offers).await;
        {
            let mut m = s.lock();
            (m.may_change, m.may_send, m.faults.deliver_to_self) = (true, true, true);
        }
        let others = remote(&s);
        let d = Dir::new(name);
        let st = d.store();
        let a = st.add_account("imap", "me@example.com").unwrap();
        let e = Engine::start(st.clone(), a, client(&s), quick());
        same("first sync", &s, &st).await;
        let patience = Patience {
            soon: SOON * SLOW,
            late: Duration::from_millis(500),
            outbox: outbox::Config { settle: Duration::from_millis(500), ..outbox::Config::default() },
            changes: changes::Config { retry: Duration::from_millis(50), retry_most: Duration::from_millis(200) },
        };
        let mut said = vec![];
        let fine = trial::run(&st, a, &e, patience, &mut |v, what| said.push(format!("{v:?} {what}"))).await;
        assert!(fine.as_ref().is_ok_and(|f| *f), "{name}: {fine:?} {said:#?}");
        assert_eq!(said.iter().any(|l| l.contains("by itself")), offers.files_sent, "{said:#?}");
        assert_eq!(s.lock().sent.len(), 6);
        let now = remote(&s);
        assert!(others.iter().all(|(id, l)| now.get(id) == Some(l)), "{name}: other mail was touched");
    }
}

/// A request for a message can meet a folder that another request opened just before the message arrived.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_just_arrived_is_not_called_gone() {
    for offers in [Offers::ICLOUD, Offers::PLAIN] {
        let s = start(20, offers).await;
        let mail = client(&s);
        for i in 0..20 {
            let old = s.lock().known_as(i);
            mail.header(&old, Priority::Urgent).await.unwrap();
            s.lock().deliver(1);
            let new = s.lock().known_as(20 + i);
            assert!(mail.header(&new, Priority::Urgent).await.is_ok(), "{new}");
        }
    }
}
