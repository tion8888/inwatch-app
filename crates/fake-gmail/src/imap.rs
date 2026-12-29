//! The same generated mailbox at an ordinary mail service: IMAP for reading and SMTP for sending.
//!
//! What the service offers can be chosen, because real ones differ a lot. The `Label_` labels are keywords
//! here, and every message is in one folder, see [`Mailbox::folder_of`].
use super::{mime::Part, *};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

/// What a service says it can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offers {
    pub condstore: bool,
    pub qresync: bool,
    pub objectid: bool,
    pub uidplus: bool,
    pub moves: bool,
    /// It can move messages but does not say so, like iCloud.
    pub moves_quietly: bool,
    pub esearch: bool,
    pub list_status: bool,
    pub marks_folders: bool,
    pub preview: bool,
    /// Sent mail appears in Sent without the program's help.
    pub files_sent: bool,
    /// It works on several commands at once, like Dovecot, and says at the end that all are done.
    pub side_by_side: bool,
}
impl Offers {
    /// As iCloud's servers describe themselves.
    pub const ICLOUD: Offers = Offers {
        condstore: true,
        qresync: true,
        objectid: false,
        uidplus: true,
        moves: false,
        moves_quietly: true,
        esearch: true,
        list_status: true,
        marks_folders: false,
        preview: false,
        files_sent: false,
        side_by_side: false,
    };
    pub const FASTMAIL: Offers = Offers { objectid: true, moves: true, marks_folders: true, preview: true, ..Offers::ICLOUD };
    /// Knows what changed, but not what is gone.
    pub const MIDDLING: Offers =
        Offers { qresync: false, moves: true, marks_folders: true, list_status: false, side_by_side: true, ..Offers::ICLOUD };
    /// Nothing beyond the standard of 1996.
    pub const PLAIN: Offers = Offers {
        condstore: false,
        qresync: false,
        objectid: false,
        uidplus: false,
        moves: false,
        moves_quietly: false,
        esearch: false,
        list_status: false,
        marks_folders: false,
        preview: false,
        files_sent: false,
        side_by_side: false,
    };
    fn text(&self) -> String {
        let all = [
            (self.condstore, "CONDSTORE"),
            (self.qresync, "ENABLE QRESYNC"),
            (self.objectid, "OBJECTID"),
            (self.uidplus, "UIDPLUS"),
            (self.moves, "MOVE"),
            (self.esearch, "ESEARCH"),
            (self.list_status, "LIST-EXTENDED LIST-STATUS"),
            (self.marks_folders, "SPECIAL-USE"),
            (self.preview, "PREVIEW"),
        ];
        all.iter().filter(|a| a.0).fold("IMAP4rev1 IDLE UNSELECT".into(), |s, a| format!("{s} {}", a.1))
    }
}

pub struct State {
    pub offers: Offers,
    uids: HashMap<u64, u32>,
    next: u32,
    /// The number each folder promises to stay under until something arrives.
    tops: HashMap<String, u32>,
    modseqs: HashMap<u64, u64>,
    folder_seq: HashMap<String, u64>,
    /// Numbers and messages in each folder.
    pub contents: BTreeMap<String, BTreeMap<u32, u64>>,
    /// Folder, number and when it went.
    gone: BTreeMap<u64, (String, u32)>,
    /// Nothing is known about what went before this.
    oldest: u64,
    validity: HashMap<String, u32>,
    /// Messages that were not generated.
    own: HashMap<u64, String>,
    /// Copied to another folder, but still in this one too. True once marked for removal.
    copied: HashMap<(String, u32), bool>,
    /// The most connections at once. 0 means no limit.
    pub most: usize,
    pub open: usize,
    /// The only name that may sign in for reading, where that matters.
    pub name: Option<String>,
    /// Like Cyrus 3.8, it calls folders something else each time.
    pub odd_ids: bool,
}
impl State {
    pub fn forget(&mut self, now: u64) {
        self.oldest = now;
        self.gone.clear();
    }
}

const FOLDERS: [(&str, &str, &str); 6] = [
    ("INBOX", "INBOX", ""),
    ("SENT", "Sent Messages", "\\Sent"),
    ("DRAFT", "Drafts", "\\Drafts"),
    ("TRASH", "Deleted Messages", "\\Trash"),
    ("SPAM", "Junk", "\\Junk"),
    ("ARCHIVE", "Archive", "\\Archive"),
];

impl Mailbox {
    fn wire_name(&self, label: &str) -> String {
        match FOLDERS.iter().find(|f| f.0 == label) {
            Some(f) => f.1.into(),
            None => format!("Projects/{}", self.user_labels.get(label).map_or(label, String::as_str)),
        }
    }
    fn imap_folders(&self) -> Vec<String> {
        self.imap.as_ref().map(|s| s.contents.keys().cloned().collect()).unwrap_or_default()
    }
    fn imap_folder(&self, name: &str) -> Option<String> {
        self.imap_folders().into_iter().find(|f| self.wire_name(f) == name)
    }
    fn key_of(&self, label: &str) -> String {
        if self.imap.as_ref().is_some_and(|s| s.offers.objectid && !s.odd_ids) { format!("F{label}") } else { self.wire_name(label) }
    }
    fn uid_of(&self, i: u64) -> u32 {
        self.imap.as_ref().and_then(|s| s.uids.get(&i)).copied().unwrap_or(i as u32 + 1)
    }
    pub(super) fn imap_id(&self, i: u64) -> Option<String> {
        let s = self.imap.as_ref()?;
        let f = self.folder_of(i);
        Some(format!("{}.{}.{}", self.uid_of(i), s.validity.get(&f).unwrap_or(&7), self.key_of(&f)))
    }
    pub(super) fn imap_labels(&self, i: u64) -> BTreeSet<String> {
        let l = self.labels_of(i);
        let mut v: BTreeSet<String> = l.iter().filter(|l| *l == "UNREAD" || *l == "STARRED").cloned().collect();
        v.extend(l.iter().filter(|l| l.starts_with("Label_")).map(|l| format!("category:{l}")));
        let f = self.folder_of(i);
        v.insert(if f.starts_with("Folder_") { format!("folder:{}", self.key_of(&f)) } else { f });
        v
    }
    /// A search as people make it, with everything given in one line. Nothing if it is not understood.
    fn imap_search(&self, f: &str, args: &[String]) -> Option<Vec<u32>> {
        let mut tests: Vec<Box<dyn Fn(u64) -> bool>> = vec![];
        let mut a = args.iter().map(String::as_str);
        while let Some(word) = a.next() {
            tests.push(match word {
                "CHARSET" => {
                    assert_eq!(a.next(), Some("UTF-8"));
                    continue;
                }
                "UNSEEN" => Box::new(|i| self.labels_of(i).contains("UNREAD")),
                "FLAGGED" => Box::new(|i| self.labels_of(i).contains("STARRED")),
                "KEYWORD" => {
                    let k = a.next()?;
                    Box::new(move |i| self.labels_of(i).contains(k))
                }
                "SINCE" | "BEFORE" => {
                    let l: Vec<&str> = a.next()?.split('-').collect();
                    let [d, m, y] = l[..] else { return None };
                    let limit = format!("{y}-{:02}-{:0>2}", MONTHS.iter().position(|x| *x == m)? + 1, d);
                    let since = word == "SINCE";
                    let of = |i| self.message(i, false)["internalDate"].as_str().unwrap().parse::<u64>().unwrap();
                    Box::new(move |i| (graph::rfc3339(of(i) / 1000)[..10] >= *limit) == since)
                }
                "HEADER" => {
                    assert_eq!((a.next(), a.next()), (Some("Content-Type"), Some("multipart/mixed")));
                    Box::new(|i| !self.files_of(i).is_empty())
                }
                "TEXT" | "FROM" => {
                    let v = a.next()?;
                    assert!(!args.iter().any(|a| !a.is_ascii()) || args[0] == "CHARSET", "this needs a character set");
                    let q = if word == "FROM" { format!("from:(\"{v}\")") } else { format!("\"{v}\"") };
                    Box::new(move |i| self.answers(i, &q))
                }
                "OR" => {
                    let l: Vec<&str> = a.by_ref().take(4).collect();
                    let ["TO", v, "CC", w] = l[..] else { return None };
                    assert_eq!(v, w);
                    let q = format!("to:(\"{v}\")");
                    Box::new(move |i| self.answers(i, &q))
                }
                _ => return None,
            });
        }
        let c = &self.imap.as_ref().unwrap().contents[f];
        Some(c.iter().filter(|(_, i)| tests.iter().all(|t| t(**i))).map(|x| *x.0).collect())
    }
    /// A message that a test wrote is handed out exactly like that.
    pub(super) fn keep_raw(&mut self, i: u64, raw: &str) {
        if let Some(s) = &mut self.imap {
            s.own.insert(i, raw.into());
        }
    }
    pub(super) fn imap_drafts(&self) -> Vec<u64> {
        self.imap.as_ref().and_then(|s| s.contents.get("DRAFT")).map(|c| c.values().copied().collect()).unwrap_or_default()
    }
    /// The permanent IDs of what InWatch put into Sent.
    pub fn filed(&self) -> Vec<String> {
        let s = self.imap.as_ref().unwrap();
        s.contents["SENT"].values().filter_map(|i| s.own.get(i)).map(|r| graph::own_id(r)).collect()
    }
    /// Another program numbers a folder anew, which makes every number InWatch knows meaningless.
    pub fn renumber(&mut self, label: &str) {
        self.history_id += 1;
        let s = self.imap.as_mut().unwrap();
        *s.validity.entry(label.into()).or_insert(7) += 1;
        s.folder_seq.insert(label.into(), self.history_id);
    }
    pub(super) fn imap_log(&mut self, kind: &str, i: u64, from: Option<String>) {
        let (now, seq, old) = (self.folder_of(i), self.history_id, self.uid_of(i));
        let s = self.imap.as_mut().unwrap();
        let arrives = kind == "messagesAdded";
        let leaves = kind == "messagesDeleted" || from.as_ref().is_some_and(|f| *f != now);
        if leaves {
            let f = from.unwrap_or_else(|| now.clone());
            // A copy leaves the first one where it is.
            if !s.copied.contains_key(&(f.clone(), old)) {
                s.contents.entry(f.clone()).or_default().remove(&old);
                s.gone.insert(seq, (f.clone(), old));
            }
            s.folder_seq.insert(f, seq);
        }
        if kind == "messagesDeleted" {
            return;
        }
        if arrives || leaves {
            s.uids.insert(i, s.next);
            s.contents.entry(now.clone()).or_default().insert(s.next, i);
            s.next += 1;
            s.tops.insert(now.clone(), s.next);
        }
        s.modseqs.insert(i, seq);
        s.folder_seq.insert(now, seq);
    }
    fn imap_append(&mut self, folder: &str, raw: String, flags: &str) -> u32 {
        let i = self.total;
        self.total += 1;
        let mut l = BTreeSet::from([folder.to_string()]);
        l.extend((!flags.contains("\\Seen")).then(|| "UNREAD".to_string()));
        self.labels.insert(i, l);
        self.imap.as_mut().unwrap().own.insert(i, raw);
        self.log("messagesAdded", i, None, None);
        self.uid_of(i)
    }
    /// The whole message as it would travel.
    pub fn raw_of(&self, i: u64) -> String {
        self.raw(i, true)
    }
    fn raw(&self, i: u64, full: bool) -> String {
        if let Some(r) = self.imap.as_ref().and_then(|s| s.own.get(&i)) {
            return r.clone();
        }
        let v = self.message(i, full);
        let mut out = String::new();
        for h in v["payload"]["headers"].as_array().unwrap() {
            let (n, x) = (h["name"].as_str().unwrap(), h["value"].as_str().unwrap());
            if !x.is_empty() && !n.eq_ignore_ascii_case("references") {
                let x = if x.is_ascii() || n != "Subject" {
                    x.to_string()
                } else {
                    format!("=?utf-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(x))
                };
                out += &format!("{n}: {x}\r\n");
            }
        }
        let root = index_of(v["threadId"].as_str().unwrap()).filter(|r| *r != i);
        if let Some(r) = root {
            let v = self.message(r, false);
            let id =
                v["payload"]["headers"].as_array().unwrap().iter().find(|h| h["name"] == "Message-ID").and_then(|h| h["value"].as_str());
            out += &format!("References: {}\r\n", id.unwrap_or(""));
        }
        out += "MIME-Version: 1.0\r\n";
        if full {
            self.write_part(i, &v["payload"], &mut out, 0);
        } else {
            out += "\r\n";
        }
        out
    }
    fn write_part(&self, i: u64, p: &Value, out: &mut String, depth: usize) {
        let mime = p["mimeType"].as_str().unwrap();
        if let Some(l) = p["parts"].as_array() {
            *out += &format!("Content-Type: {mime}; boundary=\"=_b{depth}\"\r\n\r\n");
            for x in l {
                *out += &format!("--=_b{depth}\r\n");
                self.write_part(i, x, out, depth + 1);
                *out += "\r\n";
            }
            *out += &format!("--=_b{depth}--\r\n");
            return;
        }
        let name = p["filename"].as_str().unwrap_or("");
        let data = p["body"]["data"].as_str().map_or_else(|| attachment_bytes(i), |d| B64.decode(d).unwrap());
        if name.is_empty() {
            *out += &format!("Content-Type: {mime}; charset=\"UTF-8\"\r\n");
        } else {
            *out += &format!("Content-Type: {mime}\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n");
        }
        *out += "Content-Transfer-Encoding: base64\r\n\r\n";
        let b = base64::engine::general_purpose::STANDARD.encode(data);
        for (n, l) in b.as_bytes().chunks(76).enumerate() {
            *out += if n > 0 { "\r\n" } else { "" };
            *out += std::str::from_utf8(l).unwrap();
        }
    }
    fn imap_flags(&self, i: u64, folder: &str, uid: u32) -> String {
        let l = self.labels_of(i);
        let mut f: Vec<String> = l.iter().filter(|l| l.starts_with("Label_")).cloned().collect();
        f.extend((!l.contains("UNREAD")).then(|| "\\Seen".into()));
        f.extend(l.contains("STARRED").then(|| "\\Flagged".into()));
        f.extend(l.contains("DRAFT").then(|| "\\Draft".into()));
        // What other programs leave behind means nothing to people.
        f.extend(i.is_multiple_of(5).then(|| "$MDNSent".into()));
        let copied = self.imap.as_ref().unwrap().copied.get(&(folder.into(), uid));
        f.extend((l.contains("DELETED") || copied == Some(&true)).then(|| "\\Deleted".into()));
        format!("({})", f.join(" "))
    }
    fn top(&self, f: &str) -> u32 {
        self.imap.as_ref().unwrap().tops.get(f).copied().unwrap_or(1)
    }
    fn status(&self, f: &str) -> (u32, u64, usize) {
        let s = self.imap.as_ref().unwrap();
        (*s.validity.get(f).unwrap_or(&7), *s.folder_seq.get(f).unwrap_or(&1), s.contents.get(f).map_or(0, BTreeMap::len))
    }
}

/// What happens to a connection after a command.
enum Then {
    Go,
    /// Say nothing more, and act as if nothing had arrived.
    Hang,
    Cut,
}

struct Session {
    state: Shared,
    sender: bool,
    token: u64,
    signed_in: bool,
    folder: Option<String>,
    writable: bool,
    /// Messages that arrived later are announced first and can be fetched only after that.
    before: u32,
    count: usize,
}

fn no(code: &str) -> String {
    format!("NO [{code}] it did not work\r\n")
}
/// Splits a command into words, keeping quoted and bracketed ones whole.
fn is_password(s: &str) -> bool {
    s.starts_with("refresh-") || s == "app-password"
}
fn words(s: &str) -> Vec<String> {
    let (mut out, mut w, mut depth, mut quoted) = (vec![], String::new(), 0, false);
    for c in s.chars() {
        match c {
            '"' if depth == 0 => {
                quoted = !quoted;
                continue;
            }
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            ' ' if !quoted && depth == 0 => {
                out.push(std::mem::take(&mut w));
                continue;
            }
            _ => {}
        }
        w.push(c);
    }
    out.push(w);
    out
}
fn ranges(s: &str, last: u32) -> Vec<(u32, u32)> {
    let n = |x: &str| if x == "*" { last } else { x.parse().unwrap() };
    let one = |p: &str| {
        let (a, b) = p.split_once(':').unwrap_or((p, p));
        (n(a).min(n(b)), n(a).max(n(b)))
    };
    s.split(',').map(one).collect()
}
fn compact(l: &[u32]) -> String {
    let mut out: Vec<(u32, u32)> = vec![];
    for u in l {
        match out.last_mut() {
            Some(x) if x.1 + 1 == *u => x.1 = *u,
            _ => out.push((*u, *u)),
        }
    }
    let out: Vec<String> = out.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}:{b}") }).collect();
    out.join(",")
}
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
fn date(ms: u64) -> String {
    let t = graph::rfc3339(ms / 1000);
    let m = MONTHS[t[5..7].parse::<usize>().unwrap() - 1];
    format!("\"{}-{m}-{} {} +0000\"", &t[8..10], &t[..4], &t[11..19])
}

impl Session {
    /// Answers one command. Everything it says goes into `out`.
    fn answer(&mut self, tag: &str, line: &str, data: Option<Vec<u8>>, out: &mut String) -> Then {
        let state = self.state.clone();
        let mut guard = state.lock().unwrap();
        let m = &mut *guard;
        let w = words(line);
        let verb = w[0].to_ascii_uppercase();
        let end = |out: &mut String, s: &str| *out += &format!("{tag} {s}");
        let gone = m.faults.revoked || (self.sender && m.faults.send_revoked) || self.token != m.token;
        if self.signed_in && gone {
            *out += "* BYE signed out\r\n";
            return Then::Cut;
        }
        if m.faults.hang_all || (m.faults.hang_reading && !self.sender && self.signed_in) {
            return Then::Hang;
        }
        if m.faults.outage.is_some() {
            end(out, &no("UNAVAILABLE"));
            return Then::Go;
        }
        match verb.as_str() {
            "CAPABILITY" => {
                let more = if self.signed_in { m.imap.as_ref().unwrap().offers.text() } else { "IMAP4rev1 SASL-IR AUTH=PLAIN".into() };
                *out += &format!("* CAPABILITY {more}\r\n");
                end(out, "OK done\r\n");
                return Then::Go;
            }
            "AUTHENTICATE" => {
                let b = base64::engine::general_purpose::STANDARD.decode(&w[2]).unwrap();
                let secret = String::from_utf8(b).unwrap();
                let password = secret.rsplit('\0').next().unwrap();
                let name = secret.split('\0').nth(1);
                let wrong_name = m.imap.as_ref().unwrap().name.as_deref().is_some_and(|n| Some(n) != name);
                self.sender = password == "refresh-2";
                self.token = m.token;
                *m.requests.entry("sign in").or_default() += 1;
                if m.faults.revoked || (self.sender && m.faults.send_revoked) || !is_password(password) || wrong_name {
                    end(out, "NO [AUTHENTICATIONFAILED] Wrong password\r\n");
                } else {
                    self.signed_in = true;
                    end(out, "OK welcome\r\n"); // Says nothing about what it offers now, like iCloud.
                }
                return Then::Go;
            }
            _ if !self.signed_in => {
                end(out, "BAD sign in first\r\n");
                return Then::Go;
            }
            "ENABLE" => {
                end(out, "OK done\r\n"); // iCloud leaves out the confirmation.
                return Then::Go;
            }
            "NOOP" => {
                self.announce(m, out);
                end(out, "OK done\r\n");
                return Then::Go;
            }
            _ => {}
        }
        let fate = if self.sender && ["APPEND", "UID"].contains(&verb.as_str()) { m.fate() } else { Fate::Fine };
        match fate {
            Fate::Lost => return Then::Cut,
            Fate::Failed => {
                end(out, &no("UNAVAILABLE"));
                return Then::Go;
            }
            Fate::SlowDown => {
                end(out, &no("LIMIT"));
                return Then::Go;
            }
            _ => {}
        }
        let mut said = String::new();
        let then = self.act(m, &verb, &w, data, &mut said, tag);
        match fate {
            Fate::AnswerLost => return Then::Cut,
            Fate::FailedAfter => {
                end(out, &no("SERVERBUG"));
                return Then::Go;
            }
            _ => *out += &said,
        }
        then
    }
    fn announce(&mut self, m: &Mailbox, out: &mut String) {
        if let Some(f) = &self.folder {
            let n = m.status(f).2;
            if n != self.count {
                *out += &format!("* {n} EXISTS\r\n");
            }
            self.count = n;
            self.before = m.imap.as_ref().unwrap().next;
        }
    }

    #[allow(clippy::too_many_lines)]
    fn act(&mut self, m: &mut Mailbox, verb: &str, w: &[String], data: Option<Vec<u8>>, out: &mut String, tag: &str) -> Then {
        let offers = m.imap.as_ref().unwrap().offers;
        let done = |out: &mut String, s: &str| *out += &format!("{tag} {s}");
        // `UID FETCH 1:5 (...)` becomes FETCH with these arguments.
        let (verb, args, by_uid) =
            if verb == "UID" { (w[1].to_ascii_uppercase(), &w[2..], true) } else { (verb.to_string(), &w[1..], false) };
        let item = |out: &mut String, m: &Mailbox, f: &str, wanted: &str| {
            let (v, seq, n) = m.status(f);
            let mut s = format!("UIDVALIDITY {v} UIDNEXT {} MESSAGES {n}", m.top(f));
            if wanted.contains("HIGHESTMODSEQ") {
                s += &format!(" HIGHESTMODSEQ {seq}");
            }
            if wanted.contains("MAILBOXID") {
                let now = || std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
                let id = if m.imap.as_ref().unwrap().odd_ids { format!("\u{1}\u{7f}{}V", now()) } else { m.key_of(f) };
                s += &format!(" MAILBOXID ({id})");
            }
            if wanted.contains("UNSEEN") {
                let c = &m.imap.as_ref().unwrap().contents[f];
                s += &format!(" UNSEEN {}", c.values().filter(|i| m.labels_of(**i).contains("UNREAD")).count());
            }
            *out += &format!("* STATUS \"{}\" ({s})\r\n", m.wire_name(f));
        };
        match verb.as_str() {
            "LIST" => {
                if !m.charge("folders", 5) {
                    done(out, &no("LIMIT"));
                    return Then::Go;
                }
                *out += "* LIST (\\Noselect \\HasChildren) \"/\" \"Projects\"\r\n";
                for f in m.imap_folders() {
                    let mark = FOLDERS.iter().find(|x| x.0 == f).map_or("", |x| x.2);
                    let mark = if offers.marks_folders { mark } else { "" };
                    *out += &format!("* LIST (\\HasNoChildren {mark}) \"/\" \"{}\"\r\n", m.wire_name(&f));
                    if let Some(wanted) = args.last().filter(|a| a.contains("STATUS")) {
                        assert!(offers.list_status, "asked for something the service does not offer");
                        item(out, m, &f, wanted);
                    }
                }
                done(out, "OK done\r\n");
            }
            "STATUS" => {
                let Some(f) = m.imap_folder(&args[0]) else {
                    done(out, &no("NONEXISTENT"));
                    return Then::Go;
                };
                item(out, m, &f, &args[1]);
                done(out, "OK done\r\n");
            }
            "CREATE" => {
                if !(m.may_change || m.may_send) {
                    m.writes.push("CREATE".into());
                }
                let label = FOLDERS.iter().find(|f| f.1 == args[0] || f.1.starts_with(&args[0])).map(|f| f.0);
                m.imap.as_mut().unwrap().contents.entry(label.unwrap_or(&args[0]).into()).or_default();
                done(out, "OK done\r\n");
            }
            "SELECT" | "EXAMINE" => {
                *m.requests.entry("open").or_default() += 1;
                let Some(f) = m.imap_folder(&args[0]) else {
                    self.folder = None;
                    done(out, "NO no such folder\r\n");
                    return Then::Go;
                };
                if m.faults.hang_label.as_ref() == Some(&f) {
                    return Then::Hang;
                }
                self.writable = verb == "SELECT";
                if self.writable && !(m.may_change || m.may_send) {
                    m.writes.push(format!("SELECT {f}"));
                }
                let (v, seq, n) = m.status(&f);
                let keywords: Vec<&String> = m.user_labels.keys().filter(|l| l.starts_with("Label_")).collect();
                let keywords = keywords.iter().fold(String::new(), |s, k| format!("{s} {k}"));
                *out += &format!("* FLAGS (\\Seen \\Flagged \\Deleted \\Draft \\Answered $MDNSent{keywords})\r\n");
                *out += "* OK [PERMANENTFLAGS (\\Seen \\Flagged \\Deleted \\*)] ok\r\n";
                *out += &format!("* {n} EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY {v}] ok\r\n");
                *out += &format!("* OK [UIDNEXT {}] ok\r\n", m.top(&f));
                if offers.condstore {
                    *out += &format!("* OK [HIGHESTMODSEQ {seq}] ok\r\n");
                }
                self.folder = Some(f);
                (self.count, self.before) = (n, m.imap.as_ref().unwrap().next);
                done(out, "OK done\r\n");
            }
            "UNSELECT" | "CLOSE" => {
                assert!(verb == "UNSELECT" || !self.writable, "CLOSE would erase messages");
                self.folder = None;
                done(out, "OK done\r\n");
            }
            "APPEND" => {
                if !m.charge("drafts.create", 10) {
                    done(out, &no("LIMIT"));
                    return Then::Go;
                }
                if !m.may_send {
                    m.writes.push("APPEND".into());
                }
                let Some(f) = m.imap_folder(&args[0]) else {
                    done(out, &no("TRYCREATE"));
                    return Then::Go;
                };
                let raw = String::from_utf8(data.unwrap()).unwrap();
                let uid = m.imap_append(&f, raw, &args[1]);
                let code = if offers.uidplus { format!("[APPENDUID {} {uid}] ", m.status(&f).0) } else { String::new() };
                done(out, &format!("OK {code}done\r\n"));
            }
            _ => {
                let Some(f) = self.folder.clone() else {
                    done(out, "BAD open a folder first\r\n");
                    return Then::Go;
                };
                return self.inside(m, &verb, args, by_uid, &f, out, tag);
            }
        }
        Then::Go
    }

    /// Commands about the open folder.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn inside(&mut self, m: &mut Mailbox, verb: &str, args: &[String], by_uid: bool, f: &str, out: &mut String, tag: &str) -> Then {
        let offers = m.imap.as_ref().unwrap().offers;
        let done = |out: &mut String, s: &str| *out += &format!("{tag} {s}");
        let last = m.imap.as_ref().unwrap().contents[f].keys().next_back().copied().unwrap_or(0);
        let inside = |m: &Mailbox, set: &str, before: u32| -> Vec<(u32, u64)> {
            let c = &m.imap.as_ref().unwrap().contents[f];
            ranges(set, last)
                .into_iter()
                .flat_map(|(a, b)| c.range(a..=b).map(|(u, i)| (*u, *i)).collect::<Vec<_>>())
                .filter(|x| x.0 < before)
                .collect()
        };
        let hidden = |m: &Mailbox, f: &str| m.faults.hide_sent && f == "SENT";
        match verb {
            "SEARCH" => {
                if !m.charge(if args.iter().any(|a| a == "HEADER") { "header" } else { "list" }, 5) {
                    done(out, &no("LIMIT"));
                    return Then::Go;
                }
                let found: Vec<u32> = match args {
                    [h, _, id] if h == "HEADER" => {
                        let id = format!("<{id}>");
                        let c = &m.imap.as_ref().unwrap().contents[f];
                        let own = &m.imap.as_ref().unwrap().own;
                        let is =
                            |i: u64| own.get(&i).map_or_else(|| format!("<gen-{i}@example.com>"), |r| header_of(r, "Message-ID")) == id;
                        c.iter().filter(|(_, i)| is(**i) && !hidden(m, f)).map(|x| *x.0).collect()
                    }
                    [u, set] if u == "UID" => inside(m, set, u32::MAX).into_iter().map(|x| x.0).collect(),
                    [r, _, _] if r == "RETURN" => {
                        assert!(offers.esearch);
                        inside(m, "1:*", u32::MAX).into_iter().map(|x| x.0).collect()
                    }
                    [all] if all == "ALL" => inside(m, "1:*", u32::MAX).into_iter().map(|x| x.0).collect(),
                    _ => match m.imap_search(f, args) {
                        Some(l) => l,
                        None => {
                            done(out, "BAD unknown search\r\n");
                            return Then::Go;
                        }
                    },
                };
                self.announce(m, out);
                if args[0] == "RETURN" {
                    let all = if found.is_empty() { String::new() } else { format!(" ALL {}", compact(&found)) };
                    *out += &format!("* ESEARCH (TAG \"{tag}\") UID{all}\r\n");
                } else {
                    *out += &found.iter().fold("* SEARCH".to_string(), |s, u| format!("{s} {u}"));
                    *out += "\r\n";
                }
                done(out, "OK done\r\n");
            }
            "FETCH" => {
                let (items, changed) = (args[1].as_str(), args.get(2));
                let since: Option<u64> =
                    changed.map(|c| c.trim_start_matches("(CHANGEDSINCE ").split([' ', ')']).next().unwrap().parse().unwrap());
                let body = items.contains("BODY.PEEK[HEADER");
                let kind = match (since, items) {
                    (Some(_), _) => "history",
                    _ if items.contains("BODYSTRUCTURE") => "content",
                    _ if items.contains("INTERNALDATE") => "header",
                    _ => "list",
                };
                if !m.charge(kind, 5) {
                    done(out, &no("LIMIT"));
                    return Then::Go;
                }
                if items.contains("BODY[") {
                    m.writes.push("FETCH BODY[ marks as read".into());
                }
                if let Some(n) = since {
                    if !offers.condstore || (args[2].contains("VANISHED") && !offers.qresync) {
                        done(out, "BAD unknown\r\n");
                        return Then::Go;
                    }
                    if args[2].contains("VANISHED") {
                        let s = m.imap.as_ref().unwrap();
                        let mut l: Vec<u32> = s.gone.range(n + 1..).filter(|x| x.1.0 == f).map(|x| x.1.1).collect();
                        if n < s.oldest {
                            // It no longer knows, so it names everything that is not there.
                            l = (1..s.next).filter(|u| !s.contents[f].contains_key(u)).collect();
                        }
                        l.sort_unstable();
                        if !l.is_empty() {
                            *out += &format!("* VANISHED (EARLIER) {}\r\n", compact(&l));
                        }
                    }
                }
                let mut l = if by_uid { inside(m, &args[0], self.before) } else { inside(m, "1:*", self.before) };
                if !by_uid {
                    let (a, b) = ranges(&args[0], l.len() as u32)[0];
                    l = l[(a as usize - 1).min(l.len())..(b as usize).min(l.len())].to_vec();
                }
                if hidden(m, f) && items.contains("MESSAGE-ID") {
                    l.clear();
                }
                for (n, (uid, i)) in l.into_iter().enumerate() {
                    let seq = m.imap.as_ref().unwrap().modseqs.get(&i).copied().unwrap_or(1);
                    if since.is_some_and(|s| seq <= s) {
                        continue;
                    }
                    let id = id_of(i);
                    let heavy = body || items.contains("BODYSTRUCTURE");
                    let held = items.contains("BODYSTRUCTURE") && m.faults.hold_content.contains(&id);
                    if held || (heavy && m.faults.hang_ids.contains(&id)) {
                        return Then::Hang;
                    }
                    if heavy && m.faults.error_ids.contains(&id) {
                        done(out, &no("SERVERBUG"));
                        return Then::Go;
                    }
                    if heavy && m.faults.garbage_ids.contains(&id) {
                        *out += &format!("* {} FETCH (UID 7 FLAGS (\\Seen BODY {{x}}\r\n", n + 1);
                        continue;
                    }
                    *out += &format!("* {} FETCH (UID {uid}", n + 1);
                    if items.contains("FLAGS") {
                        *out += &format!(" FLAGS {}", m.imap_flags(i, f, uid));
                    }
                    if offers.condstore && since.is_some() {
                        *out += &format!(" MODSEQ ({seq})");
                    }
                    if items.contains("INTERNALDATE") {
                        let v = m.message(i, false);
                        *out += &format!(" INTERNALDATE {}", date(v["internalDate"].as_str().unwrap().parse().unwrap()));
                        *out += &format!(" RFC822.SIZE {}", v["sizeEstimate"]);
                        if items.contains("THREADID") {
                            assert!(offers.objectid);
                            let r = header_of(&m.raw(i, false), "References");
                            let own = header_of(&m.raw(i, false), "Message-ID");
                            let t: String = r
                                .split(' ')
                                .next()
                                .filter(|r| !r.is_empty())
                                .unwrap_or(&own)
                                .chars()
                                .filter(char::is_ascii_alphanumeric)
                                .collect();
                            *out += &format!(" THREADID (T{t})");
                        }
                        if items.contains("PREVIEW") {
                            assert!(offers.preview);
                            *out += &format!(" PREVIEW \"Generated message {i}\"");
                        }
                    }
                    let raw = if heavy && !items.contains("BODYSTRUCTURE") {
                        m.raw(i, false)
                    } else if items.contains("BODY") {
                        m.raw_of(i)
                    } else {
                        String::new()
                    };
                    if items.contains("BODYSTRUCTURE") {
                        *out += &format!(" BODYSTRUCTURE {}", Part::new(&raw).structure());
                    }
                    for s in items.trim_matches(['(', ')']).split("BODY.PEEK[").skip(1) {
                        let s = s.split(']').next().unwrap();
                        let text = if let Some(names) = s.strip_prefix("HEADER.FIELDS (") {
                            let names: Vec<String> = names.trim_end_matches(')').split(' ').map(str::to_ascii_lowercase).collect();
                            let mut t = String::new();
                            let mut keep = false;
                            for l in raw.split("\r\n\r\n").next().unwrap().split("\r\n") {
                                if !l.starts_with([' ', '\t']) {
                                    keep = names.contains(&l.split(':').next().unwrap().to_ascii_lowercase());
                                }
                                if keep {
                                    t += &format!("{l}\r\n");
                                }
                            }
                            t + "\r\n"
                        } else if s.is_empty() {
                            raw.clone()
                        } else {
                            let p = Part::new(&raw);
                            let Some(x) = p.section(s) else {
                                *out += &format!(" BODY[{s}] NIL");
                                continue;
                            };
                            let mut t = x.body.to_string();
                            if !x.is_text() {
                                if m.faults.cut_attachments > 0 {
                                    m.faults.cut_attachments -= 1;
                                    *out += &format!(" BODY[{s}] {{{}}}\r\n{}", t.len(), &t[..t.len() / 2]);
                                    return Then::Cut;
                                }
                                if m.faults.short_attachments > 0 {
                                    m.faults.short_attachments -= 1;
                                    t.truncate(t.len() / 2);
                                }
                            }
                            t
                        };
                        *out += &format!(" BODY[{s}] {{{}}}\r\n{text}", text.len());
                    }
                    *out += ")\r\n";
                }
                self.announce(m, out);
                done(out, "OK done\r\n");
            }
            "STORE" | "MOVE" | "COPY" | "EXPUNGE" => {
                let kind = match verb {
                    "STORE" => "batchModify",
                    "MOVE" | "COPY" => "move",
                    _ => "erase",
                };
                if (verb == "MOVE" && !offers.moves && !offers.moves_quietly) || (verb == "EXPUNGE" && !offers.uidplus) {
                    done(out, "BAD unknown command\r\n");
                    return Then::Go;
                }
                if !m.charge(kind, 5) {
                    done(out, &no("LIMIT"));
                    return Then::Go;
                }
                let own = m.may_send && ["DRAFT", "SENT"].contains(&f);
                if !m.may_change && !own {
                    m.writes.push(format!("{verb} {f}"));
                }
                assert!(self.writable, "the folder is open for reading only");
                let l = inside(m, &args[0], u32::MAX);
                if m.faults.hang_changes {
                    return Then::Hang;
                }
                if l.iter().any(|x| m.faults.refuse_change_ids.contains(&id_of(x.1))) {
                    done(out, &no("CANNOT"));
                    return Then::Go;
                }
                match verb {
                    "STORE" => {
                        let on = args[1].starts_with('+');
                        for (uid, i) in l {
                            for k in args[2].trim_matches(['(', ')']).split(' ') {
                                let old_copy = m.imap.as_mut().unwrap().copied.get_mut(&(f.to_string(), uid));
                                match (k, old_copy) {
                                    ("\\Deleted", Some(c)) => *c = on,
                                    ("\\Deleted", None) => m.relabel(i, "DELETED", on),
                                    ("\\Seen", _) => m.relabel(i, "UNREAD", !on),
                                    ("\\Flagged", _) => m.relabel(i, "STARRED", on),
                                    ("\\Draft", _) => {}
                                    _ => m.relabel(i, k, on),
                                }
                            }
                        }
                    }
                    "EXPUNGE" => {
                        for (uid, i) in l {
                            let key = (f.to_string(), uid);
                            let marked = m.labels_of(i).contains("DELETED");
                            let s = m.imap.as_mut().unwrap();
                            match s.copied.get(&key) {
                                Some(true) => {
                                    s.copied.remove(&key);
                                    s.contents.get_mut(f).unwrap().remove(&uid);
                                    m.history_id += 1;
                                    let s = m.imap.as_mut().unwrap();
                                    s.gone.insert(m.history_id, key);
                                    s.folder_seq.insert(f.into(), m.history_id);
                                }
                                None if marked => m.delete([i]),
                                _ => {}
                            }
                        }
                    }
                    _ => {
                        let Some(to) = m.imap_folder(&args[1]) else {
                            done(out, &no("TRYCREATE"));
                            return Then::Go;
                        };
                        let (mut old, mut new) = (vec![], vec![]);
                        for (uid, i) in l {
                            if verb == "COPY" {
                                m.imap.as_mut().unwrap().copied.insert((f.into(), uid), false);
                            }
                            m.put(i, &to);
                            old.push(uid);
                            new.push(m.uid_of(i));
                        }
                        let code = format!("[COPYUID {} {} {}] ", m.status(&to).0, compact(&old), compact(&new));
                        let code = if offers.uidplus && !old.is_empty() { code } else { String::new() };
                        if verb == "MOVE" {
                            *out += &format!("* OK {code}moved\r\n");
                            done(out, "OK done\r\n");
                        } else {
                            done(out, &format!("OK {code}done\r\n"));
                        }
                        return Then::Go;
                    }
                }
                done(out, "OK done\r\n");
            }
            _ => done(out, "BAD unknown command\r\n"),
        }
        Then::Go
    }
}

async fn serve_imap(io: TcpStream, state: Shared) {
    let _ = io.set_nodelay(true);
    let mut io = BufReader::new(io);
    let full = {
        let mut m = state.lock().unwrap();
        let s = m.imap.as_mut().unwrap();
        s.open += 1;
        s.most > 0 && s.open > s.most
    };
    let _one = Open(state.clone());
    if full {
        let _ = io.write_all(b"* BYE [LIMIT] too many connections\r\n").await;
        return;
    }
    if io.write_all(b"* OK ready\r\n").await.is_err() {
        return;
    }
    let mut s = Session { state, sender: false, token: 0, signed_in: false, folder: None, writable: false, before: 0, count: 0 };
    let side_by_side = s.state.lock().unwrap().imap.as_ref().unwrap().offers.side_by_side;
    let mut done: Vec<String> = vec![];
    loop {
        let mut line = String::new();
        if io.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let mut data = None;
        if let Some(n) = line.trim_end().strip_suffix('}').and_then(|l| l.rsplit_once('{')).and_then(|l| l.1.parse::<usize>().ok()) {
            if io.write_all(b"+ go on\r\n").await.is_err() {
                return;
            }
            let mut b = vec![0; n + 2];
            if io.read_exact(&mut b).await.is_err() {
                return;
            }
            b.truncate(n);
            match line.trim_end().rsplit_once('{') {
                // Text to search for. It is as if it stood in the line.
                Some((l, _)) if l.contains(" SEARCH ") => line = format!("{l}\"{}\"", String::from_utf8(b).unwrap()),
                _ => data = Some(b),
            }
        }
        let (tag, rest) = line.trim_end().split_once(' ').unwrap_or((line.trim_end(), ""));
        let mut out = String::new();
        let then = s.answer(tag, rest, data, &mut out);
        if side_by_side {
            // Only what comes last in an answer begins with the tag. The newest of those goes out first.
            if let Some(i) = out.rfind(&format!("\n{tag} ")).map(|i| i + 1).or(out.starts_with(&format!("{tag} ")).then_some(0)) {
                done.insert(0, out.split_off(i));
            }
            if !io.buffer().contains(&b'\n') || !matches!(then, Then::Go) {
                out.extend(done.drain(..));
            }
        }
        if io.write_all(out.as_bytes()).await.is_err() {
            return;
        }
        match then {
            Then::Go => {}
            Then::Cut => return,
            Then::Hang => return silent(io).await,
        }
    }
}
/// Reads and never answers, until the other side gives up.
async fn silent(mut io: BufReader<TcpStream>) {
    let mut b = [0; 1000];
    while io.read(&mut b).await.unwrap_or(0) > 0 {}
}
struct Open(Shared);
impl Drop for Open {
    fn drop(&mut self) {
        self.0.lock().unwrap().imap.as_mut().unwrap().open -= 1;
    }
}

async fn serve_smtp(io: TcpStream, state: Shared) {
    let _ = io.set_nodelay(true);
    let mut io = BufReader::new(io);
    if io.write_all(b"220 ready\r\n").await.is_err() {
        return;
    }
    let (mut to, mut from) = (vec![], String::new());
    loop {
        let mut line = String::new();
        if io.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_string();
        let verb = line.split([' ', ':']).next().unwrap().to_ascii_uppercase();
        let mut hang = false;
        let answer: String = {
            let mut m = state.lock().unwrap();
            hang |= m.faults.hang_all;
            match verb.as_str() {
                _ if m.faults.outage.is_some() => "451 try later\r\n".into(),
                "EHLO" => "250-fake\r\n250-SIZE 20000000\r\n250-8BITMIME\r\n250 AUTH PLAIN LOGIN\r\n".into(),
                "AUTH" => {
                    let b = base64::engine::general_purpose::STANDARD.decode(line.rsplit(' ').next().unwrap()).unwrap();
                    let ok = is_password(String::from_utf8(b).unwrap().rsplit('\0').next().unwrap());
                    if ok && !m.faults.send_revoked && !m.faults.revoked { "235 welcome\r\n" } else { "535 5.7.8 Wrong password\r\n" }
                        .into()
                }
                "MAIL" => {
                    if m.faults.hang_sending {
                        *m.requests.entry("drafts.send").or_default() += 1;
                        hang = true;
                    }
                    (from, to) = (line.clone(), vec![]);
                    match m.fate() {
                        Fate::Fine => "250 ok\r\n".into(),
                        Fate::SlowDown => "421 too many messages\r\n".into(),
                        Fate::Failed | Fate::FailedAfter => "451 try later\r\n".into(),
                        Fate::Lost | Fate::AnswerLost => return,
                    }
                }
                "RCPT" => {
                    let refused = m.faults.refuse_recipient.as_ref().is_some_and(|r| line.contains(r));
                    to.push(line.clone());
                    if refused { "550 5.1.1 Invalid To header\r\n" } else { "250 ok\r\n" }.into()
                }
                "DATA" => "354 go on\r\n".into(),
                "QUIT" => return,
                _ => "250 ok\r\n".into(),
            }
        };
        if hang {
            return silent(io).await;
        }
        if io.write_all(answer.as_bytes()).await.is_err() {
            return;
        }
        if verb != "DATA" {
            continue;
        }
        let mut raw = String::new();
        loop {
            let mut l = String::new();
            if io.read_line(&mut l).await.unwrap_or(0) == 0 {
                return; // Not complete, so it is not sent.
            }
            if l == ".\r\n" {
                break;
            }
            raw += l.strip_prefix('.').unwrap_or(&l);
        }
        let taken = {
            let mut m = state.lock().unwrap();
            *m.requests.entry("drafts.send").or_default() += 1;
            assert!(from.contains('@') && !to.is_empty() && !header_of(&raw, "Date").is_empty());
            if m.faults.lose_send_requests > 0 {
                m.faults.lose_send_requests -= 1;
                None
            } else {
                match m.fate() {
                    Fate::Failed | Fate::SlowDown => Some(false),
                    Fate::Lost => None,
                    f => {
                        let sent =
                            Sent { message_id: graph::own_id(&raw), raw: raw.clone(), index: u64::MAX, at: Instant::now(), files: vec![] };
                        m.sent.push(sent);
                        if m.faults.deliver_to_self {
                            m.imap_append("INBOX", raw.clone(), "");
                        }
                        if m.imap.as_ref().unwrap().offers.files_sent {
                            m.imap_append("SENT", raw, "\\Seen");
                        }
                        let lost = m.faults.lose_send_answers > 0;
                        m.faults.lose_send_answers = m.faults.lose_send_answers.saturating_sub(1);
                        (matches!(f, Fate::Fine) && !lost).then_some(true)
                    }
                }
            }
        };
        let Some(taken) = taken else { return silent(io).await };
        if io.write_all(if taken { b"250 taken\r\n" } else { b"451 try later\r\n" }).await.is_err() {
            return;
        }
    }
}

/// An ordinary mail service. The address is `imap://127.0.0.1:<port for IMAP>/<port for SMTP>`.
pub async fn start(messages: u64, offers: Offers) -> Server {
    start_at(messages, offers, 0, 0).await
}
/// Port 0 picks a free one.
pub async fn start_at(messages: u64, offers: Offers, imap: u16, smtp: u16) -> Server {
    let mut m = Mailbox::new(messages);
    m.user_labels.extend((0..3).map(|n| (format!("Folder_{n}"), format!("Folder {n}"))));
    let mut s = State {
        offers,
        uids: HashMap::new(),
        next: messages as u32 + 1,
        tops: HashMap::new(),
        modseqs: HashMap::new(),
        folder_seq: HashMap::new(),
        contents: BTreeMap::new(),
        gone: BTreeMap::new(),
        oldest: 0,
        validity: HashMap::new(),
        own: HashMap::new(),
        copied: HashMap::new(),
        most: 0,
        open: 0,
        name: None,
        odd_ids: false,
    };
    for f in FOLDERS.iter().map(|f| f.0).chain(["Folder_0", "Folder_1", "Folder_2"]) {
        s.contents.insert(f.into(), BTreeMap::new());
    }
    m.imap = Some(s);
    m.sort_into_folders();
    let state = Arc::new(Mutex::new(m));
    let (a, b) = (TcpListener::bind(("127.0.0.1", imap)).await.unwrap(), TcpListener::bind(("127.0.0.1", smtp)).await.unwrap());
    let url = format!("imap://{}/{}", a.local_addr().unwrap(), b.local_addr().unwrap().port());
    let st = state.clone();
    let task = tokio::spawn(async move {
        let mut all = JoinSet::new();
        loop {
            tokio::select! {
                Ok((io, _)) = a.accept() => drop(all.spawn(serve_imap(io, st.clone()))),
                Ok((io, _)) = b.accept() => drop(all.spawn(serve_smtp(io, st.clone()))),
                Some(_) = all.join_next() => {}
            }
        }
    });
    Server { url, state, task }
}
impl Mailbox {
    /// Has to be called again after the labels of all messages changed at once, as for the demo.
    pub fn sort_into_folders(&mut self) {
        let all: Vec<(String, u32, u64)> = self.live().map(|i| (self.folder_of(i), self.uid_of(i), i)).collect();
        let s = self.imap.as_mut().unwrap();
        s.contents.values_mut().for_each(BTreeMap::clear);
        for (f, u, i) in all {
            let top = s.tops.entry(f.clone()).or_default();
            *top = (*top).max(u + 1);
            s.contents.entry(f).or_default().insert(u, i);
        }
    }
}
