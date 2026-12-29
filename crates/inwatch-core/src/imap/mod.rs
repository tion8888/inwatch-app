//! Any mail service that speaks IMAP, such as iCloud and Fastmail.
//!
//! IMAP numbers messages within a folder, so a message that moves gets a new number. An ID here
//! therefore says where the message is: `<number>.<generation of the folder>.<folder>`. When InWatch
//! moves a message itself, [`change`] tells the store the new ID, so nothing is downloaded again.
//!
//! Reading opens folders for reading only and never marks anything as read.
mod change;
mod message;
mod read;
mod send;
pub mod trial;
pub(crate) mod wire;

pub use crate::line::{Host, Security};
pub use change::ImapChanger;
pub use send::ImapSender;

use crate::provider::{Error, Header, Label, Priority, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    ops::{Deref, DerefMut},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::OwnedMutexGuard, time::Instant};
use wire::{Conn, Outcome, Value, decode_name, quoted};

/// How to reach one account. The password is kept apart from this.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// The address of the account, which is also what it sends from.
    pub address: String,
    pub imap: Host,
    pub smtp: Host,
    /// Where to look for calendars, if the service has any.
    #[serde(default)]
    pub caldav: Option<String>,
    /// The name to sign in to the calendars with.
    #[serde(default)]
    pub caldav_user: String,
    /// Other addresses the person says this account may send from. IMAP has no way to ask.
    #[serde(default)]
    pub aliases: Vec<String>,
}

const STARRED: &str = "STARRED";
const DRAFT: &str = "DRAFT";
const SENT: &str = "SENT";
const ARCHIVE: &str = "ARCHIVE";
const CATEGORY: &str = "category:";
const UNREAD: &str = crate::provider::UNREAD;

/// Labels, how servers mark the folder, and what it is called where they do not. The names are those of
/// iCloud, Fastmail, common server programs, and mail programs in a few languages.
const WELL_KNOWN: [(&str, &str, &[&str]); 5] = [
    (SENT, "\\Sent", &["sent", "sent messages", "sent items", "sent mail", "gesendet", "gesendete objekte", "envoyés", "enviados"]),
    (DRAFT, "\\Drafts", &["drafts", "draft", "entwürfe", "brouillons", "borradores"]),
    (ARCHIVE, "\\Archive", &["archive", "archives", "archiv"]),
    ("SPAM", "\\Junk", &["junk", "spam", "junk mail", "junk e-mail", "bulk mail", "spamverdacht", "indésirables"]),
    ("TRASH", "\\Trash", &["trash", "deleted messages", "deleted items", "bin", "papierkorb", "corbeille", "papelera"]),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folder {
    /// As the server writes it.
    name: String,
    title: String,
    /// What stands in message IDs: an ID that survives renaming where there is one, else the name.
    key: String,
    label: String,
}

/// What a folder looks like from outside. Any change to its messages changes this.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    validity: u32,
    next: u32,
    modseq: u64,
    count: u32,
    unseen: u32,
}

/// The labels a message carries, except for its folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Flags {
    seen: bool,
    flagged: bool,
    /// Marked for removal. InWatch treats it as gone, as other programs do.
    deleted: bool,
    draft: bool,
    keywords: Vec<String>,
}
/// Marks that programs leave for each other, which mean nothing to people.
fn is_noise(k: &str) -> bool {
    let known = ["nonjunk", "notjunk", "junk", "junkrecorded", "forwarded", "mdnsent", "redirected", "receipthandled", "muted"];
    k.starts_with(['$', '\\']) || known.contains(&k.to_ascii_lowercase().as_str())
}
impl Flags {
    fn read(v: Option<&Value>) -> Self {
        let mut f = Flags::default();
        for a in v.and_then(Value::list).into_iter().flatten().filter_map(Value::text) {
            match a.to_ascii_lowercase().as_str() {
                "\\seen" => f.seen = true,
                "\\flagged" => f.flagged = true,
                "\\deleted" => f.deleted = true,
                "\\draft" => f.draft = true,
                _ if !is_noise(&a) => f.keywords.push(a),
                _ => {}
            }
        }
        f.keywords.sort();
        f
    }
    fn labels(&self) -> Vec<String> {
        let mut l: Vec<String> = self.keywords.iter().map(|k| format!("{CATEGORY}{k}")).collect();
        l.extend((!self.seen).then(|| UNREAD.into()));
        l.extend(self.flagged.then(|| STARRED.into()));
        l
    }
}

/// What RFC 8474 allows as the permanent ID of a folder.
fn is_object_id(i: &str) -> bool {
    (1..=255).contains(&i.len()) && i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn make_id(uid: u32, validity: u32, key: &str) -> String {
    format!("{uid}.{validity}.{key}")
}
fn read_id(id: &str) -> Result<(u32, u32, &str)> {
    let mut p = id.splitn(3, '.');
    let mut n = || p.next()?.parse().ok();
    let (u, v) = (n(), n());
    match (u, v, p.next()) {
        (Some(u), Some(v), Some(k)) => Ok((u, v, k)),
        _ => Err(Error::NotFound),
    }
}

/// Separate connections, so that nothing urgent stands behind a long download (SYNC-5, SEND-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    Check,
    List,
    Urgent,
    Recent,
    Headers,
    Content,
    Files,
    Change,
    Send,
}
const LANES: usize = 9;
const LANE: [Lane; LANES] = {
    use Lane::*;
    [Check, List, Urgent, Recent, Headers, Content, Files, Change, Send]
};
impl Lane {
    /// With a server that allows only a few connections, some have to be shared: four, two or just one.
    fn slot(self, few: usize) -> usize {
        [[0, 1, 2, 3, 4, 5, 6, 7, 8], [0, 2, 1, 1, 2, 2, 1, 0, 8], [0, 2, 0, 2, 2, 2, 2, 0, 0], [0; LANES]][few][self as usize]
    }
}

struct Selected {
    key: String,
    validity: u32,
    next: u32,
    modseq: u64,
    count: u32,
    writable: bool,
    /// Whether any keyword may be added.
    new_keywords: bool,
    keywords: Vec<String>,
    at: Instant,
}
struct Slot {
    conn: Conn,
    selected: Option<Selected>,
}
/// A connection in use. It goes back to its place unless something went wrong or its user went away.
struct Held {
    guard: OwnedMutexGuard<Option<Slot>>,
}
impl Deref for Held {
    type Target = Slot;
    fn deref(&self) -> &Slot {
        self.guard.as_ref().expect("a connection is there while it is held")
    }
}
impl DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Slot {
        self.guard.as_mut().expect("a connection is there while it is held")
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        if self.guard.as_ref().is_some_and(|s| !s.conn.usable()) {
            *self.guard = None;
        }
    }
}

/// Messages on their way to another folder, shared by the side that moves and the side that reads.
#[derive(Default)]
struct Moves {
    /// Being moved right now. What the server says about their old place no longer counts.
    away: HashSet<String>,
    /// Old and new IDs the store has not been told yet.
    done: Vec<(String, String)>,
    /// Old IDs that are certainly gone, for the next check to report.
    gone: Vec<String>,
}

#[derive(Default)]
struct Memory {
    folders: Option<Arc<Vec<Folder>>>,
    keywords: BTreeSet<String>,
    /// The server's permanent IDs for folders are not what they should be.
    bad_ids: bool,
    moves: Moves,
    /// How often a connection too many was refused. From then on, more is shared.
    few: usize,
    blocked: Option<Instant>,
    refusals: u32,
}

/// One account's connections and what they have learned. Reading, changing and sending share it.
struct Shared {
    settings: Settings,
    password: String,
    wait: Duration,
    slots: [Arc<tokio::sync::Mutex<Option<Slot>>>; LANES],
    memory: Mutex<Memory>,
}

/// Reads one mailbox.
#[derive(Clone)]
pub struct Imap {
    shared: Arc<Shared>,
    reader: Arc<read::Reader>,
}

impl Imap {
    pub fn new(settings: Settings, password: String) -> Self {
        Self::with(settings, password, Duration::from_secs(30))
    }
    /// `wait` is the longest silence before giving up on an answer.
    pub fn with(settings: Settings, password: String, wait: Duration) -> Self {
        let slots = std::array::from_fn(|_| Arc::default());
        let shared = Arc::new(Shared { settings, password, wait, slots, memory: Mutex::default() });
        Imap { shared, reader: Arc::default() }
    }
    pub fn changer(&self) -> ImapChanger {
        ImapChanger::new(self.shared.clone())
    }
    pub fn sender(&self) -> ImapSender {
        ImapSender::new(self.shared.clone())
    }
    /// Signs in once to see whether that works.
    pub async fn check(&self) -> Result<()> {
        let mut s = self.shared.slot(Lane::Check).await?;
        self.shared.survey(&mut s, false).await.map(drop)
    }
}

impl Shared {
    /// A connection that is signed in and answers.
    async fn slot(&self, lane: Lane) -> Result<Held> {
        if lane != Lane::Send {
            loop {
                let until = self.memory.lock().blocked;
                match until {
                    Some(t) if t > Instant::now() => tokio::time::sleep_until(t).await,
                    _ => break,
                }
            }
        }
        loop {
            let few = self.memory.lock().few;
            let n = lane.slot(few);
            let mut guard = self.slots[n].clone().lock_owned().await;
            if let Some(s) = guard.as_mut() {
                // A connection that rested may have died without a word.
                let rested = s.conn.used.elapsed() > (self.wait / 6).min(Duration::from_secs(5));
                if s.conn.usable() && (!rested || s.conn.run("NOOP").await.end.is_ok()) {
                    return Ok(Held { guard });
                }
                *guard = None;
            }
            match Conn::open(&self.settings.imap, &self.password, self.wait).await {
                Ok(conn) => {
                    *guard = Some(Slot { conn, selected: None });
                    return Ok(Held { guard });
                }
                // Perhaps only this many connections are allowed. Go on with those that exist.
                Err(Error::RateLimited) if self.has_connections(n) => {
                    drop(guard);
                    if !self.share_more(few) {
                        return Err(Error::RateLimited);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    /// Returns false if everything is shared already.
    fn share_more(&self, few: usize) -> bool {
        let mut m = self.memory.lock();
        if m.few == few {
            if few == 3 {
                return false;
            }
            m.few += 1;
        }
        let few = m.few;
        drop(m);
        // Connections that are no longer used would take the place of those that are.
        for (n, s) in self.slots.iter().enumerate() {
            if LANE.iter().all(|l| l.slot(few) != n)
                && let Ok(mut s) = s.try_lock()
            {
                *s = None;
            }
        }
        true
    }
    fn has_connections(&self, except: usize) -> bool {
        self.slots.iter().enumerate().any(|(i, s)| i != except && s.try_lock().map_or(true, |s| s.is_some()))
    }
    /// Closes connections that nobody has used for a while.
    fn tidy(&self) {
        for s in &self.slots {
            if let Ok(mut s) = s.try_lock()
                && s.as_ref().is_some_and(|s| s.conn.used.elapsed() > Duration::from_secs(120))
            {
                *s = None;
            }
        }
    }
    /// After "slow down", everything but sending rests, longer each time.
    fn note<T>(&self, r: Result<T>) -> Result<T> {
        let mut m = self.memory.lock();
        match &r {
            Err(Error::RateLimited) => {
                m.refusals = (m.refusals + 1).min(7);
                m.blocked = Some(Instant::now() + self.wait / 60 * (1 << m.refusals));
            }
            Ok(_) => (m.refusals, m.blocked) = (0, None),
            _ => {}
        }
        r
    }

    /// Every folder that holds messages, and what it looks like from outside if `states` is set.
    async fn survey(&self, s: &mut Slot, states: bool) -> Result<Vec<(Folder, State)>> {
        let ids = s.conn.can("OBJECTID") && !self.memory.lock().bad_ids;
        let mut items = vec!["UIDVALIDITY", "UIDNEXT", "MESSAGES"];
        items.extend(s.conn.can("CONDSTORE").then_some("HIGHESTMODSEQ").or(s.conn.can("QRESYNC").then_some("HIGHESTMODSEQ")));
        items.extend(ids.then_some("MAILBOXID"));
        items.extend((items.len() == 3).then_some("UNSEEN"));
        let items = items.join(" ");
        let together = s.conn.can("LIST-STATUS");
        let mut o = if together {
            s.conn.run(&format!("LIST \"\" \"*\" RETURN (STATUS ({items}))")).await.ok()?
        } else if s.conn.can("SPECIAL-USE") && s.conn.can("LIST-EXTENDED") {
            s.conn.run("LIST \"\" \"*\" RETURN (SPECIAL-USE)").await.ok()?
        } else {
            s.conn.run("LIST \"\" \"*\"").await.ok()?
        };
        // (name, separator, marks)
        let mut found: Vec<(String, String, Vec<String>)> = vec![];
        for l in o.named("LIST") {
            let [Value::List(marks), sep, name, ..] = l else { continue };
            let marks: Vec<String> = marks.iter().filter_map(Value::text).collect();
            let Some(name) = name.text() else { continue };
            // Views of messages that are somewhere else, and names that hold only other folders.
            let skip = ["\\All", "\\Flagged", "\\Important", "\\Noselect", "\\NonExistent"];
            if !marks.iter().any(|m| skip.iter().any(|s| m.eq_ignore_ascii_case(s))) {
                let name = if name.eq_ignore_ascii_case("INBOX") { "INBOX".into() } else { name };
                found.push((name, sep.text().unwrap_or_default(), marks));
            }
        }
        if found.is_empty() {
            return Err(Error::BadAnswer("the server lists no folders".into()));
        }
        if !together && (states || ids) {
            let all: Vec<String> = found.iter().map(|f| format!("STATUS {} ({items})", quoted(&f.0))).collect();
            let (answers, ends) = s.conn.run_all(&all).await;
            for e in ends {
                // One folder that cannot be opened is no reason to give up on the rest.
                if !matches!(e, Err(Error::NotFound | Error::Refused(_))) {
                    e?;
                }
            }
            o.data.extend(answers.data);
        }
        let mut status: HashMap<String, (State, Option<String>)> = HashMap::new();
        let mut bad_ids = false;
        for l in o.named("STATUS") {
            let [name, Value::List(v), ..] = l else { continue };
            let n = |k: &str| message::field(v, k).and_then(Value::number).unwrap_or(0);
            let st = State {
                validity: n("UIDVALIDITY") as u32,
                next: n("UIDNEXT") as u32,
                modseq: n("HIGHESTMODSEQ"),
                count: n("MESSAGES") as u32,
                unseen: n("UNSEEN") as u32,
            };
            let id = message::field(v, "MAILBOXID").and_then(|v| v.list()?.first()?.text()).filter(|i| is_object_id(i));
            bad_ids |= ids && id.is_none();
            let name = name.text().unwrap_or_default();
            let name = if name.eq_ignore_ascii_case("INBOX") { "INBOX".into() } else { name };
            status.insert(name, (st, id));
        }
        if bad_ids {
            // Cyrus 3.8 sends random bytes here, others each time. Names do as well.
            self.memory.lock().bad_ids = true;
            return Box::pin(self.survey(s, states)).await;
        }
        let labels = well_known(&found);
        let mut out = vec![];
        for (name, sep, _) in found {
            let st = status.remove(&name);
            if states && st.is_none() {
                continue; // It cannot be opened.
            }
            let (st, id) = st.unwrap_or_default();
            let key = id.unwrap_or_else(|| name.clone());
            let label = labels.get(&name).map_or_else(|| format!("folder:{key}"), |l| l.to_string());
            let plain = decode_name(&name);
            let title = if sep.is_empty() { plain } else { plain.replace(&sep, "/") };
            let title = title.strip_prefix("INBOX/").map_or(title.clone(), str::to_string);
            out.push((Folder { name, title, key, label }, st));
        }
        // What people look at first comes first.
        let rank = |f: &Folder| {
            ["INBOX", SENT, DRAFT].iter().position(|l| f.label == *l).unwrap_or(match f.label.as_str() {
                "SPAM" | "TRASH" => 9,
                _ => 5,
            })
        };
        out.sort_by_key(|(f, _)| rank(f));
        self.memory.lock().folders = Some(Arc::new(out.iter().map(|f| f.0.clone()).collect()));
        Ok(out)
    }
    async fn folders(&self, s: &mut Slot) -> Result<Arc<Vec<Folder>>> {
        let known = self.memory.lock().folders.clone();
        match known {
            Some(f) => Ok(f),
            None => Ok(Arc::new(self.survey(s, false).await?.into_iter().map(|f| f.0).collect())),
        }
    }
    async fn folder(&self, s: &mut Slot, wanted: impl Fn(&Folder) -> bool) -> Result<Option<Folder>> {
        if let Some(f) = self.folders(s).await?.iter().find(|f| wanted(f)) {
            return Ok(Some(f.clone()));
        }
        // It may be new.
        Ok(self.survey(s, false).await?.into_iter().map(|f| f.0).find(|f| wanted(f)))
    }

    /// Opens a folder. `fresh` insists on the newest state even if it is open already.
    async fn open(&self, s: &mut Slot, f: &Folder, write: bool, fresh: bool) -> Result<()> {
        if !fresh && s.selected.as_ref().is_some_and(|x| x.key == f.key && (x.writable || !write)) {
            return Ok(());
        }
        s.selected = None;
        let how = if write { "SELECT" } else { "EXAMINE" };
        let o = s.conn.run(&format!("{how} {}", quoted(&f.name))).await;
        if matches!(o.end, Err(Error::Server(500))) {
            // Most servers give no code for a folder that is gone.
            self.memory.lock().folders = None;
        }
        let o = o.ok()?;
        let n = |c: &str| o.code(c).and_then(|v| v.first()?.number()).unwrap_or(0);
        let list = |v: Option<&[Value]>| -> Vec<String> {
            v.and_then(|v| v.first()?.list()).into_iter().flatten().filter_map(Value::text).collect()
        };
        let known = list(o.named("FLAGS").next());
        let permanent = list(o.code("PERMANENTFLAGS"));
        let count = o.data.iter().find(|d| d.get(1).is_some_and(|x| x.is("EXISTS"))).and_then(|d| d[0].number()).unwrap_or(0);
        let keywords: Vec<String> = known.into_iter().chain(permanent.iter().cloned()).filter(|k| !is_noise(k)).collect();
        self.memory.lock().keywords.extend(keywords.iter().cloned());
        s.selected = Some(Selected {
            key: f.key.clone(),
            validity: n("UIDVALIDITY") as u32,
            next: n("UIDNEXT") as u32,
            modseq: n("HIGHESTMODSEQ"),
            count: count as u32,
            writable: write,
            new_keywords: permanent.iter().any(|k| k == "\\*"),
            keywords,
            at: Instant::now(),
        });
        Ok(())
    }
    /// Opens the folder a message ID points to, for reading. Returns the folder.
    async fn open_by_key(&self, s: &mut Slot, key: &str, validity: u32, fresh: bool) -> Result<Folder> {
        let f = self.folder(s, |f| f.key == key).await?.ok_or(Error::NotFound)?;
        self.open(s, &f, false, fresh).await?;
        if !fresh && s.selected.as_ref().is_none_or(|x| x.validity != validity) {
            // This connection may have had the folder open since before it was numbered anew.
            self.open(s, &f, false, true).await?;
        }
        // Numbers of an earlier generation mean other messages now.
        if s.selected.as_ref().is_none_or(|x| x.validity != validity) { Err(Error::NotFound) } else { Ok(f) }
    }
    async fn search(&self, s: &mut Slot, message_id: &str) -> Result<Vec<u32>> {
        let id = message_id.trim_matches(['<', '>']);
        Ok(numbers(&s.conn.run(&format!("UID SEARCH HEADER Message-ID {}", quoted(id))).await.ok()?))
    }
    /// The messages in the open folder with this permanent ID, oldest first.
    async fn find(&self, s: &mut Slot, message_id: &str) -> Result<Vec<u32>> {
        let id = message_id.trim_matches(['<', '>']);
        let l = self.search(s, id).await?;
        let count = s.selected.as_ref().map_or(0, |x| x.count);
        if !l.is_empty() || count == 0 {
            return Ok(l);
        }
        // Some servers search an index that is behind. The newest messages are quick to look at.
        let from = count.saturating_sub(30).max(1);
        let o = s.conn.run(&format!("FETCH {from}:* (UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")).await.ok()?;
        let found = o.named("FETCH").filter_map(|l| l.first()?.list()).filter_map(|l| {
            let raw = String::from_utf8_lossy(message::body(l)?).into_owned();
            let is = raw.split_once(':')?.1.trim().trim_matches(['<', '>']) == id;
            message::field(l, "UID")?.number().filter(|_| is).map(|u| u as u32)
        });
        Ok(found.collect())
    }
}

/// The answer to a search, in either of its two forms.
fn numbers(o: &Outcome) -> Vec<u32> {
    let mut l: Vec<u32> = o.named("SEARCH").flatten().filter_map(|v| v.number().map(|n| n as u32)).collect();
    for e in o.named("ESEARCH") {
        if let Some(n) = e.iter().position(|v| v.is("ALL")).and_then(|n| e.get(n + 1)?.text()) {
            l.extend(wire::Uids::parse(&n).iter().flat_map(wire::Uids::iter));
        }
    }
    l.sort_unstable();
    l.dedup();
    l
}

fn well_known(found: &[(String, String, Vec<String>)]) -> HashMap<String, &'static str> {
    let mut out: HashMap<String, &'static str> = HashMap::from([("INBOX".to_string(), "INBOX")]);
    for (label, mark, names) in WELL_KNOWN {
        let marked = found.iter().find(|f| f.2.iter().any(|m| m.eq_ignore_ascii_case(mark)));
        let named = || {
            names.iter().find_map(|n| {
                found.iter().find(|(name, sep, _)| {
                    let plain = decode_name(name).to_lowercase();
                    let plain = if sep.is_empty() { &plain } else { plain.strip_prefix(&format!("inbox{sep}")).unwrap_or(&plain) };
                    plain == *n
                })
            })
        };
        if let Some(f) = marked.or_else(named) {
            out.entry(f.0.clone()).or_insert(label);
        }
    }
    out
}

fn labels(folders: &[Folder], keywords: &BTreeSet<String>) -> Vec<Label> {
    let mut l: Vec<Label> = folders.iter().map(|f| Label { id: f.label.clone(), name: f.title.clone() }).collect();
    // Archive is created the first time something goes there.
    for id in ["INBOX", SENT, DRAFT, ARCHIVE, "SPAM", "TRASH", STARRED] {
        if !l.iter().any(|x| x.id == id) {
            l.push(Label { id: id.into(), name: id.into() });
        }
    }
    l.extend(keywords.iter().map(|k| Label { id: format!("{CATEGORY}{k}"), name: k.clone() }));
    l
}

fn lane(p: Priority) -> Lane {
    match p {
        Priority::Send | Priority::Urgent => Lane::Urgent,
        Priority::Recent => Lane::Recent,
        Priority::Background => Lane::Headers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_recognized_with_and_without_marks() {
        let f = |n: &str, m: &[&str]| (n.to_string(), "/".to_string(), m.iter().map(|m| m.to_string()).collect::<Vec<_>>());
        // As iCloud lists them.
        let l = [
            f("INBOX", &[]),
            f("Sent Messages", &[]),
            f("Deleted Messages", &[]),
            f("Junk", &[]),
            f("Archive", &[]),
            f("Drafts", &[]),
            f("Work/Archive", &[]),
        ];
        let w = well_known(&l);
        assert_eq!(
            (w["Sent Messages"], w["Deleted Messages"], w["Junk"], w["Archive"], w["Drafts"]),
            (SENT, "TRASH", "SPAM", ARCHIVE, DRAFT)
        );
        assert_eq!(w.len(), 6);
        // A mark wins over a name.
        let w = well_known(&[f("Sent", &[]), f("Out", &["\\Sent"]), f("INBOX/Trash", &[])]);
        assert_eq!((w.get("Sent"), w["Out"], w["INBOX/Trash"]), (None, SENT, "TRASH"));
    }

    #[test]
    fn ids_say_where_a_message_is() {
        assert_eq!(read_id(&make_id(5, 7, "A.b/c")), Ok((5, 7, "A.b/c")));
        for bad in ["", "5", "5.7", "x.7.a", "4294967296.1.a"] {
            assert_eq!(read_id(bad), Err(Error::NotFound));
        }
    }
}
