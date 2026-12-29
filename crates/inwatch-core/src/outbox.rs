//! Sending. A message is on disk before Send reports success, and every step it takes is recorded,
//! so an interruption at any point leads to exactly one copy or a question for the person.
//!
//! ```text
//! draft -> queued -> submitting -> accepted -> confirmed
//!             |           |
//!           failed    uncertain
//! ```
//! `submitting` is recorded before the request that sends. From then on, nothing is sent again until
//! the server has shown that the first attempt did not go through (SEND-2).
use crate::{
    compose::{Draft, File, Original, Reply, new_message_id, reply},
    provider::{Error, Identity, SendProvider},
    store::{Result, Store, StoreError, now_ms},
    sync::StopOnDrop,
};
use rusqlite::{OptionalExtension, Row, params};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinSet;

/// A message that is not accepted within this time gets a visible notice (SEND-4 allows 60 s).
const NOTICE_AFTER: i64 = 30_000;
/// A message sent this long after its time gets a notice that says so.
const LATE: i64 = 5 * 60_000;

#[derive(Clone, Debug)]
pub struct Config {
    /// First wait after a failed attempt. It doubles each time.
    pub retry: Duration,
    /// Longest wait between attempts.
    pub retry_most: Duration,
    /// How long to look for a message whose draft is gone before asking the person (SEND-3).
    pub settle: Duration,
    /// Time between checks that sending would work (SEND-6).
    pub check: Duration,
    /// Messages sent at once. One slow message must not hold up the others.
    pub parallel: usize,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            retry: Duration::from_secs(2),
            retry_most: Duration::from_secs(60),
            settle: Duration::from_secs(120),
            check: Duration::from_secs(15 * 60),
            parallel: 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Draft,
    /// Waiting for its time or its turn. The person can still take it back.
    Queued,
    /// The server may have it. InWatch is finding out.
    Submitting,
    /// The server took it.
    Accepted,
    /// It is in the Sent folder.
    Confirmed,
    /// The server will not take it as it is.
    Failed,
    /// The server cannot say whether it was sent. The person decides.
    Uncertain,
}
impl State {
    fn read(s: &str) -> Self {
        match s {
            "draft" => State::Draft,
            "queued" => State::Queued,
            "submitting" => State::Submitting,
            "accepted" => State::Accepted,
            "confirmed" => State::Confirmed,
            "failed" => State::Failed,
            _ => State::Uncertain,
        }
    }
    pub fn is_sent(self) -> bool {
        matches!(self, State::Accepted | State::Confirmed)
    }
}

/// What the person should know about a message, and what they can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub reason: String,
    pub next_step: &'static str,
}

#[derive(Debug, Clone)]
pub struct Outgoing {
    pub id: i64,
    pub account: i64,
    pub state: State,
    pub draft: Draft,
    pub message_id: Option<String>,
    pub send_at: Option<i64>,
    pub accepted_at: Option<i64>,
    /// The person asked for it back and InWatch is making sure it was not sent.
    pub taking_back: bool,
    pub notice: Option<Notice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub id: i64,
    pub name: String,
    pub mime: String,
    pub content_id: Option<String>,
    pub size: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakenBack {
    /// It is a draft again, or gone if it was thrown away. It will not be sent.
    Done,
    /// It may be on its way. It comes back only once the server shows that it was not sent.
    Checking,
    AlreadySent,
}

#[derive(Debug)]
pub enum SendError {
    /// Something the person can correct.
    Correct(String),
    Store(StoreError),
}
impl<E: Into<StoreError>> From<E> for SendError {
    fn from(e: E) -> Self {
        SendError::Store(e.into())
    }
}
impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Correct(e) => f.write_str(e),
            SendError::Store(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for SendError {}

/// Whether sending works, separately from receiving (SEND-6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendStatus {
    pub last_ok: Option<i64>,
    pub problem: Option<String>,
}

fn notice(r: &Row, state: State, now: i64) -> rusqlite::Result<Option<Notice>> {
    let (send_at, accepted): (Option<i64>, Option<i64>) = (r.get("send_at")?, r.get("accepted_at")?);
    let (error, problem): (Option<String>, Option<String>) = (r.get("error")?, r.get("send_problem")?);
    let n = |reason: String, next_step| Ok(Some(Notice { reason, next_step }));
    let waited = send_at.map_or(0, |t| now - t);
    match state {
        State::Failed => n(error.unwrap_or("The mail service refused this message".into()), "Correct it and send it again."),
        State::Uncertain => n(
            "The mail service cannot say whether this was sent.".into(),
            "Check with the recipient or in Sent, then choose Send Again or Mark as Sent.",
        ),
        State::Queued | State::Submitting if waited >= 0 && problem.is_some() => {
            n(problem.unwrap_or_default(), "It is saved here and will be sent once this is fixed. You can also take it back.")
        }
        State::Queued | State::Submitting if waited >= NOTICE_AFTER => n(
            error.unwrap_or("The mail service has not answered yet".into()),
            "It is saved here and InWatch keeps trying. You can also take it back.",
        ),
        State::Accepted | State::Confirmed if accepted.zip(send_at).is_some_and(|(a, s)| a - s > LATE) => {
            n("This was sent later than planned, because InWatch was closed or offline.".into(), "")
        }
        _ => Ok(None),
    }
}

/// One message as the worker sees it.
struct Work {
    state: State,
    message_id: String,
    thread: Option<String>,
    remote_draft: Option<String>,
    remote_id: Option<String>,
    saves: i64,
    cancel: bool,
    missing_since: Option<i64>,
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("plain data")
}

impl Store {
    // ---- Writing ----

    pub fn new_draft(&self, account: i64, d: &Draft) -> Result<i64> {
        let db = self.durable();
        db.execute("INSERT INTO outgoing(account, draft, changed) VALUES(?, ?, ?)", params![account, json(d), now_ms()])?;
        Ok(db.last_insert_rowid())
    }
    /// Returns false, changing nothing, if the message is no longer a draft.
    pub fn save_draft(&self, id: i64, d: &Draft) -> Result<bool> {
        let n = self
            .durable()
            .execute("UPDATE outgoing SET draft = ?, changed = ? WHERE id = ? AND state = 'draft'", params![json(d), now_ms(), id])?;
        Ok(n == 1)
    }
    pub fn add_file(&self, draft: i64, f: &File) -> Result<Option<i64>> {
        let db = self.durable();
        let n = db.execute(
            "INSERT INTO outgoing_file(outgoing, name, mime, content_id, data) SELECT id, ?, ?, ?, ? FROM outgoing WHERE id = ? AND state = 'draft'",
            params![f.name, f.mime, f.content_id, f.data, draft],
        )?;
        Ok((n == 1).then(|| db.last_insert_rowid()))
    }
    pub fn remove_file(&self, file: i64) -> Result<bool> {
        let n = self
            .durable()
            .execute("DELETE FROM outgoing_file WHERE id = ? AND outgoing IN (SELECT id FROM outgoing WHERE state = 'draft')", [file])?;
        Ok(n == 1)
    }
    pub fn files(&self, outgoing: i64) -> Result<Vec<(i64, File)>> {
        files(&self.r(), outgoing)
    }
    /// The attachments without their data.
    pub fn file_list(&self, outgoing: i64) -> Result<Vec<FileInfo>> {
        let db = self.r();
        let mut s =
            db.prepare_cached("SELECT id, name, mime, content_id, length(data) FROM outgoing_file WHERE outgoing = ? ORDER BY id")?;
        Ok(s.query_map([outgoing], |r| {
            Ok(FileInfo { id: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, content_id: r.get(3)?, size: r.get(4)? })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub fn file_data(&self, file: i64) -> Result<Option<Vec<u8>>> {
        Ok(self.r().query_row("SELECT data FROM outgoing_file WHERE id = ?", [file], |r| r.get(0)).optional()?)
    }
    /// Gives a draft to another account, because its From address belongs there. The conversation it
    /// would join does not exist in that account.
    pub fn move_draft(&self, id: i64, account: i64) -> Result<bool> {
        let n = self.durable().execute(
            "UPDATE outgoing SET account = ?1, draft = json_remove(draft, '$.thread') WHERE id = ?2 AND state = 'draft' AND account <> ?1",
            [account, id],
        )?;
        Ok(n == 1)
    }
    /// Copies a message in any state into a new draft (SEND-7).
    pub fn copy_to_draft(&self, id: i64) -> Result<Option<i64>> {
        let mut db = self.durable();
        let tx = db.transaction()?;
        let n = tx
            .execute("INSERT INTO outgoing(account, draft, changed) SELECT account, draft, ? FROM outgoing WHERE id = ?", [now_ms(), id])?;
        if n == 0 {
            return Ok(None);
        }
        let new = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO outgoing_file(outgoing, name, mime, content_id, data)
             SELECT ?, name, mime, content_id, data FROM outgoing_file WHERE outgoing = ? ORDER BY id",
            [new, id],
        )?;
        tx.commit()?;
        Ok(Some(new))
    }

    pub fn identities(&self, account: i64) -> Result<Vec<Identity>> {
        let db = self.r();
        let mut s =
            db.prepare_cached("SELECT address, name, signature, main FROM identity WHERE account = ? ORDER BY main DESC, address")?;
        Ok(s.query_map([account], |r| Ok(Identity { address: r.get(0)?, name: r.get(1)?, signature: r.get(2)?, default: r.get(3)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }
    fn set_identities(&self, account: i64, l: &[Identity]) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM identity WHERE account = ?", [account])?;
        for i in l {
            tx.execute(
                "INSERT OR REPLACE INTO identity VALUES(?, ?, ?, ?, ?)",
                params![account, i.address, i.name, i.signature, i.default],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Starts a reply to a downloaded message. Returns `None` while its header is still on the way:
    /// it has then been moved to the front of the queue, so ask again shortly.
    pub fn reply_to(&self, message: i64, how: Reply) -> Result<Option<i64>> {
        let row = self
            .r()
            .query_row(
                "SELECT account, stage > 0 AND reply_to IS NOT NULL, coalesce(sender, ''), coalesce(reply_to, ''), coalesce(recipients, ''),
                    coalesce(subject, ''), coalesce(message_id, ''), coalesce(refs, ''), thread FROM message WHERE id = ?",
                [message],
                |r| {
                    let o = Original {
                        from: r.get(2)?,
                        reply_to: r.get(3)?,
                        to: r.get(4)?,
                        subject: r.get(5)?,
                        message_id: r.get(6)?,
                        references: r.get(7)?,
                        thread: r.get(8)?,
                    };
                    Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?, o))
                },
            )
            .optional()?;
        let Some((account, ready, o)) = row else { return Ok(None) };
        if !ready {
            self.w().execute("UPDATE message SET stage = 0, urgent = 2, retry_at = NULL WHERE id = ?", [message])?;
            self.headers_wanted.send_replace(());
            return Ok(None);
        }
        let mut mine = self.identities(account)?;
        if mine.is_empty() {
            mine.push(Identity { address: self.address(account)?, default: true, ..Identity::default() });
        }
        self.new_draft(account, &reply(&o, how, &mine)).map(Some)
    }
    /// Starts passing a message on, without its text and attachments. Returns `None` like `reply_to`.
    pub fn forward(&self, message: i64) -> Result<Option<i64>> {
        let Some(id) = self.reply_to(message, Reply::Sender)? else { return Ok(None) };
        // The same address as a reply, but to nobody yet and as a conversation of its own.
        let subject: String = self.r().query_row("SELECT coalesce(subject, '') FROM message WHERE id = ?", [message], |r| r.get(0))?;
        if let Some(o) = self.outgoing(id)? {
            let forwarded = subject.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("fwd:"));
            let subject = if forwarded { subject } else { format!("Fwd: {}", subject.trim()) };
            self.save_draft(id, &Draft { from: o.draft.from, subject, ..Draft::default() })?;
        }
        Ok(Some(id))
    }
    fn address(&self, account: i64) -> Result<String> {
        Ok(self.r().query_row("SELECT address FROM account WHERE id = ?", [account], |r| r.get(0))?)
    }

    // ---- What the person can do with a message ----

    /// Hands a draft over for sending at `send_at`. For undo, pass a time a few seconds ahead. Once
    /// this returns `Ok`, the finished message is on disk and will be sent (SEND-1).
    pub fn send(&self, id: i64, send_at: i64) -> std::result::Result<(), SendError> {
        self.queue(id, send_at, "draft")
    }
    /// Gives a waiting message another time, or sends it right away. Returns false if it is already on its way.
    pub fn reschedule(&self, id: i64, send_at: i64) -> std::result::Result<bool, SendError> {
        match self.queue(id, send_at, "queued") {
            Ok(()) => Ok(true),
            Err(SendError::Correct(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// `from` is the state it must be in. The date in the message is the time it is sent, so it is built anew.
    fn queue(&self, id: i64, send_at: i64, from: &str) -> std::result::Result<(), SendError> {
        let state = from;
        let gone = || SendError::Correct("This message is no longer a draft".into());
        let (account, d) = {
            let db = self.r();
            let q = "SELECT account, draft FROM outgoing WHERE id = ? AND state = ? AND saves = 0";
            db.query_row(q, params![id, state], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).optional()?.ok_or_else(gone)?
        };
        let draft: Draft = serde_json::from_str(&d).map_err(|e| SendError::Correct(e.to_string()))?;
        let mine = self.identities(account)?;
        let from = &draft.from.address;
        let allowed = if mine.is_empty() {
            self.address(account)?.eq_ignore_ascii_case(from)
        } else {
            mine.iter().any(|i| i.address.eq_ignore_ascii_case(from))
        };
        if !allowed {
            // The server would put another address in its place without saying so.
            return Err(SendError::Correct(format!("This account cannot send from \"{from}\"")));
        }
        let files: Vec<File> = self.files(id)?.into_iter().map(|(_, f)| f).collect();
        let message_id = new_message_id(from);
        let raw = draft.build(&files, &message_id, send_at).map_err(SendError::Correct)?;
        // Only if it is still the draft that was just built.
        let n = self.durable().execute(
            "UPDATE outgoing SET state = 'queued', message_id = ?, raw = ?, send_at = ?, remote_draft = NULL, saves = 0, cancel = 0,
                missing_since = NULL, tries = 0, next_try = NULL, error = NULL, accepted_at = NULL, remote_id = NULL
             WHERE id = ? AND state = ? AND saves = 0 AND draft = ? AND (SELECT count(*) FROM outgoing_file WHERE outgoing = outgoing.id) = ?",
            params![message_id, raw, send_at, id, state, d, files.len() as i64],
        )?;
        self.outgoing_changed.send_replace(());
        if n == 1 { Ok(()) } else { Err(gone()) }
    }

    /// Undoes Send, or returns an unsent message to Drafts. Works offline (SEND-7).
    pub fn take_back(&self, id: i64) -> Result<TakenBack> {
        self.withdraw(id, 1)
    }
    /// Throws away a draft or an unsent message.
    pub fn discard(&self, id: i64) -> Result<TakenBack> {
        self.withdraw(id, 2)
    }
    fn withdraw(&self, id: i64, how: i64) -> Result<TakenBack> {
        let mut db = self.durable();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let state: Option<String> = tx.query_row("SELECT state FROM outgoing WHERE id = ?", [id], |r| r.get(0)).optional()?;
        let r = match state.as_deref().map(State::read) {
            None => TakenBack::Done,
            Some(s) if s.is_sent() => TakenBack::AlreadySent,
            Some(State::Submitting) => {
                tx.execute("UPDATE outgoing SET cancel = ?, next_try = NULL WHERE id = ?", [how, id])?;
                TakenBack::Checking
            }
            Some(_) => {
                back_to_draft(&tx, id, how == 2)?;
                TakenBack::Done
            }
        };
        tx.commit()?;
        self.outgoing_changed.send_replace(());
        Ok(r)
    }
    /// Sends an uncertain message again. The person has decided that it did not arrive.
    pub fn send_again(&self, id: i64) -> Result<bool> {
        // The same permanent ID lets the recipient's mail program recognise a second copy.
        let n = self.durable().execute(
            "UPDATE outgoing SET state = 'queued', remote_draft = NULL, saves = 0, missing_since = NULL, tries = 0, next_try = NULL, error = NULL
             WHERE id = ? AND state = 'uncertain'",
            [id],
        )?;
        self.outgoing_changed.send_replace(());
        Ok(n == 1)
    }
    /// The person has seen that an uncertain message was sent.
    pub fn mark_sent(&self, id: i64) -> Result<bool> {
        let id_of = "SELECT message_id FROM outgoing WHERE id = ? AND state = 'uncertain'";
        let found: Option<String> = self.r().query_row(id_of, [id], |r| r.get(0)).optional()?;
        match found {
            Some(m) => self.confirm(id, &m),
            None => Ok(false),
        }
    }

    // ---- What the interface shows ----

    pub fn outgoing(&self, id: i64) -> Result<Option<Outgoing>> {
        let db = self.r();
        let q = format!("{OUTGOING} WHERE o.id = ?");
        Ok(db.prepare_cached(&q)?.query_row([id], |r| outgoing_row(r, now_ms())).optional()?)
    }
    /// Everything not yet confirmed, drafts included, as of a moment in time.
    pub fn outbox(&self, account: i64, now: i64) -> Result<Vec<Outgoing>> {
        let db = self.r();
        let mut s = db.prepare_cached(&format!("{OUTGOING} WHERE o.account = ? AND o.state <> 'confirmed' ORDER BY o.id"))?;
        Ok(s.query_map([account], |r| outgoing_row(r, now))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn send_status(&self, account: i64) -> Result<SendStatus> {
        Ok(self.r().query_row("SELECT send_ok, send_problem FROM account WHERE id = ?", [account], |r| {
            Ok(SendStatus { last_ok: r.get(0)?, problem: r.get(1)? })
        })?)
    }

    // ---- Steps taken by the worker. Each one applies only if the message has not moved on. ----

    fn due(&self, account: i64, limit: usize) -> Result<Vec<i64>> {
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT id FROM outgoing WHERE account = ?1 AND state NOT IN ('draft', 'confirmed') AND state <> 'failed'
                AND (state <> 'queued' OR send_at <= ?2) AND coalesce(next_try, 0) <= ?2 ORDER BY send_at, id LIMIT ?3",
        )?;
        Ok(s.query_map(params![account, now_ms(), limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    fn next_due(&self, account: i64) -> Result<Option<i64>> {
        Ok(self
            .r()
            .prepare_cached(
                "SELECT min(max(CASE state WHEN 'queued' THEN send_at ELSE 0 END, coalesce(next_try, 0))) FROM outgoing
                 WHERE account = ? AND state NOT IN ('draft', 'confirmed') AND state <> 'failed'",
            )?
            .query_row([account], |r| r.get(0))?)
    }
    fn work(&self, id: i64) -> Result<Option<Work>> {
        // Read on the writing side, so that it includes everything committed so far.
        let row = self
            .w()
            .prepare_cached(
                "SELECT state, message_id, json_extract(draft, '$.thread'), remote_draft, remote_id, saves, cancel > 0, missing_since
                 FROM outgoing WHERE id = ? AND state NOT IN ('draft', 'confirmed', 'failed')",
            )?
            .query_row([id], |r| {
                Ok(Work {
                    state: State::read(&r.get::<_, String>(0)?),
                    message_id: r.get(1)?,
                    thread: r.get(2)?,
                    remote_draft: r.get(3)?,
                    remote_id: r.get(4)?,
                    saves: r.get(5)?,
                    cancel: r.get(6)?,
                    missing_since: r.get(7)?,
                })
            })
            .optional()?;
        Ok(row)
    }
    fn raw(&self, id: i64) -> Result<Vec<u8>> {
        Ok(self.r().query_row("SELECT raw FROM outgoing WHERE id = ?", [id], |r| r.get(0))?)
    }
    /// Runs one conditional update. Returns whether the message was still where the caller thought.
    fn step(&self, sql: &str, args: impl rusqlite::Params) -> Result<bool> {
        Ok(self.w().prepare_cached(sql)?.execute(args)? == 1)
    }
    fn draft_saved(&self, account: i64, id: i64, m: &str, remote: &str) -> Result<bool> {
        let kept =
            self.step("UPDATE outgoing SET remote_draft = ? WHERE id = ? AND message_id = ? AND state = 'queued'", params![remote, id, m])?;
        if !kept {
            // Taken back while the draft was on its way to the server.
            self.w().execute(
                "INSERT INTO spare_draft(message_id, account, remote_id, since) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT DO UPDATE SET remote_id = ?3, next_try = 0",
                params![m, account, remote, now_ms()],
            )?;
        }
        Ok(kept)
    }
    /// The point of no return. It must be on disk before the request that sends.
    fn begin_submitting(&self, id: i64, m: &str) -> Result<bool> {
        let n = self.durable().execute(
            "UPDATE outgoing SET state = 'submitting', missing_since = NULL WHERE id = ? AND message_id = ? AND state = 'queued'",
            params![id, m],
        )?;
        Ok(n == 1)
    }
    fn accept(&self, id: i64, m: &str, remote: &str) -> Result<bool> {
        self.step(
            "UPDATE outgoing SET state = 'accepted', remote_id = ?, accepted_at = ?, cancel = 0, tries = 0, next_try = NULL, error = NULL
             WHERE id = ? AND message_id = ? AND state IN ('submitting', 'uncertain')",
            params![remote, now_ms(), id, m],
        )
    }
    /// Done. The Sent folder now has the message, so the copy here is dropped.
    fn confirm(&self, id: i64, m: &str) -> Result<bool> {
        let mut db = self.w();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // A lost answer while saving can leave a second draft behind, and one while sending the first.
        tx.execute(
            "INSERT OR IGNORE INTO spare_draft(message_id, account, remote_id, since)
             SELECT message_id, account, iif(state = 'uncertain', remote_draft, NULL), ? FROM outgoing
             WHERE id = ? AND message_id = ? AND (state = 'uncertain' OR state = 'accepted' AND saves > 1)",
            params![now_ms(), id, m],
        )?;
        let n = tx.execute(
            "UPDATE outgoing SET state = 'confirmed', raw = NULL, accepted_at = coalesce(accepted_at, ?), next_try = NULL, error = NULL
             WHERE id = ? AND message_id = ? AND state IN ('accepted', 'uncertain')",
            params![now_ms(), id, m],
        )?;
        if n == 1 {
            tx.execute("DELETE FROM outgoing_file WHERE outgoing = ?", [id])?;
        }
        tx.commit()?;
        Ok(n == 1)
    }
    /// The server proved that an attempt did not send. Honors a request to take the message back.
    fn not_sent(&self, id: i64, m: &str, e: Option<&str>, failed: bool) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let q = "SELECT cancel FROM outgoing WHERE id = ? AND message_id = ? AND state IN ('queued', 'submitting')";
        match tx.query_row(q, params![id, m], |r| r.get::<_, i64>(0)).optional()? {
            None => {}
            Some(0) => {
                let state = if failed { "failed" } else { "queued" };
                tx.execute("UPDATE outgoing SET state = ?, error = ? WHERE id = ?", params![state, e, id])?;
            }
            Some(how) => back_to_draft(&tx, id, how == 2)?,
        }
        tx.commit()?;
        Ok(())
    }
    fn try_later(&self, id: i64, m: &str, e: Option<&str>, cfg: &Config, most: Duration) -> Result<()> {
        self.step(
            "UPDATE outgoing SET tries = tries + 1, next_try = ?1 + min(?2 << min(tries, 20), ?3), error = coalesce(?4, error)
             WHERE id = ?5 AND message_id = ?6",
            params![now_ms(), cfg.retry.as_millis() as i64, most.as_millis() as i64, e, id, m],
        )?;
        Ok(())
    }
    /// Whether the synced copy of the mailbox already has this message in Sent.
    fn synced_as_sent(&self, account: i64, m: &str) -> Result<bool> {
        Ok(self
            .r()
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM message m JOIN membership x ON x.message = m.id JOIN label l ON l.id = x.label
                 WHERE m.account = ? AND m.message_id = ? AND l.remote_id = 'SENT')",
            )?
            .query_row(params![account, format!("<{m}>")], |r| r.get(0))?)
    }
    fn record_send(&self, account: i64, r: std::result::Result<(), &Error>) -> Result<()> {
        match r {
            Ok(()) => {
                self.w().prepare_cached("UPDATE account SET send_ok = ?, send_problem = NULL WHERE id = ?")?.execute([now_ms(), account])?
            }
            Err(e) if e.affects_account() => {
                self.w().execute("UPDATE account SET send_problem = ? WHERE id = ?", params![e.to_string(), account])?
            }
            Err(_) => 0,
        };
        Ok(())
    }
}

const OUTGOING: &str = "SELECT o.*, a.send_problem FROM outgoing o JOIN account a ON a.id = o.account";
fn outgoing_row(r: &Row, now: i64) -> rusqlite::Result<Outgoing> {
    let state = State::read(&r.get::<_, String>("state")?);
    Ok(Outgoing {
        id: r.get("id")?,
        account: r.get("account")?,
        state,
        draft: serde_json::from_str(&r.get::<_, String>("draft")?).unwrap_or_default(),
        message_id: r.get("message_id")?,
        send_at: r.get("send_at")?,
        accepted_at: r.get("accepted_at")?,
        taking_back: r.get::<_, i64>("cancel")? > 0,
        notice: notice(r, state, now)?,
    })
}

fn files(db: &rusqlite::Connection, outgoing: i64) -> Result<Vec<(i64, File)>> {
    let mut s = db.prepare_cached("SELECT id, name, mime, content_id, data FROM outgoing_file WHERE outgoing = ? ORDER BY id")?;
    Ok(s.query_map([outgoing], |r| Ok((r.get(0)?, File { name: r.get(1)?, mime: r.get(2)?, content_id: r.get(3)?, data: r.get(4)? })))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Text and attachments stay as they were. A copy on the server is removed later.
fn back_to_draft(tx: &rusqlite::Transaction, id: i64, throw_away: bool) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO spare_draft(message_id, account, remote_id, since)
         SELECT message_id, account, remote_draft, ? FROM outgoing WHERE id = ? AND saves > 0",
        [now_ms(), id],
    )?;
    if throw_away {
        tx.execute("DELETE FROM outgoing WHERE id = ?", [id])?;
    } else {
        tx.execute(
            "UPDATE outgoing SET state = 'draft', message_id = NULL, raw = NULL, send_at = NULL, remote_draft = NULL, saves = 0, cancel = 0,
                missing_since = NULL, tries = 0, next_try = NULL, error = NULL WHERE id = ?",
            [id],
        )?;
    }
    Ok(())
}

struct Shared<S> {
    store: Arc<Store>,
    account: i64,
    provider: S,
    cfg: Config,
}

/// Sends one account's messages. Dropping it stops the work, which continues where it was next time.
pub struct Outbox<S> {
    shared: Arc<Shared<S>>,
    _job: StopOnDrop,
}

impl<S: SendProvider> Outbox<S> {
    pub fn start(store: Arc<Store>, account: i64, provider: S, cfg: Config) -> Self {
        let shared = Arc::new(Shared { store, account, provider, cfg });
        let s = shared.clone();
        let _job = StopOnDrop(tokio::spawn(async move {
            loop {
                // Ends only by crashing. Everything it needs to continue is in the database.
                let mut h = StopOnDrop(tokio::spawn(run(s.clone())));
                let _ = (&mut h.0).await;
                tokio::time::sleep(s.cfg.retry).await;
            }
        }));
        Outbox { shared, _job }
    }
    /// Stop waiting between attempts, for example when the network returns or the person asks.
    pub fn try_now(&self) -> Result<()> {
        let s = &self.shared;
        s.store.w().execute("UPDATE outgoing SET next_try = NULL WHERE account = ? AND next_try IS NOT NULL", [s.account])?;
        s.store.outgoing_changed.send_replace(());
        Ok(())
    }
}

async fn run<S: SendProvider>(s: Arc<Shared<S>>) {
    let mut running: JoinSet<()> = JoinSet::new();
    let mut taken: HashMap<tokio::task::Id, i64> = HashMap::new();
    let mut changed = s.store.outgoing_changed.subscribe();
    let mut side = StopOnDrop(tokio::spawn(upkeep(s.clone())));
    loop {
        if side.0.is_finished() {
            side = StopOnDrop(tokio::spawn(upkeep(s.clone())));
        }
        if running.len() < s.cfg.parallel {
            for id in s.store.due(s.account, s.cfg.parallel * 2).unwrap_or_default() {
                if running.len() < s.cfg.parallel && !taken.values().any(|t| *t == id) {
                    let s = s.clone();
                    let h = running.spawn(async move {
                        // A crash or a database error leaves the message where it was, to be tried again.
                        let ok = Arc::new(AtomicBool::new(false));
                        let done = ok.clone();
                        let mut step = StopOnDrop(tokio::spawn(async move {
                            done.store(advance(&s, id).await.is_ok(), Ordering::Relaxed);
                        }));
                        let _ = (&mut step.0).await;
                        if !ok.load(Ordering::Relaxed) {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    });
                    taken.insert(h.id(), id);
                }
            }
        }
        let next = s.store.next_due(s.account).ok().flatten().map_or(i64::MAX, |t| t - now_ms());
        // Look again every few seconds in any case. The clock may change, and the computer may sleep.
        let wait = Duration::from_millis(next.clamp(5, 5000) as u64);
        tokio::select! {
            Some(r) = running.join_next_with_id() => {
                taken.remove(&match r { Ok((id, ())) => id, Err(e) => e.id() });
            }
            Ok(()) = changed.changed() => {}
            () = tokio::time::sleep(wait) => {}
        }
    }
}

/// Checks that sending works, even when there is nothing to send, and removes spare drafts.
async fn upkeep<S: SendProvider>(s: Arc<Shared<S>>) {
    let mut wait = s.cfg.retry;
    let mut check_at = 0;
    loop {
        if now_ms() >= check_at {
            let r = s.provider.identities().await;
            let _ = s.store.record_send(s.account, r.as_ref().map(drop));
            match r {
                Ok(l) => {
                    let _ = s.store.set_identities(s.account, &l);
                    wait = s.cfg.check;
                }
                Err(_) => wait = (wait * 2).min(s.cfg.retry_most),
            }
            check_at = now_ms() + wait.as_millis() as i64;
        }
        let _ = clean(&s).await;
        tokio::time::sleep(wait.min(s.cfg.retry * 5)).await;
    }
}

async fn clean<S: SendProvider>(s: &Shared<S>) -> Result<()> {
    // Sent messages live in the mailbox. The record here only serves recent notices.
    let old = now_ms() - 30 * 24 * 3_600_000;
    s.store.w().execute("DELETE FROM outgoing WHERE account = ? AND state = 'confirmed' AND accepted_at < ?", [s.account, old])?;
    let spare: Vec<(String, Option<String>, i64)> = {
        let db = s.store.r();
        let mut q =
            db.prepare_cached("SELECT message_id, remote_id, since FROM spare_draft WHERE account = ? AND next_try <= ? LIMIT 20")?;
        q.query_map([s.account, now_ms()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
    };
    for (m, remote, since) in spare {
        let sent = "SELECT EXISTS(SELECT 1 FROM outgoing WHERE account = ? AND message_id = ? AND state = 'confirmed')";
        let sent: bool = s.store.r().query_row(sent, params![s.account, m], |r| r.get(0))?;
        let r = async {
            let mut l = s.provider.find_drafts(&m).await?;
            l.extend(remote.filter(|r| !l.contains(r)));
            for d in l {
                if sent {
                    s.provider.file_sent(&d).await?;
                }
                match s.provider.delete_draft(&d).await {
                    Ok(()) | Err(Error::NotFound) => {}
                    Err(e) => return Err(e),
                }
            }
            s.provider.clear_drafts(&m).await
        };
        let ok = r.await.is_ok();
        // A draft whose answer was lost may take a while to be findable, so look more than once.
        if ok && now_ms() - since > s.cfg.settle.as_millis() as i64 {
            s.store.w().execute("DELETE FROM spare_draft WHERE message_id = ?", [m])?;
        } else {
            let next = now_ms() + (s.cfg.settle / 2).as_millis() as i64;
            s.store.w().execute("UPDATE spare_draft SET next_try = ? WHERE message_id = ?", params![next, m])?;
        }
    }
    Ok(())
}

/// Takes one message as far as it can go right now.
async fn advance<S: SendProvider>(s: &Shared<S>, id: i64) -> Result<()> {
    while let Some(w) = s.store.work(id)? {
        let m = w.message_id.clone();
        let r = match w.state {
            State::Queued => submit(s, id, &w).await?,
            State::Submitting => find_out(s, id, &w).await?,
            State::Accepted | State::Uncertain => confirm(s, id, &w).await?,
            _ => return Ok(()),
        };
        match r {
            Next::Continue => {}
            Next::Later(e) => {
                let most = match w.state {
                    State::Queued | State::Submitting => s.cfg.retry_most,
                    _ => s.cfg.retry_most * 60,
                };
                if let Some(e) = &e {
                    s.store.record_send(s.account, Err(e))?;
                }
                return s.store.try_later(id, &m, e.map(|e| e.to_string()).as_deref(), &s.cfg, most);
            }
        }
    }
    Ok(())
}

enum Next {
    Continue,
    Later(Option<Error>),
}

/// Saves the draft on the server, then sends it.
async fn submit<S: SendProvider>(s: &Shared<S>, id: i64, w: &Work) -> Result<Next> {
    let (st, m) = (&s.store, w.message_id.as_str());
    if w.remote_draft.is_none() {
        if w.saves > 0 {
            // An earlier answer was lost. Use that draft if it is there.
            match s.provider.find_drafts(m).await {
                Ok(l) => {
                    if let Some(d) = l.first() {
                        st.draft_saved(s.account, id, m, d)?;
                        return Ok(Next::Continue);
                    }
                }
                Err(e) => return Ok(Next::Later(Some(e))),
            }
        }
        let raw = st.raw(id)?;
        if !st.step("UPDATE outgoing SET saves = saves + 1 WHERE id = ? AND message_id = ? AND state = 'queued'", params![id, m])? {
            return Ok(Next::Continue);
        }
        return Ok(match s.provider.save_draft(&raw, w.thread.as_deref()).await {
            Ok(d) => {
                st.draft_saved(s.account, id, m, &d)?;
                Next::Continue
            }
            Err(Error::NotFound) if w.thread.is_some() => {
                // The conversation was deleted meanwhile. The message can start a new one.
                st.step(
                    "UPDATE outgoing SET draft = json_remove(draft, '$.thread') WHERE id = ? AND message_id = ? AND state = 'queued'",
                    params![id, m],
                )?;
                Next::Continue
            }
            Err(e @ Error::Refused(_)) => {
                st.not_sent(id, m, Some(&e.to_string()), true)?;
                Next::Continue
            }
            Err(e) => Next::Later(Some(e)),
        });
    }
    if !st.begin_submitting(id, m)? {
        return Ok(Next::Continue); // Taken back just in time.
    }
    send(s, id, w).await
}

/// Sends the draft of a message in state `submitting`.
async fn send<S: SendProvider>(s: &Shared<S>, id: i64, w: &Work) -> Result<Next> {
    let (st, m) = (&s.store, w.message_id.as_str());
    let e = match s.provider.send_draft(w.remote_draft.as_deref().unwrap_or("")).await {
        Ok(remote) => {
            st.accept(id, m, &remote)?;
            st.record_send(s.account, Ok(()))?;
            return Ok(Next::Continue);
        }
        Err(e) => e,
    };
    match &e {
        // Refused outright, or never left this computer.
        Error::Refused(_) => {
            st.not_sent(id, m, Some(&e.to_string()), true)?;
            Ok(Next::Continue)
        }
        // Only on a first attempt. After that, an older request may still be on its way.
        Error::Offline(_) | Error::RateLimited | Error::SignIn(_) | Error::Denied(_) if w.state == State::Queued => {
            st.not_sent(id, m, Some(&e.to_string()), false)?;
            Ok(Next::Later(Some(e)))
        }
        // Anything else says nothing about whether it was sent.
        _ => Ok(Next::Later(Some(e))),
    }
}

/// An earlier attempt was interrupted. Look on the server before doing anything else (SEND-2).
async fn find_out<S: SendProvider>(s: &Shared<S>, id: i64, w: &Work) -> Result<Next> {
    let (st, m) = (&s.store, w.message_id.as_str());
    let draft = w.remote_draft.as_deref().unwrap_or("");
    match s.provider.find_sent(m, w.remote_draft.as_deref()).await {
        Ok(Some(remote)) => {
            st.accept(id, m, &remote)?;
            return Ok(Next::Continue);
        }
        Ok(None) => {}
        Err(e) => return Ok(Next::Later(Some(e))),
    }
    match s.provider.draft_exists(draft).await {
        // Not sent. If the person wants it back, deleting the draft makes sure it never will be.
        Ok(true) if w.cancel => match s.provider.delete_draft(draft).await {
            Ok(()) => {
                st.not_sent(id, m, None, false)?;
                Ok(Next::Continue)
            }
            Err(Error::NotFound) => Ok(Next::Continue),
            Err(e) => Ok(Next::Later(Some(e))),
        },
        Ok(true) => send(s, id, w).await,
        // The draft is gone, so it was sent, or someone deleted it. Sent may need a moment to show it.
        Ok(false) => {
            let since = w.missing_since.unwrap_or_else(now_ms);
            if now_ms() - since >= s.cfg.settle.as_millis() as i64 {
                st.step(
                    "UPDATE outgoing SET state = 'uncertain', cancel = 0, tries = 0, next_try = NULL WHERE id = ? AND message_id = ? AND state = 'submitting'",
                    params![id, m],
                )?;
                return Ok(Next::Continue);
            }
            st.step("UPDATE outgoing SET missing_since = ? WHERE id = ? AND message_id = ?", params![since, id, m])?;
            Ok(Next::Later(None))
        }
        Err(e) => Ok(Next::Later(Some(e))),
    }
}

/// Waits for the message to show up in Sent. For an uncertain one, that settles it.
async fn confirm<S: SendProvider>(s: &Shared<S>, id: i64, w: &Work) -> Result<Next> {
    let (st, m) = (&s.store, w.message_id.as_str());
    let there = if st.synced_as_sent(s.account, m)? {
        Ok(true)
    } else if let Some(r) = &w.remote_id {
        s.provider.is_sent(r).await
    } else {
        s.provider.find_sent(m, w.remote_draft.as_deref()).await.map(|r| r.is_some())
    };
    match there {
        Ok(true) => {
            st.confirm(id, m)?;
            Ok(Next::Continue)
        }
        Ok(false) => Ok(Next::Later(None)),
        Err(e) => Ok(Next::Later(Some(e))),
    }
}
