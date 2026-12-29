//! What a mail window shows: folders, lists of conversations, one conversation, and safe HTML.
use crate::{
    compose::{Address, addresses},
    microsoft::{FOCUSED, is_own_folder},
    provider::Identity,
    store::{AttachmentInfo, Result, Store},
    text::{plain_name, readable},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

pub const INBOX: &str = "INBOX";
pub const SENT: &str = "SENT";
pub const TRASH: &str = "TRASH";
pub const SPAM: &str = "SPAM";
pub const STARRED: &str = "STARRED";
/// Unfinished messages, including those InWatch leaves on the server for a moment while sending.
pub const DRAFT: &str = "DRAFT";
/// Mail in these places shows up only there, whatever other labels it carries.
pub(crate) const APART: [&str; 3] = [SPAM, TRASH, DRAFT];
/// Gmail's category tabs other than Primary. They make up Other.
const OTHER: [(&str, &str); 4] =
    [("CATEGORY_PROMOTIONS", "Promotions"), ("CATEGORY_SOCIAL", "Social"), ("CATEGORY_UPDATES", "Updates"), ("CATEGORY_FORUMS", "Forums")];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    All,
    /// What the service itself considers important. For Gmail, the Primary tab. For Microsoft, Focused.
    Focused,
    Other,
}

/// Which conversations a list holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// `None` means every account.
    pub account: Option<i64>,
    /// The label's ID at the service. `None` means all mail except spam, trash and drafts.
    pub label: Option<String>,
    pub focus: Focus,
    pub unread_only: bool,
}

/// One conversation in a list, standing at its newest message in that list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub message: i64,
    pub date: i64,
    /// Stays the same when a newer message joins the conversation.
    pub conversation: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub message: i64,
    pub account: i64,
    pub date: i64,
    pub from: Address,
    /// Written by the person. The list then shows who it went to.
    pub own: bool,
    pub to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    /// The person's address that received it, or that it was sent from. Never "you".
    pub address: String,
    pub unread: bool,
    pub flagged: bool,
    pub files: bool,
    pub category: Option<&'static str>,
    /// Messages in the conversation, wherever they are filed.
    pub count: i64,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub id: i64,
    pub account: i64,
    pub remote_id: String,
    pub thread: String,
    pub date: i64,
    pub from: Address,
    /// Everyone in To and Cc.
    pub to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub address: String,
    pub unread: bool,
    pub flagged: bool,
    /// False while the text is still on its way.
    pub ready: bool,
    /// Why the text could not be downloaded yet.
    pub error: Option<String>,
    pub labels: Vec<String>,
    pub attachments: Vec<AttachmentInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Body {
    pub text: Option<String>,
    /// Cleaned: no scripts, forms or frames.
    pub html: Option<String>,
    /// The HTML asks for pictures from the internet, which tells the sender it was opened.
    pub remote_pictures: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub account: i64,
    pub label: String,
    pub name: String,
    /// Made by the person, not by the service.
    pub own: bool,
    pub unread: i64,
}

/// A fixed hash, the same on every platform and in every version.
fn fingerprint(account: i64, thread: &str) -> i64 {
    let bytes = account.to_le_bytes();
    bytes.iter().chain(thread.as_bytes()).fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)) as i64
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// Whether messages carry any of some labels. Asks one at a time for short lists, and reads them all for long ones.
struct Carries<'a> {
    db: &'a Connection,
    labels: Vec<i64>,
    all: Option<HashSet<i64>>,
}
impl<'a> Carries<'a> {
    fn new(db: &'a Connection, names: &[&str], everything: bool) -> rusqlite::Result<Self> {
        let q = format!("SELECT id FROM label WHERE remote_id IN ({})", placeholders(names.len()));
        let labels: Vec<i64> =
            db.prepare_cached(&q)?.query_map(rusqlite::params_from_iter(names), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut all = None;
        if everything {
            let mut set = HashSet::new();
            for l in &labels {
                let mut s = db.prepare_cached("SELECT message FROM membership WHERE label = ?")?;
                for m in s.query_map([l], |r| r.get(0))? {
                    set.insert(m?);
                }
            }
            all = Some(set);
        }
        Ok(Carries { db, labels, all })
    }
    fn has(&self, message: i64) -> rusqlite::Result<bool> {
        if let Some(a) = &self.all {
            return Ok(a.contains(&message));
        }
        let mut s = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM membership WHERE message = ? AND label = ?)")?;
        for l in &self.labels {
            if s.query_row([message, *l], |r| r.get(0))? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Addresses to suggest while typing, kept for a few minutes.
#[derive(Default)]
pub(crate) struct People {
    known: Vec<Address>,
    read_at: Option<Instant>,
}

/// The person's addresses in each account.
struct Mine(HashMap<i64, (String, Vec<String>)>);
impl Mine {
    fn read(db: &Connection) -> rusqlite::Result<Self> {
        let mut m = HashMap::new();
        for r in db
            .prepare_cached("SELECT id, address FROM account WHERE leaving = 0")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        {
            let (id, a) = r?;
            m.insert(id, (a.clone(), vec![a]));
        }
        for r in db
            .prepare_cached("SELECT account, address FROM identity")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        {
            let (id, a) = r?;
            if let Some(x) = m.get_mut(&id) {
                x.1.push(a);
            }
        }
        Ok(Mine(m))
    }
    /// Whether the person wrote it, and which of their addresses it belongs to.
    fn of(&self, account: i64, from: &Address, to: &[Address]) -> (bool, String) {
        let Some((main, all)) = self.0.get(&account) else { return (false, String::new()) };
        let is = |a: &Address| all.iter().find(|m| m.eq_ignore_ascii_case(&a.address));
        match is(from) {
            Some(a) => (true, a.clone()),
            None => (false, to.iter().find_map(is).unwrap_or(main).clone()),
        }
    }
}

fn one(header: &str) -> Address {
    addresses(header).into_iter().next().unwrap_or_else(|| Address::new(&plain_name(header), ""))
}

impl Store {
    /// Conversations, newest first. Pass a small `limit` for the first screen and none for the whole list.
    pub fn conversations(&self, q: &Query, limit: Option<usize>) -> Result<Vec<Entry>> {
        #[cfg(debug_assertions)]
        let version = self.list_version()?;
        let out = self.read_conversations(q, limit)?;
        // Tests stop here if a list changed and its version did not.
        #[cfg(debug_assertions)]
        if version == self.list_version()? {
            let before = self.lists.lock().insert(format!("{q:?} {limit:?}"), (version, out.clone()));
            debug_assert!(before.is_none_or(|(v, l)| v != version || l == out), "{q:?} changed and its version did not");
        }
        Ok(out)
    }
    fn read_conversations(&self, q: &Query, limit: Option<usize>) -> Result<Vec<Entry>> {
        let db = self.l();
        let most = limit.unwrap_or(usize::MAX);
        let everything = most > 2000;
        let mut out: Vec<Entry> = vec![];
        let other = match q.focus {
            Focus::All => None,
            _ => {
                // Gmail marks what belongs in Other, and Microsoft what belongs in Focused.
                let microsoft: HashSet<i64> = db
                    .prepare_cached("SELECT id FROM account WHERE provider = 'microsoft'")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let (gmail, focused) = (Carries::new(&db, &OTHER.map(|o| o.0), everything)?, Carries::new(&db, &[FOCUSED], everything)?);
                Some(
                    move |account: i64, message: i64| {
                        if microsoft.contains(&account) { focused.has(message).map(|f| !f) } else { gmail.has(message) }
                    },
                )
            }
        };
        let mut take = |rows: &mut rusqlite::Rows, skip: Option<&Carries>| -> rusqlite::Result<()> {
            let (mut seen, mut n) = (HashSet::new(), 0);
            while let Some(r) = rows.next()? {
                let (message, date) = (r.get(0)?, r.get(1)?);
                if let Some(s) = skip
                    && s.has(message)?
                {
                    continue;
                }
                let conversation = fingerprint(r.get(2)?, r.get_ref(3)?.as_str_or_null()?.unwrap_or(""));
                // A conversation is classified by its newest message.
                if !seen.insert(conversation) {
                    continue;
                }
                if let Some(o) = &other
                    && o(r.get(2)?, message)? != (q.focus == Focus::Other)
                {
                    continue;
                }
                out.push(Entry { message, date, conversation });
                n += 1;
                if n == most {
                    break;
                }
            }
            Ok(())
        };
        let unread = if q.unread_only { "AND x.unread = 1" } else { "" };
        let lists = match &q.label {
            Some(l) => {
                let labels: Vec<i64> = db
                    .prepare_cached("SELECT id FROM label WHERE remote_id = ?1 AND (?2 IS NULL OR account = ?2)")?
                    .query_map(params![l, q.account], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let mut s = db.prepare_cached(&format!(
                    "SELECT x.message, x.date, m.account, m.thread FROM membership x CROSS JOIN message m ON m.id = x.message
                     WHERE x.label = ? {unread} ORDER BY x.date DESC, x.message DESC"
                ))?;
                let hidden = Carries::new(&db, &APART, everything)?;
                for id in &labels {
                    take(&mut s.query([id])?, (!APART.contains(&l.as_str())).then_some(&hidden))?;
                }
                labels.len()
            }
            None => {
                let hidden = Carries::new(&db, &APART, everything)?;
                let mut s = db.prepare_cached(&format!(
                    "SELECT x.id, x.date, x.account, x.thread FROM message x INDEXED BY message_known
                     WHERE (x.stage > 0 OR x.date > 0) AND (?1 IS NULL OR x.account = ?1) {unread} ORDER BY x.date DESC, x.id DESC"
                ))?;
                take(&mut s.query([q.account])?, Some(&hidden))?;
                1
            }
        };
        if lists > 1 {
            out.sort_unstable_by_key(|e| std::cmp::Reverse((e.date, e.message)));
            out.truncate(most);
        }
        Ok(out)
    }

    /// Everything a list shows about some conversations. `label` is the list's own, so that unread and
    /// flagged describe the messages in it. Messages that are gone are left out.
    pub fn rows(&self, messages: &[i64], label: Option<&str>) -> Result<Vec<Row>> {
        let db = self.r();
        let mine = Mine::read(&db)?;
        let mut head = db.prepare_cached(
            // A message that was snoozed has a date of its own in the inbox.
            "SELECT account, coalesce((SELECT x.date FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id = ?2), date),
                coalesce(sender, ''), coalesce(recipients, ''), coalesce(subject, ''), coalesce(snippet, ''), thread
             FROM message m WHERE id = ?1",
        )?;
        let mut whole = db.prepare_cached(
            "SELECT count(*),
                sum(m.unread AND (?3 IS NULL OR EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id = ?3))),
                sum(EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id = 'STARRED')),
                sum(EXISTS(SELECT 1 FROM attachment a WHERE a.message = m.id AND (a.content_id IS NULL OR a.mime NOT LIKE 'image/%')))
             FROM message m WHERE m.account = ?1 AND m.thread = ?2",
        )?;
        let mut labels = db.prepare_cached("SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?")?;
        let mut out = Vec::with_capacity(messages.len());
        for id in messages {
            let r = head
                .query_row(params![id, label], |r| {
                    let s = |i: usize| r.get::<_, String>(i);
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, s(2)?, s(3)?, s(4)?, s(5)?, r.get::<_, Option<String>>(6)?))
                })
                .optional()?;
            let Some((account, date, from, to, subject, snippet, thread)) = r else { continue };
            let (count, unread, flagged, files) = whole.query_row(params![account, thread, label], |r| {
                Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, Option<i64>>(3)?))
            })?;
            let carried: Vec<String> = labels.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let (from, to) = (one(&from), addresses(&to));
            let (own, address) = mine.of(account, &from, &to);
            out.push(Row {
                message: *id,
                account,
                date,
                from,
                own,
                to,
                subject,
                snippet: plain(&snippet),
                address,
                unread: unread.unwrap_or(0) > 0,
                flagged: flagged.unwrap_or(0) > 0,
                files: files.unwrap_or(0) > 0,
                category: OTHER.iter().find(|o| carried.iter().any(|c| c == o.0)).map(|o| o.1),
                count,
            });
        }
        Ok(out)
    }

    /// The messages of a conversation, oldest first. Spam, trash and drafts stay out unless that is where it was opened.
    pub fn conversation(&self, message: i64) -> Result<Vec<Message>> {
        let list: Vec<Message> = {
            let db = self.r();
            let mine = Mine::read(&db)?;
            let mut s = db.prepare_cached(
                "SELECT m.id, m.account, m.remote_id, coalesce(m.thread, ''), m.date, coalesce(m.sender, ''), coalesce(m.recipients, ''),
                    coalesce(m.subject, ''), coalesce(m.snippet, ''), m.unread, m.stage = 2 OR EXISTS(SELECT 1 FROM content WHERE message = m.id), m.error
                 FROM message m JOIN message o ON o.id = ? AND m.account = o.account AND m.thread = o.thread
                 WHERE m.date > 0 ORDER BY m.date, m.id",
            )?;
            let mut labels =
                db.prepare_cached("SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?")?;
            let l = s.query_map([message], |r| {
                let (id, account) = (r.get(0)?, r.get(1)?);
                let (from, to) = (one(&r.get::<_, String>(5)?), addresses(&r.get::<_, String>(6)?));
                let labels: Vec<String> = labels.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                Ok(Message {
                    id,
                    account,
                    remote_id: r.get(2)?,
                    thread: r.get(3)?,
                    date: r.get(4)?,
                    address: mine.of(account, &from, &to).1,
                    from,
                    to,
                    subject: r.get(7)?,
                    snippet: plain(&r.get::<_, String>(8)?),
                    unread: r.get(9)?,
                    flagged: labels.iter().any(|l| l == STARRED),
                    ready: r.get(10)?,
                    error: r.get(11)?,
                    labels,
                    attachments: vec![],
                })
            })?;
            l.collect::<rusqlite::Result<_>>()?
        };
        let hidden = |m: &Message| m.labels.iter().any(|l| APART.contains(&l.as_str()));
        let show = list.iter().find(|m| m.id == message).is_some_and(hidden);
        let mut list: Vec<Message> = list.into_iter().filter(|m| m.id == message || hidden(m) == show).collect();
        for m in &mut list {
            m.attachments = self.attachments(m.id)?;
        }
        Ok(list)
    }

    /// The messages that an action on a conversation applies to: those in the list it was chosen from.
    pub fn conversation_in(&self, message: i64, label: Option<&str>) -> Result<Vec<i64>> {
        let all = self.conversation(message)?;
        Ok(all.into_iter().filter(|m| label.is_none_or(|l| m.labels.iter().any(|x| x == l))).map(|m| m.id).collect())
    }

    pub fn body(&self, message: i64) -> Result<Option<Body>> {
        let Some((text, html)) = self.content(message)? else { return Ok(None) };
        let html = html.map(|h| clean(&h));
        let remote_pictures = html.as_deref().is_some_and(asks_for_pictures);
        Ok(Some(Body { text, html, remote_pictures }))
    }

    /// Every named folder with its unread count.
    pub fn places(&self) -> Result<Vec<Place>> {
        let db = self.l();
        let mut s = db.prepare_cached(
            "SELECT account, remote_id, name, (SELECT count(*) FROM membership x WHERE x.label = l.id AND x.unread = 1
                AND (l.remote_id IN ('SPAM', 'TRASH', 'DRAFT') OR NOT EXISTS(SELECT 1 FROM label a JOIN membership y ON y.label = a.id
                    WHERE a.account = l.account AND a.remote_id IN ('SPAM', 'TRASH', 'DRAFT') AND y.message = x.message))),
                (SELECT provider FROM account WHERE id = l.account)
             FROM label l WHERE name IS NOT NULL AND account NOT IN (SELECT id FROM account WHERE leaving = 1) ORDER BY account, name COLLATE NOCASE",
        )?;
        let l = s.query_map([], |r| {
            let label: String = r.get(1)?;
            let own = if ["microsoft", "imap"].contains(&r.get::<_, String>(4)?.as_str()) {
                is_own_folder(&label)
            } else {
                label.starts_with("Label_")
            };
            Ok(Place { account: r.get(0)?, own, label, name: r.get(2)?, unread: r.get(3)? })
        })?;
        Ok(l.collect::<rusqlite::Result<_>>()?)
    }

    /// People whose name or address starts with this, the ones written to most recently first.
    pub fn people(&self, start: &str, most: usize) -> Result<Vec<Address>> {
        let start = start.trim().to_lowercase();
        if start.is_empty() {
            return Ok(vec![]);
        }
        let mut p = self.people.lock();
        if p.read_at.is_none_or(|t| t.elapsed() > Duration::from_secs(300)) {
            p.known = self.known_people()?;
            p.read_at = Some(Instant::now());
        }
        let fits = |a: &&Address| {
            let name = a.name.to_lowercase();
            name.starts_with(&start)
                || name.split_whitespace().any(|w| w.starts_with(&start))
                || a.address.to_lowercase().starts_with(&start)
        };
        Ok(p.known.iter().filter(fits).take(most).cloned().collect())
    }
    fn known_people(&self) -> Result<Vec<Address>> {
        let db = self.l();
        let (mut seen, mut out) = (HashSet::new(), vec![]);
        let mut add = |a: Address| {
            if a.address.contains('@') && seen.insert(a.address.to_lowercase()) {
                out.push(a);
            }
        };
        // Those the person wrote to, then those who wrote to them.
        for (column, label, most) in [("recipients", SENT, 5000), ("sender", INBOX, 20_000)] {
            let mut s = db.prepare_cached(&format!(
                "SELECT m.{column} FROM label l CROSS JOIN membership x ON x.label = l.id JOIN message m ON m.id = x.message
                 WHERE l.remote_id = ? AND m.{column} IS NOT NULL ORDER BY x.date DESC LIMIT ?"
            ))?;
            for h in s.query_map(params![label, most], |r| r.get::<_, String>(0))? {
                addresses(&h?).into_iter().for_each(&mut add);
            }
        }
        Ok(out)
    }

    /// A number that differs whenever anything in the database may have changed since the last call.
    pub fn version(&self) -> Result<i64> {
        Ok(self.r().query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    /// Stays the same as long as every list from [`Store::conversations`] does. What the rows show, such as
    /// flags and the first words, can still change.
    pub fn list_version(&self) -> Result<i64> {
        Ok(self.r().prepare_cached("SELECT n FROM list_version")?.query_row([], |r| r.get(0))?)
    }

    // ---- Settings and signatures ----

    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        Ok(self.r().query_row("SELECT value FROM setting WHERE name = ?", [name], |r| r.get(0)).optional()?)
    }
    pub fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.w().execute("INSERT OR REPLACE INTO setting VALUES(?, ?)", [name, value])?;
        Ok(())
    }
    /// The addresses an account may send from, each with the signature written here or else the service's own.
    pub fn senders(&self, account: i64) -> Result<Vec<Identity>> {
        let mut l = self.identities(account)?;
        let db = self.r();
        if l.is_empty() {
            let address = db.query_row("SELECT address FROM account WHERE id = ?", [account], |r| r.get(0))?;
            l.push(Identity { address, default: true, ..Identity::default() });
        }
        let mut s = db.prepare_cached("SELECT html FROM signature WHERE account = ? AND address = ?")?;
        for i in &mut l {
            if let Some(h) = s.query_row(params![account, i.address], |r| r.get(0)).optional()? {
                i.signature = h;
            }
            i.signature = clean(&i.signature);
        }
        Ok(l)
    }
    /// `None` goes back to the service's own signature.
    pub fn set_signature(&self, account: i64, address: &str, html: Option<&str>) -> Result<()> {
        let db = self.w();
        match html {
            Some(h) => db.execute("INSERT OR REPLACE INTO signature VALUES(?, ?, ?)", params![account, address, h])?,
            None => db.execute("DELETE FROM signature WHERE account = ? AND address = ?", params![account, address])?,
        };
        Ok(())
    }
}

/// Makes a message's HTML safe to show. The window adds its own limits on top: no scripts and, unless
/// the person agrees, nothing from the internet.
///
/// Tags nested thousands deep can keep the parser busy for minutes. Only the text is kept of such a message.
pub fn clean(html: &str) -> String {
    clean_within(html, Duration::from_secs(3)).unwrap_or_else(|| {
        let text = readable(None, Some(html)).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        format!("<div style=\"white-space:pre-wrap\">{text}</div>")
    })
}
/// Hands out the message in small pieces for as long as there is time.
struct Timed<'a> {
    rest: &'a [u8],
    until: Instant,
}
impl std::io::Read for Timed<'_> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() > self.until {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let n = to.len().min(1024);
        self.rest.read(&mut to[..n])
    }
}
fn clean_within(html: &str, time: Duration) -> Option<String> {
    let mut b = ammonia::Builder::default();
    b.rm_clean_content_tags(["style"])
        .add_tags(["style", "font", "center", "big", "u", "map", "area"])
        .add_generic_attributes(["style", "class", "id", "align", "valign", "bgcolor", "width", "height", "dir", "background", "color"])
        .add_tag_attributes("font", ["face", "size"])
        .add_tag_attributes("table", ["border", "cellpadding", "cellspacing", "role"])
        .add_tag_attributes("td", ["nowrap"])
        .add_tag_attributes("img", ["border", "usemap"])
        .add_tag_attributes("area", ["href", "shape", "coords", "alt"])
        .add_url_schemes(["cid", "data"])
        .link_rel(None)
        .strip_comments(true);
    b.clean_from_reader(Timed { rest: html.as_bytes(), until: Instant::now() + time }).ok().map(|d| d.to_string())
}

fn asks_for_pictures(html: &str) -> bool {
    let h = html.to_ascii_lowercase();
    ["src=\"http", "src=\"//", "background=\"http", "url(http", "url('http", "url(\"http", "url(&quot;http"].iter().any(|p| h.contains(p))
}

/// Previews arrive with HTML escapes, and senders pad them with invisible characters.
pub(crate) fn plain(s: &str) -> String {
    let s = s
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let s: String = s.chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{34f}' | '\u{ad}' | '\u{feff}' | '\u{2060}')).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_keeps_its_looks_and_loses_its_teeth() {
        let h = clean(
            "<style>p{color:red}</style><script>alert(1)</script><p style=\"color:blue\" onclick=\"x()\">Hi</p>\
             <a href=\"javascript:x()\">a</a><iframe src=\"https://e.example\"></iframe><form action=\"https://e.example\"><input name=p></form>\
             <img src=\"cid:pic\"><img src=\"https://e.example/t.gif\" onerror=\"x()\"><meta http-equiv=refresh content=\"0;url=https://e.example\">",
        );
        for bad in ["script", "alert", "onclick", "onerror", "javascript", "iframe", "form", "input", "meta"] {
            assert!(!h.contains(bad), "{bad} in {h}");
        }
        for good in ["p{color:red}", "color:blue", "cid:pic", "https://e.example/t.gif"] {
            assert!(h.contains(good), "{good} not in {h}");
        }
        assert!(asks_for_pictures(&h));
        assert!(!asks_for_pictures(&clean("<img src=\"cid:pic\"><a href=\"https://e.example\">x</a>")));
    }

    #[test]
    fn endless_nesting_is_given_up() {
        let h = "<ul><li>".repeat(200_000) + "Hello &lt;b&gt;";
        let begun = Instant::now();
        let c = clean(&h);
        println!("{:?}", begun.elapsed());
        assert!(begun.elapsed() < Duration::from_secs(20), "{:?}", begun.elapsed());
        assert!(c.contains("Hello &lt;b&gt;") && c.len() < 10_000_000, "{}", c.len());
        assert_eq!(clean_within("<p>é</p>", Duration::from_secs(9)).as_deref(), Some("<p>é</p>"));
    }

    #[test]
    fn previews_are_readable() {
        assert_eq!(plain("Tom &amp; Jo&#39;s \u{200c}\u{34f} \u{200c} plan"), "Tom & Jo's plan");
    }
}
