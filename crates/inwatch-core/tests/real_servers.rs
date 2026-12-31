//! The fake servers could share a mistake with InWatch. So this runs against real server programs on this
//! computer: Dovecot, Cyrus (which Fastmail runs) and Radicale. See scripts/real-servers.sh.
//!
//!     cargo test -p inwatch-core --test real_servers -- --ignored
#[path = "common/calendar.rs"]
mod calendar;
mod common;
use calendar::{agrees, find, guest, hurry, meeting, near, ready, same_as_fresh, saved, today};
use common::*;
use inwatch_core::{
    calendar::{
        Notify, Scope,
        caldav::CaldavCalendar,
        sync::CalendarEngine,
        trial::{self, OwnOnly},
    },
    changes::{self, Changer},
    compose::{Address, Draft},
    discover,
    imap::{Host, Imap, Security, Settings},
    outbox::{self, Outbox, State},
    provider::MailProvider,
    search::Search,
    store::{Store, now_ms},
    sync::{Config, Engine},
};
use jiff::ToSpan;
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const ME: &str = "me@example.com";
const PASSWORD: &str = "app-password";
/// Where the servers put what was sent. scripts/real-servers.sh says what to set.
fn sink() -> Option<PathBuf> {
    std::env::var_os("INWATCH_REAL_SERVERS").map(|f| Path::new(&f).join("sink")).filter(|f| f.exists())
}

/// Another mail program, as simple as can be.
struct Other(BufReader<TcpStream>);
impl Other {
    fn new(port: u16) -> Self {
        let mut o = Other(BufReader::new(TcpStream::connect(("127.0.0.1", port)).unwrap()));
        o.line();
        o.run("AUTHENTICATE PLAIN AG1lQGV4YW1wbGUuY29tAGFwcC1wYXNzd29yZA==");
        o
    }
    fn line(&mut self) -> String {
        let mut b = vec![];
        self.0.read_until(b'\n', &mut b).unwrap();
        String::from_utf8_lossy(&b).trim_end().to_string()
    }
    /// The lines of the answer. Text sent as a literal is put into its line.
    fn run(&mut self, command: &str) -> Vec<String> {
        self.0.get_mut().write_all(format!("a {command}\r\n").as_bytes()).unwrap();
        self.answer(command)
    }
    fn answer(&mut self, command: &str) -> Vec<String> {
        let mut out = vec![];
        loop {
            let mut l = self.line();
            while let Some(n) = l.strip_suffix('}').and_then(|x| x.rsplit_once('{')).and_then(|x| x.1.parse::<usize>().ok()) {
                let mut b = vec![0; n];
                self.0.read_exact(&mut b).unwrap();
                l = format!("{l}{}{}", String::from_utf8_lossy(&b), self.line());
            }
            if l.starts_with("a ") {
                assert!(l.starts_with("a OK"), "{command}: {l}");
                return out;
            }
            assert!(!l.is_empty(), "{command}: the server hung up");
            out.push(l);
        }
    }
    fn append(&mut self, folder: &str, marks: &str, raw: &[u8]) {
        self.0.get_mut().write_all(format!("a APPEND {folder} ({marks}) {{{}}}\r\n", raw.len()).as_bytes()).unwrap();
        let l = self.line();
        assert!(l.starts_with('+'), "{l}");
        self.0.get_mut().write_all(raw).unwrap();
        self.0.get_mut().write_all(b"\r\n").unwrap();
        self.answer("APPEND");
    }
    /// Folder, number in the test, read, flagged.
    fn all(&mut self, folders: &[(&str, &str)]) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for (name, label) in folders {
            self.run(&format!("EXAMINE \"{name}\""));
            let l = self.run("UID FETCH 1:* (FLAGS BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])");
            for l in l.iter().filter(|l| l.contains(" FETCH ") && l.contains('<') && !l.contains("\\Deleted")) {
                let id = &l[l.find('<').unwrap()..=l.rfind('>').unwrap()];
                out.insert(format!("{label} {id} {} {}", l.contains("\\Seen"), l.contains("\\Flagged")));
            }
        }
        out
    }
}
fn local(st: &Store) -> BTreeSet<String> {
    st.with_reader(|db| {
        let mut q = db.prepare(
            "SELECT group_concat(l.remote_id), coalesce(m.message_id, ''), m.unread FROM message m JOIN membership x ON x.message = m.id
             JOIN label l ON l.id = x.label AND l.remote_id NOT IN ('FOCUSED', 'UNREAD') AND l.remote_id NOT LIKE 'category:%' GROUP BY m.id",
        )?;
        q.query_map([], |r| {
            let labels: String = r.get(0)?;
            let flagged = labels.split(',').any(|l| l == "STARRED");
            let folder: Vec<_> = labels.split(',').filter(|l| *l != "STARRED").collect();
            Ok(format!("{} {} {} {flagged}", folder.join("+"), r.get::<_, String>(1)?, !r.get::<_, bool>(2)?))
        })?
        .collect()
    })
    .unwrap()
}
fn letter(n: usize) -> Vec<u8> {
    let body = match n % 5 {
        0 => "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\nGrüße aus Köln, Teil {n}\r\n".to_string(),
        1 => {
            "Content-Type: text/html; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>Caf=E9 {n}</p>\r\n".into()
        }
        2 => format!(
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"x(y)\"\r\n\r\nintro\r\n--x(y)\r\nContent-Type: multipart/alternative; boundary=in\r\n\r\n\
             --in\r\nContent-Type: text/plain\r\n\r\nplain {{n}}\r\n--in\r\nContent-Type: text/html\r\n\r\n<b>rich {{n}}</b>\r\n--in--\r\n\
             --x(y)\r\nContent-Type: application/octet-stream; name=\"a \\\"b\\\".bin\"\r\nContent-Disposition: attachment; filename=\"a \\\"b\\\".bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{}--x(y)--\r\n",
            "SW5XYXRjaCBJbldhdGNoIEluV2F0Y2ggSW5XYXRjaCBJbldhdGNoIEluV2F0Y2ggSW5XYXRjaCBJbldh\r\n".repeat(900)
        ),
        3 => format!("\r\n{}", "A line of plain text without any type {n}\r\n".repeat(2000)),
        _ => "Content-Type: message/rfc822\r\n\r\nFrom: b@example.org\r\nSubject: inside\r\n\r\nforwarded {n}\r\n".into(),
    };
    let subject = ["=?utf-8?Q?Gr=C3=BC=C3=9Fe?= {n}", "Plain \\ \"quoted\" (odd) {n}", "Rohe Umlaute äöü {n}", "", "[list] {n} {5}"][n % 5];
    let head = format!(
        "From: \"Someone, Else\" <s{}@example.org>\r\nTo: me@example.com\r\nSubject: {subject}\r\nMessage-ID: <real-{{n}}@example.org>\r\nDate: Mon, 7 Dec 2026 {:02}:{:02}:00 +0100\r\n",
        n % 7,
        n / 60 % 24,
        n % 60
    );
    (head + &body).replace("{n}", &n.to_string()).into_bytes()
}
fn settings(port: u16) -> Settings {
    let at = |port| Host { name: "127.0.0.1".into(), port, security: Security::None, user: ME.into() };
    Settings { address: ME.into(), imap: at(port), smtp: at(10025), ..Settings::default() }
}
fn there(what: &str) -> bool {
    let is = sink().is_some();
    if !is {
        println!("{what}: start scripts/real-servers.sh first and set what it prints");
    }
    is
}

/// Both mail servers send into the same folder, and the tests count what arrives there.
static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
async fn mail(name: &str, port: u16) {
    assert!(there(name));
    const FOLDERS: &[(&str, &str)] =
        &[("INBOX", "INBOX"), ("Archive", "ARCHIVE"), ("Trash", "TRASH"), ("Sent", "SENT"), ("Drafts", "DRAFT"), ("Junk", "SPAM")];
    let mut o = Other::new(port);
    for (f, _) in FOLDERS {
        o.run(&format!("SELECT {f}"));
        o.run("UID STORE 1:* +FLAGS.SILENT (\\Deleted)");
        o.run("EXPUNGE");
    }
    for n in 0..300 {
        o.append(if n % 10 == 9 { "Archive" } else { "INBOX" }, ["", "\\Seen", "\\Seen \\Flagged"][n % 3], &letter(n));
    }
    let checked = discover::check(settings(port), PASSWORD, DEADLINE).await;
    checked.receiving.unwrap();
    checked.sending.unwrap();
    let d = Dir::new(&format!("real-mail-{name}"));
    let st = d.store();
    let a = st.add_account("imap", ME).unwrap();
    let i = Imap::with(settings(port), PASSWORD.into(), DEADLINE);
    let (sender, changer) = (i.sender(), i.changer());
    let looks = Config { poll: Duration::from_millis(100), compare: Duration::from_secs(3600), ..Config::default() };
    let _e = Engine::start(st.clone(), a, i, looks);
    let same = async |what: &str, o: &mut Other| {
        let t = Instant::now();
        loop {
            let s = st.status(a).unwrap();
            let (x, y) = (local(&st), o.all(FOLDERS));
            if s.content_left == 0 && s.complete() && x == y {
                return println!("{name}: {what} after {:?}", t.elapsed());
            }
            let few = |a: &BTreeSet<String>, b: &BTreeSet<String>| a.difference(b).take(5).cloned().collect::<Vec<_>>();
            assert!(t.elapsed() < SOON * SLOW, "{name}, {what}: {s:?}\nonly here {:#?}\nonly there {:#?}", few(&x, &y), few(&y, &x));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    same("first sync", &mut o).await;
    assert_eq!(st.status(a).unwrap().set_aside, 0);

    // Another program does all kinds of things.
    o.run("SELECT INBOX");
    o.run("UID STORE 1:40 +FLAGS (\\Seen)");
    o.run("STORE 20:60 -FLAGS (\\Seen \\Flagged)");
    o.run("STORE 61:70 +FLAGS ($Important Work)");
    o.run("MOVE 71:80 Trash");
    o.run("COPY 81:85 Archive");
    o.run("STORE 81:90 +FLAGS.SILENT (\\Deleted)");
    o.run("EXPUNGE");
    o.append("INBOX", "", &letter(1000));
    o.append("Junk", "", &letter(1001));
    same("changes made elsewhere", &mut o).await;

    let quick = changes::Config { retry: Duration::from_millis(50), retry_most: Duration::from_millis(200) };
    let _c = Changer::start(st.clone(), a, changer, quick);
    let one = |n: usize| -> i64 {
        let id = format!("<real-{n}@example.org>");
        st.with_reader(|db| db.query_row("SELECT max(id) FROM message WHERE message_id = ?", [id], |r| r.get(0))).unwrap()
    };
    let ids: Vec<i64> = (200..240).filter(|n| n % 10 != 9).map(one).collect();
    let done = st.change(&ids[..10], &["ARCHIVE"], &["INBOX"]).unwrap();
    st.change(&ids[10..20], &["TRASH"], &["INBOX"]).unwrap();
    st.change(&ids[20..30], &["STARRED", "category:Later"], &["UNREAD"]).unwrap();
    until("the changes", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    same("changes made here", &mut o).await;
    st.undo(&done).unwrap();
    until("the undo", SOON, || st.waiting_changes(a).unwrap().count == 0).await;
    same("undo", &mut o).await;
    assert_eq!(ids[..10], (200..211).filter(|n| n % 10 != 9).map(one).collect::<Vec<_>>());

    // Sending
    let _alone = SENDING.lock().await;
    let taken = || std::fs::read_dir(sink().unwrap()).unwrap().count();
    let before = taken();
    let _o = Outbox::start(st.clone(), a, sender, outbox::Config { settle: Duration::from_millis(500), ..outbox::Config::default() });
    let mut sent = vec![];
    for n in 0..10 {
        let text = Draft {
            from: Address::new("Me", ME),
            to: vec![Address::new("Jörg", "joerg@example.org")],
            bcc: vec![Address::new("", "secret@example.org")],
            subject: format!("Grüße {n}"),
            text: ".\r\n.. dots\r\n".into(),
            ..Draft::default()
        };
        sent.push(st.new_draft(a, &text).unwrap());
        st.send(sent[n], now_ms()).unwrap();
    }
    until("every message", SOON, || sent.iter().all(|i| st.outgoing(*i).unwrap().unwrap().state == State::Confirmed)).await;
    until("no drafts", SOON, || o.all(&FOLDERS[4..5]).is_empty()).await;
    assert_eq!((taken() - before, o.all(&FOLDERS[3..4]).len()), (10, 10));
    for f in std::fs::read_dir(sink().unwrap()).unwrap() {
        let t = String::from_utf8_lossy(&std::fs::read(f.unwrap().path()).unwrap()).into_owned();
        assert!(t.starts_with("X-To: ") && t.matches("secret@").count() == 1, "hidden recipients stay hidden: {t}");
    }
    same("sent mail", &mut o).await;

    // The server's own search
    let i = Imap::with(settings(port), PASSWORD.into(), DEADLINE);
    for (words, least) in [("Köln", 30), ("forwarded", 30), ("nowhere-at-all", 0)] {
        let l = i.search(&Search { text: words.into(), ..Search::default() }, 500).await.unwrap().unwrap();
        println!("{name}: {} hits for {words}", l.len());
        assert!(l.len() >= least && (least > 0 || l.is_empty()), "{words}: {}", l.len());
    }

    // Folders come, change their name and go.
    o.run("CREATE \"Old &AOQ- box\"");
    o.append("\"Old &AOQ- box\"", "", &letter(2000));
    let has = |n: &str| st.folders(a).unwrap().iter().any(|f| f.name.contains(n));
    until("a new folder", SOON, || has("Old ä box")).await;
    until("its message", SOON, || local(&st).iter().any(|l| l.contains("<real-2000@"))).await;
    o.run("RENAME \"Old &AOQ- box\" \"New box\"");
    until("its new name", SOON, || has("New box") && !has("Old ä box") && local(&st).iter().any(|l| l.contains("<real-2000@"))).await;
    o.run("DELETE \"New box\"");
    until("it to go", SOON, || !has("New box") && !local(&st).iter().any(|l| l.contains("<real-2000@"))).await;
    same("folders", &mut o).await;
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/real-servers.sh"]
async fn mail_at_dovecot() {
    mail("dovecot", 10143).await;
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/real-servers.sh"]
async fn mail_at_cyrus() {
    mail("cyrus", 10144).await;
}

async fn calendars(name: &str, url: &str) {
    assert!(there(name));
    let p = || CaldavCalendar::at(url, ME, PASSWORD, ME, DEADLINE);
    let d = Dir::new(&format!("real-calendars-{name}"));
    let st = d.store();
    let a = st.add_account("imap", ME).unwrap();
    let e = CalendarEngine::start(st.clone(), a, OwnOnly::new(p()).await.unwrap(), calendar::quick());
    ready(&st, a).await;
    let r = trial::run(&st, &e, a, hurry()).await.unwrap();
    for s in &r.steps {
        println!("{name}: {} in {:?} {:#?}", s.what, s.saved, s.surprises);
    }
    assert_eq!((r.stopped.as_deref(), r.left_over, r.steps.len()), (None, Some(0), 21));
    assert!(r.steps.iter().all(|s| s.surprises.is_empty()));
    drop(e);

    // With guests, and a series with a change of its own, seen by a second computer as well.
    let _e = CalendarEngine::start(st.clone(), a, p(), calendar::quick());
    let c = calendar::main_calendar(&st, a);
    let mut f = meeting("Weekly", today() + 1.days(), 9, 60);
    f.repeat = vec!["RRULE:FREQ=WEEKLY;COUNT=5".into()];
    if name == "cyrus" {
        // Radicale cannot send invitations, and InWatch refuses to save what guests would never hear of.
        f.guests = vec![guest("pat@example.org")];
    }
    st.new_event(c, &f, Some(Notify::Everyone)).unwrap();
    saved(&st).await;
    let second = near(&st).into_iter().filter(|i| i.fields.title == "Weekly").nth(1).unwrap();
    let mut g = second.fields.clone();
    g.title = "Moved once".into();
    st.change_event(&second.at, Scope::One, &g, Some(Notify::Everyone)).unwrap();
    saved(&st).await;
    assert_eq!(near(&st).iter().filter(|i| i.fields.title == "Weekly").count(), 4);
    same_as_fresh(&format!("real-{name}"), &st, "imap", p).await;
    agrees(&st, a, &p()).await;
    st.delete_event(&find(&st, "Weekly").at, Scope::All, Some(Notify::Everyone)).unwrap();
    saved(&st).await;
    assert!(near(&st).is_empty());
    agrees(&st, a, &p()).await;
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/real-servers.sh"]
async fn calendars_at_cyrus() {
    calendars("cyrus", "http://127.0.0.1:10080/").await;
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/real-servers.sh"]
async fn calendars_at_radicale() {
    calendars("radicale", "http://127.0.0.1:10232/").await;
}
