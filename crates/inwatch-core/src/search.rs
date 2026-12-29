//! Search over every account, newest first, in what is stored on this computer.
//!
//! Four indexes hold no text themselves: whole words, parts of words, starts of words, and the people of
//! a message. They only suggest messages. What is found was always checked against the text itself.
//! Database triggers note which messages need indexing, so whatever changes mail cannot forget to.
//! [`Indexer`] then works through that list in small steps.
//!
//! In the indexes a message goes by its `doc` number, which is made from its date. Results therefore
//! come out newest first without sorting, and a range of dates is a range of numbers.
use crate::{
    files,
    store::{Result, Store, Todo, now_ms},
    sync::StopOnDrop,
    text::{Mapped, PAGE, Term, fold, readable, spaced, terms, words},
    view::{APART, STARRED, plain},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    collections::HashSet,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) const TABLES: &str = "
CREATE TABLE search_doc(doc INTEGER PRIMARY KEY, message INTEGER NOT NULL UNIQUE) STRICT;
CREATE TABLE search_gone(doc INTEGER PRIMARY KEY) STRICT;    -- to be taken out of the indexes
CREATE TABLE search_todo(
    message INTEGER PRIMARY KEY, account INTEGER NOT NULL, date INTEGER NOT NULL,
    turn INTEGER NOT NULL) STRICT;                           -- goes up when the message changes again
CREATE INDEX search_todo_newest ON search_todo(date DESC);
CREATE INDEX message_without_text ON message(account, date) WHERE stage = 1;
CREATE TABLE file_text(
    attachment INTEGER PRIMARY KEY REFERENCES attachment ON DELETE CASCADE,
    message INTEGER NOT NULL, text TEXT NOT NULL, problem TEXT) STRICT;
CREATE INDEX file_text_message ON file_text(message);
CREATE TABLE file_todo(
    attachment INTEGER PRIMARY KEY REFERENCES attachment ON DELETE CASCADE,
    account INTEGER NOT NULL, date INTEGER NOT NULL,
    tries INTEGER NOT NULL DEFAULT 0, retry_at INTEGER NOT NULL DEFAULT 0) STRICT;
CREATE INDEX file_todo_newest ON file_todo(account, date DESC);
-- The text is folded before it gets here, so the tokenizers must leave it alone.
CREATE VIRTUAL TABLE search_words USING fts5(subject, people, body, files,
    content='', contentless_delete=1, tokenize='unicode61 remove_diacritics 0');
CREATE VIRTUAL TABLE search_parts USING fts5(text,
    content='', contentless_delete=1, detail=none, tokenize='trigram case_sensitive 1');
-- The first one and two letters of every word, and a few marks that are longer than that.
CREATE VIRTUAL TABLE search_starts USING fts5(text,
    content='', contentless_delete=1, detail=none, tokenize='unicode61 remove_diacritics 0');
CREATE VIRTUAL TABLE search_people USING fts5(sender, recipients,
    content='', contentless_delete=1, tokenize='trigram case_sensitive 1');
CREATE TRIGGER search_header AFTER UPDATE OF subject, sender, recipients, date ON message
    WHEN new.stage > 0 AND (old.date <> new.date OR old.subject IS NOT new.subject OR old.sender IS NOT new.sender
        OR old.recipients IS NOT new.recipients OR NOT EXISTS(SELECT 1 FROM search_doc WHERE message = new.id))
    BEGIN
        INSERT INTO search_todo VALUES(new.id, new.account, new.date, 1)
            ON CONFLICT(message) DO UPDATE SET turn = turn + 1, date = excluded.date;
    END;
CREATE TRIGGER search_content AFTER INSERT ON content BEGIN
        INSERT INTO search_todo SELECT id, account, date, 1 FROM message WHERE id = new.message
            ON CONFLICT(message) DO UPDATE SET turn = turn + 1;
    END;
CREATE TRIGGER search_file AFTER INSERT ON file_text BEGIN
        INSERT INTO search_todo SELECT id, account, date, 1 FROM message WHERE id = new.message
            ON CONFLICT(message) DO UPDATE SET turn = turn + 1;
    END;
CREATE TRIGGER search_attachment AFTER INSERT ON attachment WHEN new.mime NOT LIKE 'image/%' BEGIN
        INSERT INTO file_todo(attachment, account, date) SELECT new.id, account, date FROM message WHERE id = new.message;
    END;
CREATE TRIGGER search_deleted AFTER DELETE ON message BEGIN
        INSERT INTO search_gone SELECT doc FROM search_doc WHERE message = old.id;
        DELETE FROM search_doc WHERE message = old.id;
        DELETE FROM search_todo WHERE message = old.id;
    END;
INSERT INTO search_todo SELECT id, account, date, 1 FROM message WHERE stage > 0;
INSERT INTO file_todo(attachment, account, date)
    SELECT a.id, m.account, m.date FROM attachment a JOIN message m ON m.id = a.message WHERE a.mime NOT LIKE 'image/%';
";

const INDEXES: [&str; 4] = ["search_words", "search_parts", "search_starts", "search_people"];
/// SQLite leaves joining the parts of the index to [`Store::merge_index`]. The last number is only a safety net.
pub(crate) const MERGING: &str = "
INSERT INTO search_words(search_words, rank) VALUES('automerge', 0), ('usermerge', 8), ('crisismerge', 500);
INSERT INTO search_parts(search_parts, rank) VALUES('automerge', 0), ('usermerge', 8), ('crisismerge', 500);
INSERT INTO search_starts(search_starts, rank) VALUES('automerge', 0), ('usermerge', 8), ('crisismerge', 500);
INSERT INTO search_people(search_people, rank) VALUES('automerge', 0), ('usermerge', 8), ('crisismerge', 500);
";
/// Pages to write in one step of [`Store::merge_index`]: at most, and at least on a slow disk.
const MERGE: (i64, i64) = (64, 4);

/// Indexing lets others use the database after this long.
const STEP: Duration = Duration::from_millis(20);

/// Room for this many messages in one second. Small numbers keep the indexes small.
const PER_SECOND: i64 = 64;
/// Messages for which their second has no room may end up this many seconds later.
const LATEST: i64 = 7200;

fn first_doc(date: i64) -> i64 {
    date.div_euclid(1000).clamp(0, 1 << 40) * PER_SECOND
}
fn all_from(account: i64) -> String {
    format!("account{account}")
}
const WITH_FILES: &str = "withfiles";

// ---- Asking ----

/// What to look for. Everything given has to fit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    /// Words and parts of words, and exact phrases in quotation marks.
    pub text: String,
    /// `None` means every account.
    pub account: Option<i64>,
    /// The label's ID at the service. `None` means all mail except spam, trash and drafts.
    pub label: Option<String>,
    /// Parts of the sender's name or address.
    pub from: String,
    /// The same for anyone in To and Cc.
    pub to: String,
    /// Milliseconds since 1970, from this moment on.
    pub after: Option<i64>,
    /// Up to but not including this moment.
    pub before: Option<i64>,
    pub with_files: bool,
    pub unread: bool,
    pub flagged: bool,
}

/// A stretch of text that either matches or does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub hit: bool,
}

/// The attachment in which something was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFile {
    pub attachment: i64,
    pub name: String,
    /// Counted from 1. Only where the file has pages, and only for a match inside it.
    pub page: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub message: i64,
    pub account: i64,
    pub date: i64,
    /// Set when something was found only in an attachment.
    pub file: Option<InFile>,
    /// The text around the match, or the ordinary preview if only the subject or the people match.
    pub excerpt: Vec<Piece>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// Pass it back to continue. Nothing when there is no more.
    pub next: Option<i64>,
}

/// What a search cannot find yet in one account. Everything newer than the given dates is complete.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unsearched {
    pub account: i64,
    /// Messages of which nothing has arrived.
    pub unknown: i64,
    /// Messages found only by subject and people so far.
    pub without_text: i64,
    pub without_text_until: Option<i64>,
    /// How many of those are older than what stays on this device, so that their text does not come by itself.
    pub older: i64,
    /// Messages that have arrived but are not in the index yet.
    pub to_index: i64,
    pub to_index_until: Option<i64>,
    /// Attachments that have not been read yet.
    pub files: i64,
    pub files_until: Option<i64>,
    /// Attachments whose text could not be read, or only in part.
    pub unreadable_files: i64,
}
impl Unsearched {
    pub fn is_complete(&self) -> bool {
        self.unknown + self.without_text + self.to_index + self.files == 0
    }
}

/// Marks what a search found in any text the app shows, such as a subject.
pub fn mark(typed: &str, text: &str) -> Vec<Piece> {
    mark_terms(&terms(typed), text)
}
fn mark_terms(terms: &[Term], text: &str) -> Vec<Piece> {
    let m = Mapped::new(text);
    let mut hits: Vec<Range<usize>> = vec![];
    for t in terms {
        let mut from = 0;
        while let Some(r) = t.find(&m.folded, from) {
            from = r.end;
            hits.push(m.origin(&r));
        }
    }
    hits.sort_by_key(|r| r.start);
    let (mut out, mut at): (Vec<Piece>, usize) = (vec![], 0);
    let mut push = |r: Range<usize>, hit: bool| {
        if r.is_empty() {
            return;
        }
        let text = &m.composed()[r];
        match out.last_mut() {
            Some(p) if p.hit == hit => p.text.push_str(text),
            _ => out.push(Piece { text: text.into(), hit }),
        }
    };
    for r in hits {
        push(at..r.start.max(at), false);
        push(r.start.max(at)..r.end.max(at), true);
        at = at.max(r.end);
    }
    push(at..m.composed().len(), false);
    out
}

/// One source of `doc` numbers, newest first.
enum Source {
    /// Everything there is.
    All,
    /// What an index finds for an expression.
    Index(&'static str, String),
    /// A short list, already complete.
    List(Vec<i64>),
}
impl Source {
    fn read(&self, db: &Connection, low: i64, high: i64, most: i64) -> rusqlite::Result<Vec<i64>> {
        match self {
            Source::All => db
                .prepare_cached("SELECT doc FROM search_doc WHERE doc BETWEEN ?1 AND ?2 ORDER BY doc DESC LIMIT ?3")?
                .query_map([low, high, most], |r| r.get(0))?
                .collect(),
            Source::Index(sql, expression) => {
                db.prepare_cached(sql)?.query_map(params![low, high, most, expression], |r| r.get(0))?.collect()
            }
            Source::List(l) => {
                Ok(l[l.partition_point(|d| *d > high)..].iter().take_while(|d| **d >= low).take(most as usize).copied().collect())
            }
        }
    }
}
const WORDS: &str = "SELECT rowid FROM search_words WHERE search_words MATCH ?4 AND rowid BETWEEN ?1 AND ?2 ORDER BY rowid DESC LIMIT ?3";
const PARTS: &str = "SELECT rowid FROM search_parts WHERE search_parts MATCH ?4 AND rowid BETWEEN ?1 AND ?2 ORDER BY rowid DESC LIMIT ?3";
const STARTS: &str =
    "SELECT rowid FROM search_starts WHERE search_starts MATCH ?4 AND rowid BETWEEN ?1 AND ?2 ORDER BY rowid DESC LIMIT ?3";
const PEOPLE: &str =
    "SELECT rowid FROM search_people WHERE search_people MATCH ?4 AND rowid BETWEEN ?1 AND ?2 ORDER BY rowid DESC LIMIT ?3";
/// The longest list that is read ahead of a search.
const SHORT: i64 = 30_000;

fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
/// Every three characters in a row, all of which a message needs to contain this.
fn grams(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let all: HashSet<String> = c.windows(3).map(|w| quoted(&w.iter().collect::<String>())).collect();
    all.into_iter().collect::<Vec<_>>().join(" AND ")
}
/// What the index of people can look up for a term, if anything. The rest is checked afterwards.
fn in_people(column: &str, t: &Term) -> Option<String> {
    let s = match t {
        Term::Part(p) => p.as_str(),
        Term::Phrase(p) => words(p).map(|r| &p[r]).max_by_key(|w| w.chars().count())?,
        Term::Start(_) => return None,
    };
    (s.chars().count() >= 3).then(|| format!("{column} : {}", quoted(s)))
}

fn sources(all: &[Term], from: &[Term], to: &[Term], marks: Vec<String>) -> Vec<Source> {
    let people = from.iter().filter_map(|t| in_people("sender", t)).chain(to.iter().filter_map(|t| in_people("recipients", t)));
    let phrases = all.iter().filter_map(|t| if let Term::Phrase(p) = t { Some(quoted(&spaced(p))) } else { None });
    let parts = all.iter().filter_map(|t| if let Term::Part(p) = t { Some(grams(p)) } else { None });
    let starts = all.iter().filter_map(|t| if let Term::Start(p) = t { Some(quoted(p)) } else { None });
    let lists: [(&str, Vec<String>); 4] =
        [(PEOPLE, people.collect()), (WORDS, phrases.collect()), (PARTS, parts.collect()), (STARTS, starts.chain(marks).collect())];
    lists.into_iter().filter(|(_, l)| !l.is_empty()).map(|(sql, l)| Source::Index(sql, l.join(" AND "))).collect()
}

/// Messages that may have at least one of these. Nothing if the indexes cannot tell.
pub(crate) fn holding_any(db: &Connection, any: &[Term]) -> Result<Option<HashSet<i64>>> {
    let mut out = HashSet::new();
    for t in any {
        if matches!(t, Term::Part(p) if p.chars().count() < 3) {
            return Ok(None);
        }
        for s in sources(std::slice::from_ref(t), &[], &[], vec![]) {
            let mut one = db.prepare_cached("SELECT message FROM search_doc WHERE doc = ?")?;
            for d in s.read(db, 0, i64::MAX, i64::MAX)? {
                out.extend(one.query_row([d], |r| r.get::<_, i64>(0)).optional()?);
            }
        }
    }
    Ok(Some(out))
}

/// Calls `take` with numbers from `high` down to `low` until it returns false. It leaves out only what some
/// source does not have, but not all of that.
fn each(db: &Connection, mut s: Vec<Source>, low: i64, mut high: i64, mut take: impl FnMut(i64) -> Result<bool>) -> Result<()> {
    if s.is_empty() {
        s.push(Source::All);
    }
    let mut most = 256;
    // The source with the fewest numbers leads.
    if s.len() > 1 {
        let mut reach = vec![];
        for x in &s {
            let l = x.read(db, low, high, most)?;
            reach.push(if (l.len() as i64) < most { (i64::MIN, l.len()) } else { (l[l.len() - 1], 0) });
        }
        let first = (0..s.len()).min_by_key(|i| reach[*i]).unwrap_or(0);
        s.swap(0, first);
    }
    while low <= high {
        let mut docs = s[0].read(db, low, high, most)?;
        let bottom = if (docs.len() as i64) < most { low } else { docs[docs.len() - 1] };
        for other in &s[1..] {
            // For a few it is quicker to look at the messages.
            if docs.len() <= 256 {
                break;
            }
            let has: HashSet<i64> = other.read(db, bottom, high, i64::MAX)?.into_iter().collect();
            docs.retain(|d| has.contains(d));
        }
        for d in docs {
            if !take(d)? {
                return Ok(());
            }
        }
        high = bottom - 1;
        most = (most * 4).min(16_384);
    }
    Ok(())
}

struct Head {
    message: i64,
    account: i64,
    date: i64,
    sender: String,
    recipients: String,
    subject: String,
    snippet: String,
}
struct File {
    id: i64,
    name: String,
    text: String,
}

impl Store {
    /// A page of results, newest first. `wanted` is asked now and then whether anyone still waits for
    /// this. Nothing comes back once it says no.
    pub fn search(&self, q: &Search, after: Option<i64>, most: usize, wanted: impl Fn() -> bool) -> Result<Found> {
        let (all, from, to) = (terms(&q.text), terms(&q.from), terms(&q.to));
        let nothing = |typed: &str, t: &[Term]| t.is_empty() && !typed.trim().is_empty();
        if nothing(&q.text, &all) || nothing(&q.from, &from) || nothing(&q.to, &to) || most == 0 {
            return Ok(Found::default());
        }
        let db = self.s();
        let ids = |names: &[&str]| -> rusqlite::Result<Vec<i64>> {
            let mut out = vec![];
            for n in names {
                let mut s = db.prepare_cached("SELECT id FROM label WHERE remote_id = ?1 AND (?2 IS NULL OR account = ?2)")?;
                out.extend(s.query_map(params![n, q.account], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?);
            }
            Ok(out)
        };
        let label = q.label.as_deref().map(|l| ids(&[l])).transpose()?;
        let flagged = if q.flagged { Some(ids(&[STARRED])?) } else { None };
        // Spam, trash and drafts are searched only when they are chosen.
        let apart = ids(&APART.into_iter().filter(|a| Some(*a) != q.label.as_deref()).collect::<Vec<_>>())?;
        let carries = |message: i64, labels: &[i64]| -> rusqlite::Result<bool> {
            let mut s = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM membership WHERE message = ? AND label = ?)")?;
            for l in labels {
                if s.query_row([message, *l], |r| r.get(0))? {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let mut head = db.prepare_cached(
            "SELECT m.id, m.account, m.date, coalesce(m.sender, ''), coalesce(m.recipients, ''), coalesce(m.subject, ''), coalesce(m.snippet, '')
             FROM search_doc d CROSS JOIN message m ON m.id = d.message
             WHERE d.doc = ?1 AND (?2 IS NULL OR m.account = ?2) AND (NOT ?3 OR m.unread) AND m.date >= ?5 AND m.date < ?6
                AND (NOT ?4 OR EXISTS(SELECT 1 FROM attachment a WHERE a.message = m.id AND (a.content_id IS NULL OR a.mime NOT LIKE 'image/%')))",
        )?;
        let low = q.after.map_or(0, first_doc);
        let high = q.before.map_or(i64::MAX, |b| first_doc(b) + LATEST * PER_SECOND).min(after.unwrap_or(i64::MAX));
        let mut marks: Vec<String> = q.account.map(all_from).into_iter().collect();
        marks.extend(q.with_files.then(|| WITH_FILES.to_string()));
        let mut from_where = sources(&all, &from, &to, marks);
        // What few messages have is the quickest way to them.
        let mut short = |sql: &str, l: &[i64]| -> rusqlite::Result<()> {
            let mut out: Vec<i64> = vec![];
            let mut s = db.prepare_cached(sql)?;
            for l in l {
                out.extend(s.query_map([*l, SHORT], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?);
                if out.len() as i64 >= SHORT {
                    return Ok(());
                }
            }
            out.sort_unstable_by(|a, b| b.cmp(a));
            out.dedup();
            from_where.push(Source::List(out));
            Ok(())
        };
        for l in label.iter().chain(&flagged) {
            short(
                "SELECT d.doc FROM (SELECT message FROM membership WHERE label = ?1 LIMIT ?2) x CROSS JOIN search_doc d ON d.message = x.message",
                l,
            )?;
        }
        if q.unread {
            let accounts: Vec<i64> =
                db.prepare_cached("SELECT id FROM account")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let sql = "SELECT d.doc FROM (SELECT id FROM message WHERE account = ?1 AND unread = 1 LIMIT ?2) x CROSS JOIN search_doc d ON d.message = x.id";
            short(sql, &accounts)?;
        }
        let mut found = Found::default();
        let mut looked = 0u32;
        each(&db, from_where, low, high, |doc| {
            looked += 1;
            if looked.is_multiple_of(64) && !wanted() {
                found = Found::default();
                return Ok(false);
            }
            let row = head.query_row(
                params![doc, q.account, q.unread, q.with_files, q.after.unwrap_or(i64::MIN), q.before.unwrap_or(i64::MAX)],
                |r| {
                    Ok(Head {
                        message: r.get(0)?,
                        account: r.get(1)?,
                        date: r.get(2)?,
                        sender: r.get(3)?,
                        recipients: r.get(4)?,
                        subject: r.get(5)?,
                        snippet: r.get(6)?,
                    })
                },
            );
            let Some(h) = row.optional()? else { return Ok(true) };
            let fits = |t: &[Term], text: &str| {
                t.is_empty() || {
                    let f = fold(text);
                    t.iter().all(|t| t.is_in(&f))
                }
            };
            if label.as_ref().is_some_and(|l| !matches!(carries(h.message, l), Ok(true)))
                || flagged.as_ref().is_some_and(|l| !matches!(carries(h.message, l), Ok(true)))
                || carries(h.message, &apart)?
                || !fits(&from, &h.sender)
                || !fits(&to, &h.recipients)
            {
                return Ok(true);
            }
            if let Some((file, excerpt)) = place(&db, &h, &all)? {
                if found.hits.len() == most {
                    found.next = Some(doc);
                    return Ok(false);
                }
                found.hits.push(Hit { message: h.message, account: h.account, date: h.date, file, excerpt });
            }
            Ok(true)
        })?;
        Ok(found)
    }

    /// What searches in these accounts may be missing. Accounts where nothing is missing are included.
    pub fn unsearched(&self, account: Option<i64>) -> Result<Vec<Unsearched>> {
        let accounts = self.accounts()?;
        let db = self.s();
        let mut out = vec![];
        for (a, ..) in accounts.into_iter().filter(|a| account.is_none_or(|x| x == a.0)) {
            let n = |sql: &str| -> rusqlite::Result<(i64, Option<i64>)> {
                db.prepare_cached(sql)?.query_row([a], |r| Ok((r.get(0)?, r.get(1)?)))
            };
            let coming = n("SELECT count(*), max(date) FROM message WHERE account = ? AND stage = 1")?;
            let older = n("SELECT count(*), max(date) FROM message WHERE account = ? AND stage = 3")?;
            let (without_text, without_text_until) = (coming.0 + older.0, coming.1.max(older.1));
            let (to_index, to_index_until) = n("SELECT count(*), max(date) FROM search_todo WHERE account = ?")?;
            let (files, files_until) = n("SELECT count(*), max(date) FROM file_todo WHERE account = ?")?;
            out.push(Unsearched {
                account: a,
                unknown: n("SELECT count(*), NULL FROM message WHERE account = ? AND stage = 0")?.0,
                without_text,
                without_text_until,
                older: older.0,
                to_index,
                to_index_until,
                files,
                files_until,
                unreadable_files: n("SELECT count(*), NULL FROM file_text f JOIN message m ON m.id = f.message WHERE f.problem IS NOT NULL AND m.account = ?")?.0,
            });
        }
        Ok(out)
    }

    /// Puts the newest waiting messages into the index, and takes out deleted ones. Returns whether there may be more.
    pub fn index_some(&self) -> Result<bool> {
        let waiting = {
            let db = self.w_sync();
            let mut s = db.prepare_cached(
                "SELECT t.message, t.turn, m.date, coalesce(m.subject, ''), coalesce(m.sender, ''), coalesce(m.recipients, ''), c.text, c.html, m.account
                 FROM search_todo t CROSS JOIN message m ON m.id = t.message LEFT JOIN content c ON c.message = m.id ORDER BY t.date DESC LIMIT 64",
            )?;
            let mut rows = s.query([])?;
            let (mut out, mut size) = (vec![], 0);
            while size < 1_000_000
                && let Some(r) = rows.next()?
            {
                let w = Waiting {
                    message: r.get(0)?,
                    turn: r.get(1)?,
                    date: r.get(2)?,
                    subject: r.get(3)?,
                    sender: r.get(4)?,
                    recipients: r.get(5)?,
                    text: r.get(6)?,
                    html: r.get(7)?,
                    account: r.get(8)?,
                    files: files_of(&db, r.get(0)?)?,
                };
                size += w.text.as_ref().map_or(0, String::len) + w.html.as_ref().map_or(0, String::len);
                size += w.files.iter().map(|f| f.text.len()).sum::<usize>();
                out.push(w);
            }
            out
        };
        let more = !waiting.is_empty();
        // Most of the work happens while others may use the database.
        let ready: Vec<_> = waiting.iter().map(Waiting::fold).collect();
        // In small steps, because a click that saves something has to wait for the step that is under way.
        let mut left = waiting.iter().zip(&ready).peekable();
        while left.peek().is_some() {
            let mut db = self.w_sync();
            let begun = Instant::now();
            let tx = db.transaction()?;
            while begun.elapsed() < STEP
                && let Some((w, f)) = left.next()
            {
                if tx.prepare_cached("DELETE FROM search_todo WHERE message = ? AND turn = ?")?.execute([w.message, w.turn])? == 1 {
                    put(&tx, w, f)?;
                }
            }
            tx.commit()?;
        }
        self.merge_index()?;
        let mut db = self.w_sync();
        let begun = Instant::now();
        let tx = db.transaction()?;
        let gone: Vec<i64> =
            tx.prepare_cached("SELECT doc FROM search_gone LIMIT 500")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for d in &gone {
            take_out(&tx, *d)?;
            tx.prepare_cached("DELETE FROM search_gone WHERE doc = ?")?.execute([d])?;
            if begun.elapsed() >= STEP {
                break;
            }
        }
        tx.commit()?;
        Ok(more || !gone.is_empty())
    }

    /// Joins small parts of the index into larger ones. SQLite would do this by itself, but in pieces of up to
    /// 3,000 pages. On a busy disk nobody else could save for half a minute then.
    fn merge_index(&self) -> Result<()> {
        let mut pages = MERGE.0;
        for t in INDEXES {
            loop {
                let db = self.w_sync();
                let (begun, before) = (Instant::now(), db.total_changes());
                db.prepare_cached(&format!("INSERT INTO {t}({t}, rank) VALUES('merge', ?)"))?.execute([pages])?;
                // One change is this command itself.
                if db.total_changes() - before < 2 {
                    break;
                }
                pages = if begun.elapsed() > STEP { pages / 2 } else { pages * 2 }.clamp(MERGE.1, MERGE.0);
            }
        }
        Ok(())
    }

    // ---- Searching at the service ----

    /// Makes room for messages the service found. Returns those whose header is still missing.
    pub(crate) fn expect(&self, account: i64, ids: &[String]) -> Result<Vec<Todo>> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        let mut out = vec![];
        for id in ids {
            tx.prepare_cached("INSERT OR IGNORE INTO message(account, remote_id) VALUES(?, ?)")?.execute(params![account, id])?;
            // The text is wanted as well, ahead of other mail.
            tx.prepare_cached("UPDATE message SET urgent = 2 WHERE account = ? AND remote_id = ? AND stage < 2")?
                .execute(params![account, id])?;
            let missing = tx
                .prepare_cached(
                    "SELECT m.id, m.stage, a.seq FROM message m JOIN account a ON a.id = m.account
                     WHERE m.account = ? AND m.remote_id = ? AND m.stage = 0",
                )?
                .query_row(params![account, id], |r| Ok(Todo { id: r.get(0)?, remote_id: id.clone(), stage: r.get(1)?, seq: r.get(2)? }))
                .optional()?;
            out.extend(missing);
        }
        tx.commit()?;
        Ok(out)
    }
    /// Those of the service's results that fit the filters, newest first.
    pub(crate) fn fitting(&self, account: i64, ids: &[String], q: &Search) -> Result<Vec<i64>> {
        if q.account.is_some_and(|a| a != account) {
            return Ok(vec![]);
        }
        let db = self.w();
        let mut s = db.prepare_cached(
            "SELECT m.id, m.date FROM message m WHERE m.account = ?1 AND m.remote_id = ?2 AND m.stage > 0
                AND m.date >= coalesce(?3, m.date) AND (?4 IS NULL OR m.date < ?4) AND (NOT ?5 OR m.unread)
                AND (?6 IS NULL OR ?6 IN (SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id))
                AND (NOT ?7 OR 'STARRED' IN (SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id))
                AND NOT EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label
                    WHERE x.message = m.id AND l.remote_id IN ('SPAM', 'TRASH', 'DRAFT') AND l.remote_id IS NOT ?6)",
        )?;
        let mut out: Vec<(i64, i64)> = vec![];
        for id in ids {
            let r = s.query_row(params![account, id, q.after, q.before, q.unread, q.label, q.flagged], |r| Ok((r.get(1)?, r.get(0)?)));
            out.extend(r.optional()?);
        }
        out.sort_unstable();
        Ok(out.into_iter().rev().map(|(_, m)| m).collect())
    }

    // ---- The text of attachments ----

    /// The next attachment to read for searching: its ID, and its contents if they are already here.
    /// Whatever cannot be read anyway is settled along the way.
    pub(crate) fn next_file(&self, account: i64) -> Result<Option<NextFile>> {
        let mut db = self.w_sync();
        // Messages come first. Those that were set aside do not count.
        let busy = "SELECT EXISTS(SELECT 1 FROM message WHERE account = ? AND stage < 2 AND retry_at IS NULL)";
        if db.prepare_cached(busy)?.query_row([account], |r| r.get(0))? {
            return Ok(None);
        }
        let mut begun = Instant::now();
        let mut tx = db.transaction()?;
        let mut next = None;
        for _ in 0..200 {
            if begun.elapsed() >= STEP {
                // Others go first.
                tx.commit()?;
                drop(db);
                db = self.w_sync();
                begun = Instant::now();
                tx = db.transaction()?;
            }
            let found = tx
                .prepare_cached(
                    "SELECT a.id, a.name, a.mime, a.size, t.tries, a.data FROM file_todo t CROSS JOIN attachment a ON a.id = t.attachment
                     WHERE t.account = ?1 AND t.retry_at <= ?2 ORDER BY t.date DESC LIMIT 1",
                )?
                .query_row([account, now_ms()], |r| {
                    let (name, mime): (String, String) = (r.get(1)?, r.get(2)?);
                    Ok((
                        NextFile { id: r.get(0)?, kind: files::kind(&name, &mime), data: r.get(5)? },
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })
                .optional()?;
            let Some((f, size, tries)) = found else { break };
            let problem = match f.kind {
                None => Some("InWatch cannot read this kind of file"),
                Some(_) if size > files::LARGEST => Some("The file is too large to search"),
                // Each try is counted before it begins. If reading it ends the program, that must not repeat forever.
                Some(_) if tries >= 5 => Some("The file could not be read"),
                Some(_) => None,
            };
            if let Some(p) = problem {
                settle_file(&tx, f.id, "", Some(p))?;
                continue;
            }
            tx.prepare_cached("UPDATE file_todo SET tries = tries + 1, retry_at = ?1 + (60000 << tries) WHERE attachment = ?2")?
                .execute([now_ms(), f.id])?;
            next = Some(f);
            break;
        }
        tx.commit()?;
        Ok(next)
    }
    pub(crate) fn save_file_text(&self, id: i64, t: &files::Text) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        settle_file(&tx, id, &t.text, t.problem.as_deref())?;
        tx.commit()?;
        Ok(())
    }
    /// The file is here and about to be read. If that ends the program, it gets only one more try.
    pub(crate) fn file_reading(&self, id: i64) -> Result<()> {
        self.w_sync().execute("UPDATE file_todo SET tries = max(tries, 4), retry_at = 0 WHERE attachment = ?", [id])?;
        Ok(())
    }
    /// A problem with the whole account says nothing about this file.
    pub(crate) fn file_not_tried(&self, id: i64) -> Result<()> {
        self.w_sync().execute("UPDATE file_todo SET tries = tries - 1, retry_at = 0 WHERE attachment = ?", [id])?;
        Ok(())
    }
}

pub(crate) struct NextFile {
    pub id: i64,
    pub kind: Option<files::Kind>,
    pub data: Option<Vec<u8>>,
}

fn settle_file(tx: &Transaction, id: i64, text: &str, problem: Option<&str>) -> Result<()> {
    // Unless old mail was left at the service while the file was being read. See keep.rs.
    tx.prepare_cached(
        "INSERT OR REPLACE INTO file_text SELECT a.id, a.message, ?2, ?3 FROM attachment a JOIN message m ON m.id = a.message
         WHERE a.id = ?1 AND m.stage <> 3",
    )?
    .execute(params![id, text, problem])?;
    tx.prepare_cached("DELETE FROM file_todo WHERE attachment = ?")?.execute([id])?;
    Ok(())
}

fn files_of(db: &Connection, message: i64) -> rusqlite::Result<Vec<File>> {
    let mut s = db.prepare_cached(
        "SELECT a.id, a.name, coalesce(f.text, '') FROM attachment a LEFT JOIN file_text f ON f.attachment = a.id
         WHERE a.message = ? AND (a.content_id IS NULL OR a.mime NOT LIKE 'image/%') ORDER BY a.id",
    )?;
    s.query_map([message], |r| Ok(File { id: r.get(0)?, name: r.get(1)?, text: r.get(2)? }))?.collect()
}

struct Waiting {
    message: i64,
    account: i64,
    turn: i64,
    date: i64,
    subject: String,
    sender: String,
    recipients: String,
    text: Option<String>,
    html: Option<String>,
    files: Vec<File>,
}
struct Ready {
    subject: String,
    sender: String,
    recipients: String,
    body: String,
    files: String,
    starts: String,
}
impl Waiting {
    fn fold(&self) -> Ready {
        let files: Vec<String> = self.files.iter().flat_map(|f| [fold(&f.name), fold(&f.text)]).collect();
        let mut out = Ready {
            starts: String::new(),
            subject: fold(&self.subject),
            sender: fold(&self.sender),
            recipients: fold(&self.recipients),
            body: fold(&readable(self.text.as_deref(), self.html.as_deref())),
            files: files.join("\n"),
        };
        let mut starts: HashSet<&str> = HashSet::new();
        for t in [&out.subject, &out.sender, &out.recipients, &out.body, &out.files] {
            for w in words(t).map(|r| &t[r]) {
                let end = |n| w.char_indices().nth(n).map_or(w.len(), |(i, _)| i);
                starts.extend([&w[..end(1)], &w[..end(2)]]);
            }
        }
        let mut starts: Vec<String> = starts.into_iter().map(Into::into).collect();
        starts.push(all_from(self.account));
        starts.extend((!self.files.is_empty()).then(|| WITH_FILES.to_string()));
        out.starts = starts.join(" ");
        out
    }
}

fn take_out(tx: &Transaction, doc: i64) -> Result<()> {
    for t in INDEXES {
        tx.prepare_cached(&format!("DELETE FROM {t} WHERE rowid = ?"))?.execute([doc])?;
    }
    Ok(())
}

fn put(tx: &Transaction, w: &Waiting, f: &Ready) -> Result<()> {
    let old: Option<i64> =
        tx.prepare_cached("SELECT doc FROM search_doc WHERE message = ?")?.query_row([w.message], |r| r.get(0)).optional()?;
    let first = first_doc(w.date);
    let doc = match old {
        Some(d) if (first..first + PER_SECOND).contains(&d) => d,
        _ => {
            let mut taken = tx.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM search_doc WHERE doc = ?1) OR EXISTS(SELECT 1 FROM search_gone WHERE doc = ?1)",
            )?;
            let (mut d, mut tries, mut room) = (first + w.date.rem_euclid(1000) * PER_SECOND / 1000, 0, PER_SECOND);
            while taken.query_row([d], |r| r.get(0))? {
                // Thousands of messages can have the same date, for example after an import. They spread out.
                tries += 1;
                if tries % 32 == 0 {
                    room = (room * 8).min(LATEST * PER_SECOND);
                }
                d = first + (w.message.wrapping_mul(7_046_029_254_386_353_131).wrapping_add(tries * 2_654_435_761) >> 7).rem_euclid(room);
            }
            tx.prepare_cached("INSERT OR REPLACE INTO search_doc(doc, message) VALUES(?, ?)")?.execute([d, w.message])?;
            d
        }
    };
    if let Some(o) = old {
        take_out(tx, o)?;
    }
    let people = format!("{}\n{}", f.sender, f.recipients);
    tx.prepare_cached("INSERT INTO search_words(rowid, subject, people, body, files) VALUES(?, ?, ?, ?, ?)")?.execute(params![
        doc,
        spaced(&f.subject),
        spaced(&people),
        spaced(&f.body),
        spaced(&f.files)
    ])?;
    let all = [&f.subject, &people, &f.body, &f.files].map(String::as_str).join("\n");
    tx.prepare_cached("INSERT INTO search_parts(rowid, text) VALUES(?, ?)")?.execute(params![doc, all])?;
    tx.prepare_cached("INSERT INTO search_starts(rowid, text) VALUES(?, ?)")?.execute(params![doc, f.starts])?;
    tx.prepare_cached("INSERT INTO search_people(rowid, sender, recipients) VALUES(?, ?, ?)")?.execute(params![
        doc,
        f.sender,
        f.recipients
    ])?;
    Ok(())
}

/// Checks a candidate and finds the text to show for it. Nothing if it does not fit after all, because
/// the index of parts only knows which three-letter pieces a message has, not their order.
fn place(db: &Connection, h: &Head, all: &[Term]) -> Result<Option<(Option<InFile>, Vec<Piece>)>> {
    let preview = || mark_terms(all, &plain(&h.snippet));
    let top = fold(&[h.subject.as_str(), &h.sender, &h.recipients].join("\n"));
    let mut missing: Vec<&Term> = all.iter().filter(|t| !t.is_in(&top)).collect();
    if missing.is_empty() {
        return Ok(Some((None, preview())));
    }
    let content: Option<(Option<String>, Option<String>)> = db
        .prepare_cached("SELECT text, html FROM content WHERE message = ?")?
        .query_row([h.message], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let body = content.map(|(t, h)| readable(t.as_deref(), h.as_deref())).unwrap_or_default();
    let folded = fold(&body);
    let in_body = missing.iter().copied().find(|t| t.is_in(&folded));
    missing.retain(|t| !t.is_in(&folded));
    if missing.is_empty() {
        let first = in_body.expect("it was missing above and is here now");
        return Ok(Some((None, excerpt(&body, first, all).1)));
    }
    let mut best: Option<(usize, File, String)> = None;
    let mut left: HashSet<usize> = (0..missing.len()).collect();
    for f in files_of(db, h.message)? {
        let text = [fold(&f.name), fold(&f.text)].join("\n");
        let has: Vec<usize> = (0..missing.len()).filter(|i| missing[*i].is_in(&text)).collect();
        for i in &has {
            left.remove(i);
        }
        if has.len() > best.as_ref().map_or(0, |b| b.0) {
            best = Some((has.len(), f, text));
        }
    }
    // Whole words were found by the index itself, which may split rare scripts a little differently.
    if left.iter().any(|i| matches!(missing[*i], Term::Part(_))) {
        return Ok(None);
    }
    let Some((_, f, text)) = best else { return Ok(Some((None, preview()))) };
    let first = missing.iter().find(|t| t.is_in(&text)).expect("this file has at least one");
    let mut file = InFile { attachment: f.id, name: crate::text::plain_name(&f.name), page: None };
    if !first.is_in(&fold(&f.text)) {
        return Ok(Some((Some(file), preview()))); // It is in the name.
    }
    let (before, pieces) = excerpt(&f.text, first, all);
    if f.text.contains(PAGE) {
        file.page = Some(before + 1);
    }
    Ok(Some((Some(file), pieces)))
}

/// The surroundings of the first match, and the number of page breaks before it.
fn excerpt(text: &str, first: &Term, all: &[Term]) -> (u32, Vec<Piece>) {
    let m = Mapped::new(text);
    let Some(hit) = first.find(&m.folded, 0) else { return (0, vec![]) };
    let hit = m.origin(&hit);
    let t = m.composed();
    let pages = t[..hit.start].matches(PAGE).count() as u32;
    let mut start = t[..hit.start].char_indices().rev().take(50).last().map_or(hit.start, |(i, _)| i);
    if let Some(p) = t[start..hit.start].rfind(PAGE) {
        start += p + 1;
    } else if start > 0 {
        // Begin with a whole word.
        start += t[start..hit.start].find(char::is_whitespace).unwrap_or(0);
    }
    let end = t[hit.end..].char_indices().nth(150).map_or(t.len(), |(i, _)| hit.end + i);
    let end = t[hit.end..end].find(PAGE).map_or(end, |p| hit.end + p);
    let cut = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = cut(&t[start..end]);
    if start > 0 && !t[..start].ends_with(PAGE) {
        s.insert(0, '…');
    }
    if end < t.len() {
        s.push('…');
    }
    (pages, mark_terms(all, &s))
}

/// Keeps the search index up to date for all accounts. Dropping it stops the work, which continues next time.
pub struct Indexer {
    _job: StopOnDrop,
}
impl Indexer {
    /// `pause` is the wait between looks when nothing is left to do.
    pub fn start(store: Arc<Store>, pause: Duration) -> Self {
        Indexer {
            _job: StopOnDrop(tokio::spawn(async move {
                loop {
                    let st = store.clone();
                    let more = tokio::task::spawn_blocking(move || st.index_some()).await;
                    match more {
                        // A short breath, so that indexing a large mailbox never keeps the computer busy alone.
                        Ok(Ok(true)) => tokio::time::sleep(Duration::from_millis(5)).await,
                        Ok(Ok(false)) => tokio::time::sleep(pause).await,
                        _ => tokio::time::sleep(pause * 10).await,
                    }
                }
            })),
        }
    }
}
