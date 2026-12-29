//! Searching, for every mail service.
mod common;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::*;
use fake_gmail::Server;
use inwatch_core::{
    search::{Found, Indexer, Piece, Search, mark},
    store::Store,
    sync::{Config, Engine},
};
use std::{sync::Arc, time::Duration};

for_every_service!(
    finds_words_parts_phrases_and_files,
    filters_narrow_a_search,
    follows_every_change,
    says_what_is_missing_and_asks_the_service,
    files_that_fail_do_not_stop_the_others,
);

fn quick() -> Config {
    Config {
        poll: Duration::from_millis(50),
        retry_after: Duration::from_millis(200),
        watchdog: Duration::from_secs(5),
        ..Config::default()
    }
}
fn letter(from: &str, to: &str, subject: &str, body: &str, files: &[(&str, &[u8])]) -> String {
    let mut m = format!("From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{subject}@example.com>\r\nMIME-Version: 1.0\r\n");
    let kind = if body.starts_with('<') { "text/html" } else { "text/plain" };
    if files.is_empty() {
        return m + &format!("Content-Type: {kind}; charset=utf-8\r\n\r\n{body}\r\n");
    }
    m += &format!("Content-Type: multipart/mixed; boundary=XX\r\n\r\n--XX\r\nContent-Type: {kind}; charset=utf-8\r\n\r\n{body}\r\n");
    for (name, data) in files {
        m += &format!(
            "--XX\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            STANDARD.encode(data)
        );
    }
    m + "--XX--\r\n"
}
const PDF: &[u8] = include_bytes!("data/two-pages.pdf");
const DOCX: &[u8] = include_bytes!("data/letter.docx");

struct Desk {
    st: Arc<Store>,
    a: i64,
    sync: Engine<Mail>,
    _index: Indexer,
    d: Dir,
}
impl Desk {
    fn new(k: Kind, s: &Server, name: &str) -> Self {
        let d = k.dir(name);
        let st = d.store();
        let a = st.add_account(k.provider(), "me@example.com").unwrap();
        let sync = Engine::start(st.clone(), a, mail(s), quick());
        Desk { _index: Indexer::start(st.clone(), Duration::from_millis(20)), st, a, sync, d }
    }
    async fn settled(&self, messages: u64) {
        until("everything can be searched", SOON, || {
            let s = self.st.status(self.a).unwrap();
            s.messages == messages as i64 && s.complete() && self.st.unsearched(None).unwrap()[0].is_complete()
        })
        .await;
    }
    fn find(&self, q: &Search) -> Found {
        self.st.search(q, None, 50, || true).unwrap()
    }
    fn subjects(&self, q: &Search) -> Vec<String> {
        let ids: Vec<i64> = self.find(q).hits.iter().map(|h| h.message).collect();
        self.st.rows(&ids, None).unwrap().into_iter().map(|r| r.subject).collect()
    }
    fn typed(&self, text: &str) -> Vec<String> {
        self.subjects(&words(text))
    }
}
fn words(text: &str) -> Search {
    Search { text: text.into(), ..Search::default() }
}
fn shown(p: &[Piece]) -> String {
    p.iter().map(|p| if p.hit { format!("[{}]", p.text) } else { p.text.clone() }).collect()
}

async fn finds_words_parts_phrases_and_files(k: Kind) {
    let s = k.start(30).await;
    {
        let mut m = s.lock();
        m.receive(&letter(
            "Ana Müller <ana@acme.example>",
            "me@example.com",
            "Lunch",
            "<p>Shall we eat at the <b>Café</b> on Friday?</p>",
            &[],
        ));
        m.receive(&letter(
            "Bob <bob@example.org>",
            "me@example.com",
            "Papers",
            "The papers you wanted",
            &[("scan 12.pdf", PDF), ("terms.docx", DOCX)],
        ));
        m.receive(&letter("Bob <bob@example.org>", "me@example.com", "Invoice paid", "The quarterly report and an invoice", &[]));
        m.receive(&letter("Yuki <yuki@example.jp>", "me@example.com", "東京会議", "明日の会議について", &[]));
    }
    let d = Desk::new(k, &s, "words");
    d.settled(34).await;

    // Newest first, in the text, the subject, the people and the files.
    assert_eq!(d.typed("invoice"), ["Invoice paid", "Papers"]);
    assert_eq!(d.typed("\"quarterly invoice\""), ["Papers"], "an exact phrase, in a file");
    assert_eq!(d.typed("quarterly invoice"), ["Invoice paid", "Papers"]);
    assert_eq!(d.typed("nvoic"), ["Invoice paid", "Papers"], "part of a word");
    assert_eq!(d.typed("\"nvoic\""), [""; 0], "quoted words are whole words");
    assert_eq!(d.typed("cafe FRI"), ["Lunch"], "accents and capitals do not matter");
    assert_eq!(d.typed("muller acme"), ["Lunch"]);
    assert_eq!(d.typed("papers warranty zebrafinch"), ["Papers"], "words from the text and two files");
    assert_eq!(d.typed("terms.docx"), ["Papers"], "the name of a file");
    assert_eq!(d.typed("会議"), ["東京会議"]);
    assert_eq!(d.typed("議会"), [""; 0]);
    // Spam, trash and drafts do not show up unless they are chosen.
    let apart =
        "SELECT count(DISTINCT x.message) FROM membership x JOIN label l ON l.id = x.label WHERE l.remote_id IN ('SPAM', 'TRASH', 'DRAFT')";
    let ordinary = 30 - d.st.with_reader(|db| db.query_row(apart, [], |r| r.get::<_, i64>(0))).unwrap() as usize;
    assert!((20..30).contains(&ordinary));
    for nothing in ["zebrafish", "invoice zebrafish", "\"invoice quarterly\"", "?", ""] {
        let expected = if nothing.is_empty() { ordinary + 4 } else { 0 };
        assert_eq!(d.find(&words(nothing)).hits.len(), expected, "{nothing}");
    }

    // What is shown for each.
    let one = |t: &str| d.find(&words(t)).hits.remove(0);
    let h = one("zebrafinch");
    let f = h.file.unwrap();
    assert_eq!((f.name.as_str(), f.page), ("scan 12.pdf", Some(2)));
    assert_eq!(shown(&h.excerpt), "Second page: [zebrafinch] contract");
    let h = one("warranty");
    assert_eq!(h.file.map(|f| (f.name, f.page)), Some(("terms.docx".into(), None)));
    let h = one("cafe");
    assert_eq!((h.file, shown(&h.excerpt)), (None, "Shall we eat at the [Café] on Friday?".into()));
    assert_eq!(shown(&mark("inv \"paid\"", "Invoice paid, unpaid")), "[Inv]oice [paid], unpaid");

    // Page by page, with nothing missing or twice.
    let (mut after, mut all) = (None, vec![]);
    loop {
        let f = d.st.search(&words("body"), after, 7, || true).unwrap();
        all.extend(f.hits.iter().map(|h| (h.date, h.message)));
        after = f.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(all.len(), ordinary);
    assert!(all.windows(2).all(|w| w[0].0 >= w[1].0));
    all.dedup();
    assert_eq!(all.len(), ordinary);
    assert_eq!(d.st.search(&words("body"), None, 50, || false).unwrap().hits.len(), ordinary, "asked only now and then");
    assert!(s.lock().writes.is_empty());
}

async fn filters_narrow_a_search(k: Kind) {
    let s = k.start(60).await;
    let (a, b) = {
        let mut m = s.lock();
        let a = m.receive(&letter("Ana <ana@acme.example>", "Team <team@example.com>", "Plan A", "budget", &[("plan.docx", DOCX)]));
        let b = m.receive(&letter("Bob <bob@example.org>", "me@example.com", "Plan B", "budget from ana", &[]));
        m.relabel(b, "STARRED", true);
        m.relabel(b, "UNREAD", false);
        (a, b)
    };
    let d = Desk::new(k, &s, "filters");
    d.settled(62).await;
    let plan = || words("budget");
    assert_eq!(d.subjects(&Search { from: "ana".into(), ..plan() }), ["Plan A"]);
    assert_eq!(d.subjects(&Search { from: "acme.ex".into(), ..Search::default() }), ["Plan A"]);
    assert_eq!(d.subjects(&Search { from: "an".into(), ..Search::default() }), ["Plan A"], "short, so only the start of a word");
    assert_eq!(d.subjects(&Search { to: "team".into(), ..plan() }), ["Plan A"]);
    assert_eq!(d.subjects(&Search { from: "bob".into(), to: "team".into(), ..plan() }), [""; 0]);
    assert_eq!(d.subjects(&Search { with_files: true, ..plan() }), ["Plan A"]);
    assert_eq!(d.subjects(&Search { unread: true, ..plan() }), ["Plan A"]);
    assert_eq!(d.subjects(&Search { flagged: true, ..plan() }), ["Plan B"]);
    assert_eq!(d.subjects(&Search { account: Some(d.a + 1), ..plan() }), [""; 0]);
    let date = |h: usize| d.find(&plan()).hits[h].date;
    let (newer, older) = (date(0), date(1));
    assert!(newer > older);
    assert_eq!(d.subjects(&Search { after: Some(newer), ..plan() }), ["Plan B"]);
    assert_eq!(d.subjects(&Search { before: Some(newer), ..plan() }), ["Plan A"]);
    assert_eq!(d.subjects(&Search { after: Some(older), before: Some(older + 1), ..Search::default() }), ["Plan A"]);

    // Folders, and what stays out of sight unless it is chosen.
    {
        let mut m = s.lock();
        m.relabel(a, "TRASH", true);
        m.relabel(b, "INBOX", false);
        m.relabel(b, "Label_3", true);
    }
    until("the moves", SOON, || d.typed("budget") == ["Plan B"]).await;
    until("the label", SOON, || d.subjects(&Search { label: Some(k.tag(3)), ..plan() }) == ["Plan B"]).await;
    // Over IMAP it leaves one folder before it shows up in the other.
    until("the trash", SOON, || d.subjects(&Search { label: Some("TRASH".into()), ..plan() }) == ["Plan A"]).await;
    assert_eq!(d.subjects(&Search { label: Some("INBOX".into()), ..plan() }), [""; 0]);
    assert_eq!(d.subjects(&Search { label: Some("nowhere".into()), ..plan() }), [""; 0]);
}

async fn follows_every_change(k: Kind) {
    let s = k.start(200).await;
    let d = Desk::new(k, &s, "follows");
    d.settled(200).await;
    let numbered = |q: &str| d.find(&Search { text: q.into(), ..Search::default() }).hits.len();
    assert_eq!(numbered("\"number 150\""), 1);
    let i = {
        let mut m = s.lock();
        m.delete([150]);
        m.receive(&letter("Ana <ana@acme.example>", "me@example.com", "Arrival", "just landed", &[]))
    };
    until("the new message", SOON, || numbered("landed") == 1).await;
    until("the deletion", SOON, || numbered("\"number 150\"") == 0).await;
    s.lock().delete([i]);
    until("the second deletion", SOON, || numbered("landed") == 0).await;
    // Nothing of a deleted message stays in the indexes.
    until("the index to let go", SOON, || !d.st.index_some().unwrap()).await;
    let left =
        |t: &str| d.st.with_reader(|db| db.query_row(&format!("SELECT count(*) FROM {t}('landed')"), [], |r| r.get::<_, i64>(0))).unwrap();
    assert_eq!(left("search_words"), 0);

    // After a rebuild, the same answers again.
    let before = d.typed("body topic");
    d.st.rebuild(d.a).unwrap();
    d.settled(199).await;
    assert_eq!(d.typed("body topic"), before);
    assert_eq!(numbered("body"), 50);
    let docs = d.st.with_reader(|db| db.query_row("SELECT count(*) FROM search_words('body')", [], |r| r.get::<_, i64>(0))).unwrap();
    until("the old entries to go", SOON, || !d.st.index_some().unwrap()).await;
    assert!(docs >= 199);
    assert_eq!(d.st.with_reader(|db| db.query_row("SELECT count(*) FROM search_words('body')", [], |r| r.get::<_, i64>(0))).unwrap(), 199);
}

async fn says_what_is_missing_and_asks_the_service(k: Kind) {
    let s = k.start(40).await;
    {
        let mut m = s.lock();
        let old = m.receive(&letter("Ana <ana@acme.example>", "me@example.com", "Old plan", "the hidden budget", &[("plan.docx", DOCX)]));
        m.receive(&letter("Bob <bob@example.org>", "me@example.com", "New plan", "the open budget", &[]));
        // Its text does not arrive.
        m.faults.hold_content.insert(fake_gmail::id_of(old));
    }
    let d = Desk::new(k, &s, "missing");
    until("the rest", SOON, || d.typed("budget") == ["New plan"] && d.st.unsearched(None).unwrap()[0].without_text == 1).await;
    let u = d.st.unsearched(Some(d.a)).unwrap().remove(0);
    let when = d.find(&words("old plan")).hits[0].date;
    assert_eq!((u.is_complete(), u.without_text_until), (false, Some(when)), "newer mail is complete");

    // The service knows it.
    let ask = |q: Search| {
        let d = &d;
        async move {
            let ids = d.sync.search_server(&q, 50).await.unwrap().unwrap();
            d.st.rows(&ids, None).unwrap().into_iter().map(|r| r.subject).collect::<Vec<_>>()
        }
    };
    assert_eq!(ask(words("budget")).await, ["New plan", "Old plan"]);
    assert_eq!(ask(words("\"hidden budget\"")).await, ["Old plan"]);
    assert_eq!(ask(Search { from: "acme".into(), with_files: true, ..words("budget") }).await, ["Old plan"]);
    assert_eq!(ask(Search { to: "nobody".into(), ..words("budget") }).await, [""; 0]);
    assert_eq!(ask(Search { after: Some(when + 1), ..words("budget") }).await, ["New plan"]);
    assert_eq!(ask(Search { before: Some(when), ..words("budget") }).await, [""; 0]);
    assert_eq!(ask(Search { label: Some("INBOX".into()), unread: true, ..words("budget") }).await, ["New plan", "Old plan"]);
    assert_eq!(ask(Search { label: Some("TRASH".into()), ..words("budget") }).await, [""; 0]);
    assert_eq!(ask(Search { flagged: true, ..words("budget") }).await, [""; 0]);
    assert_eq!(ask(words("from:ana OR budget)")).await, [""; 0], "what is typed is never a command");

    s.lock().faults.hold_content.clear();
    until("the text", SOON, || d.typed("\"hidden budget\"") == ["Old plan"]).await;
    s.lock().faults.outage = Some(503);
    assert!(d.sync.search_server(&words("budget"), 50).await.is_err());
}

async fn files_that_fail_do_not_stop_the_others(k: Kind) {
    let s = k.start(0).await;
    {
        let mut m = s.lock();
        m.receive(&letter("a@example.com", "me@example.com", "Good", "one", &[("good.docx", DOCX)]));
        m.receive(&letter(
            "a@example.com",
            "me@example.com",
            "Damaged",
            "two",
            &[("damaged.pdf", &[b"%PDF-1.7\n".as_slice(), &[7; 20_000]].concat())],
        ));
        m.receive(&letter("a@example.com", "me@example.com", "Unknown", "three", &[("archive.zip", &[1; 50])]));
        m.faults.cut_attachments = 1;
    }
    let d = Desk::new(k, &s, "files");
    // The download that was cut off gets another turn.
    until("the first round", SOON, || s.lock().faults.cut_attachments == 0 && d.st.unsearched(None).unwrap()[0].files <= 1).await;
    d.d.damage("UPDATE file_todo SET retry_at = 0"); // It would come after a minute.
    until("all files", SOON, || d.st.unsearched(None).unwrap()[0].files == 0).await;
    until("the good one", SOON, || d.typed("warranty") == ["Good"]).await;
    assert_eq!(d.typed("archive.zip"), ["Unknown"]);
    assert_eq!(d.st.unsearched(None).unwrap()[0].unreadable_files, 2);
    // A file whose reading ended the program twice is left alone from then on.
    d.d.damage(
        "INSERT INTO file_todo(attachment, account, date, tries)
         SELECT a.id, m.account, m.date, 5 FROM attachment a JOIN message m ON m.id = a.message WHERE a.name = 'good.docx'",
    );
    until("it to be given up", SOON, || {
        let u = d.st.unsearched(None).unwrap().remove(0);
        (u.files, u.unreadable_files) == (0, 3)
    })
    .await;
}
