//! Archive, delete, flag, move and mark as read. A change shows at once and is on disk before it
//! reports success. A worker then hands it to the server, however long that takes.
//!
//! Each waiting change is a wish: this message should, or should not, carry this label. Until the
//! server has accepted it, it is laid over whatever sync brings in, so an old answer cannot undo it.
use crate::{
    microsoft::complete_change,
    provider::{Change, ChangeProvider, Error, UNREAD},
    store::{Result, Store, bump, now_ms, set_label},
    sync::StopOnDrop,
};
use rusqlite::{OptionalExtension, Transaction, params};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// One difference a change made. Kept by the interface so that Undo restores exactly what was there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub message: i64,
    pub label: String,
    /// Whether the message carries the label now.
    pub on: bool,
}

/// Changes the server has not accepted yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waiting {
    pub count: i64,
    /// Milliseconds since 1970 when the oldest one was made.
    pub since: Option<i64>,
    pub problem: Option<String>,
}

fn has(tx: &Transaction, message: i64, label: &str) -> Result<bool> {
    let q = if label == UNREAD {
        "SELECT unread = 1 AND ?2 <> '' FROM message WHERE id = ?1"
    } else {
        "SELECT EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?1 AND l.remote_id = ?2)"
    };
    Ok(tx.prepare_cached(q)?.query_row(params![message, label], |r| r.get(0))?)
}

/// Lays the changes that still wait over what has just arrived for these messages. That includes messages
/// whose header is being checked again, because they stay on screen meanwhile.
pub(crate) fn keep_waiting(tx: &Transaction, account: i64, from: i64, to: i64) -> Result<()> {
    let l: Vec<(i64, String, bool)> = if from == to {
        tx.prepare_cached(
            "SELECT m.id, w.label, w.wanted FROM message m JOIN waiting_change w ON w.account = m.account AND w.remote_id = m.remote_id
             WHERE m.id = ? AND m.account = ?",
        )?
        .query_map([from, account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?
    } else {
        tx.prepare_cached(
            "SELECT m.id, w.label, w.wanted FROM waiting_change w CROSS JOIN message m ON m.account = w.account AND m.remote_id = w.remote_id
             WHERE w.account = ? AND m.id BETWEEN ? AND ?",
        )?
        .query_map([account, from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?
    };
    for (m, label, on) in l {
        set_label(tx, account, m, &label, on)?;
    }
    Ok(())
}

/// A change that the server has accepted a moment ago. A report that was already on its way may not
/// have it yet. Such reports end with the program, so this need not be saved.
pub(crate) struct Accepted {
    account: i64,
    remote_id: String,
    label: String,
    wanted: bool,
    at: Instant,
}
/// Whether a report says the opposite of what the person wanted here. Then either it is older than the wish,
/// or somebody changed the message again elsewhere. The report alone cannot tell.
fn contradicts(c: &Change, id: &str, label: &str, wanted: bool) -> bool {
    match c {
        Change::LabelsAdded(m, l) => m == id && !wanted && l.iter().any(|x| x == label),
        Change::LabelsRemoved(m, l) => m == id && wanted && l.iter().any(|x| x == label),
        Change::Marks(m, l) => {
            let mark = label == UNREAD || label == "STARRED" || label.starts_with("category:");
            m == id && mark && wanted != l.iter().any(|x| x == label)
        }
        Change::Added(_) | Change::Edited(_) | Change::Deleted(_) => false,
    }
}
/// Fetches the header again, ahead of other mail. What was asked for before this moment no longer counts.
fn recheck(tx: &Transaction, account: i64, remote: &str, seq: i64) -> Result<()> {
    tx.prepare_cached("UPDATE message SET rev = ?, stage = 0, urgent = 2 WHERE account = ? AND remote_id = ?")?
        .execute(params![seq, account, remote])?;
    Ok(())
}
/// Longer than any request for changes can take.
const REMEMBER: Duration = Duration::from_secs(600);

struct Wish {
    id: i64,
    remote_id: String,
    label: String,
    wanted: bool,
}

impl Store {
    /// Adds and removes labels on messages. Returns only what really changed, for Undo.
    pub fn change(&self, messages: &[i64], add: &[&str], remove: &[&str]) -> Result<Vec<Changed>> {
        let all = add.iter().map(|l| (l.to_string(), true)).chain(remove.iter().map(|l| (l.to_string(), false)));
        let all: Vec<_> = all.collect();
        self.make(messages.iter().map(|m| (*m, all.clone())), true, |_| Ok(()))
    }
    /// Takes changes back.
    pub fn undo(&self, changes: &[Changed]) -> Result<()> {
        self.make(changes.iter().rev().map(|c| (c.message, vec![(c.label.clone(), !c.on)])), false, |_| Ok(())).map(drop)
    }
    /// `complete` adds what else a change means where every message is in exactly one folder. `first` runs
    /// before that, in the same transaction.
    pub(crate) fn make(
        &self,
        wanted: impl Iterator<Item = (i64, Vec<(String, bool)>)>,
        complete: bool,
        first: impl FnOnce(&Transaction) -> Result<()>,
    ) -> Result<Vec<Changed>> {
        let mut done = vec![];
        {
            let mut db = self.durable();
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            first(&tx)?;
            let mut seqs: BTreeMap<i64, i64> = BTreeMap::new();
            for (message, mut labels) in wanted {
                let found: Option<(i64, String, bool)> = tx
                    .prepare_cached(
                        "SELECT m.account, m.remote_id, a.provider IN ('microsoft', 'imap') FROM message m JOIN account a ON a.id = m.account WHERE m.id = ?",
                    )?
                    .query_row([message], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?;
                let Some((account, remote, one_folder)) = found else { continue };
                if complete && one_folder {
                    let carried: Vec<String> = tx
                        .prepare_cached("SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?")?
                        .query_map([message], |r| r.get(0))?
                        .collect::<rusqlite::Result<_>>()?;
                    labels = complete_change(&carried, labels);
                }
                for (label, on) in labels {
                    // Undo always reaches the server, even if this copy already looks right.
                    if complete && has(&tx, message, &label)? == on {
                        continue;
                    }
                    let seq = match seqs.get(&account) {
                        Some(s) => *s,
                        None => bump(&tx, account)?,
                    };
                    seqs.insert(account, seq);
                    if label == "INBOX" && on {
                        // Whoever puts a message back does not want it to come back again.
                        tx.prepare_cached("DELETE FROM snooze WHERE account = ? AND remote_id = ? AND woke_at IS NULL")?
                            .execute(params![account, remote])?;
                    }
                    set_label(&tx, account, message, &label, on)?;
                    // Anything that was already on its way from the server is now out of date.
                    tx.prepare_cached("UPDATE message SET rev = ? WHERE id = ?")?.execute([seq, message])?;
                    tx.prepare_cached(
                        "INSERT OR REPLACE INTO waiting_change(account, remote_id, label, wanted, since) VALUES(?, ?, ?, ?, ?)",
                    )?
                    .execute(params![account, remote, label, on, now_ms()])?;
                    done.push(Changed { message, label, on });
                }
            }
            tx.commit()?;
        }
        self.changes_waiting.send_replace(());
        Ok(done)
    }

    pub fn waiting_changes(&self, account: i64) -> Result<Waiting> {
        Ok(self
            .r()
            .prepare_cached("SELECT count(*), min(since), max(error) FROM waiting_change WHERE account = ?")?
            .query_row([account], |r| Ok(Waiting { count: r.get(0)?, since: r.get(1)?, problem: r.get(2)? }))?)
    }

    fn wishes(&self, account: i64) -> Result<Vec<Wish>> {
        // Read on the writing side, so that it includes everything committed so far.
        let db = self.w();
        let mut s =
            db.prepare_cached("SELECT id, remote_id, label, wanted FROM waiting_change WHERE account = ? ORDER BY id LIMIT 5000")?;
        Ok(s.query_map([account], |r| Ok(Wish { id: r.get(0)?, remote_id: r.get(1)?, label: r.get(2)?, wanted: r.get(3)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// The server accepted these, or will never accept them. In the second case, `recheck` fetches the truth.
    fn settle_changes(&self, account: i64, ids: &[i64], remote: &[String], refused: bool) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        // Comparisons and downloads that began before this moment may still hold the old labels.
        let seq = bump(&tx, account)?;
        let mut wishes: Vec<(String, String, bool)> = vec![];
        for id in ids {
            // A newer wish for the same message has a new ID, so it stays.
            let w = tx
                .prepare_cached("DELETE FROM waiting_change WHERE id = ? RETURNING remote_id, label, wanted")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            wishes.extend(w);
        }
        let mut wanted = false;
        let mut doubtful = self.doubtful.lock();
        for m in remote {
            if doubtful.remove(&(account, m.clone())) || refused {
                recheck(&tx, account, m, seq)?;
                wanted = true;
            } else {
                tx.prepare_cached("UPDATE message SET rev = ? WHERE account = ? AND remote_id = ?")?.execute(params![seq, account, m])?;
            }
        }
        drop(doubtful);
        if !refused {
            let mut done = self.accepted.lock();
            done.retain(|a| a.at.elapsed() < REMEMBER);
            done.extend(wishes.into_iter().map(|(remote_id, label, wanted)| Accepted {
                account,
                remote_id,
                label,
                wanted,
                at: Instant::now(),
            }));
        }
        tx.commit()?;
        if wanted {
            self.headers_wanted.send_replace(());
        }
        Ok(())
    }
    /// Messages got other IDs by moving. They stay the same messages here, with everything already downloaded.
    fn rename_messages(&self, account: i64, l: &[(String, String)]) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        let seq = bump(&tx, account)?;
        for (old, new) in l {
            let mut d = self.doubtful.lock();
            if d.remove(&(account, old.clone())) {
                d.insert((account, new.clone()));
            }
        }
        for a in self.accepted.lock().iter_mut().filter(|a| a.account == account) {
            if let Some((_, new)) = l.iter().find(|(old, _)| *old == a.remote_id) {
                a.remote_id.clone_from(new);
            }
        }
        for (old, new) in l {
            let known: bool = tx
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM message WHERE account = ? AND remote_id = ?)")?
                .query_row([&account as &dyn rusqlite::ToSql, old], |r| r.get(0))?;
            if known {
                // Sync may have met it in its new place already.
                tx.prepare_cached("DELETE FROM message WHERE account = ? AND remote_id = ?")?.execute(params![account, new])?;
                tx.prepare_cached("UPDATE message SET remote_id = ?1, rev = ?2 WHERE account = ?3 AND remote_id = ?4")?
                    .execute(params![new, seq, account, old])?;
            }
            // A comparison under way has seen the old ID, the new one or both.
            tx.prepare_cached("INSERT OR IGNORE INTO seen SELECT account, ?1 FROM seen WHERE account = ?2 AND remote_id = ?3")?
                .execute(params![new, account, old])?;
            // What else is remembered about it: changes that wait, its snooze, and that rules have dealt with it.
            for table in ["waiting_change", "snooze", "rule_done"] {
                tx.prepare_cached(&format!("UPDATE OR REPLACE {table} SET remote_id = ?1 WHERE account = ?2 AND remote_id = ?3"))?
                    .execute(params![new, account, old])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    /// Lays changes over a report that was asked for before the server had accepted them.
    /// Where the report says the opposite, the message is fetched again once the server has accepted the
    /// change. Otherwise a star that somebody removed elsewhere at that moment would stay here.
    pub(crate) fn keep_accepted(&self, tx: &Transaction, account: i64, asked: Instant, items: &[Change], seq: i64) -> Result<()> {
        let waiting: Vec<(String, String, bool)> = tx
            .prepare_cached("SELECT remote_id, label, wanted FROM waiting_change WHERE account = ?")?
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, label, wanted) in waiting {
            if items.iter().any(|c| contradicts(c, &id, &label, wanted)) {
                self.doubtful.lock().insert((account, id));
            }
        }
        for a in self.accepted.lock().iter().filter(|a| a.account == account && a.at > asked) {
            if items.iter().any(|c| contradicts(c, &a.remote_id, &a.label, a.wanted)) {
                recheck(tx, account, &a.remote_id, seq)?;
            }
            let m: Option<i64> = tx
                .prepare_cached("SELECT id FROM message WHERE account = ? AND remote_id = ?")?
                .query_row(params![account, a.remote_id], |r| r.get(0))
                .optional()?;
            if let Some(m) = m {
                set_label(tx, account, m, &a.label, a.wanted)?;
                // A wish made since then wins.
                keep_waiting(tx, account, m, m)?;
            }
        }
        Ok(())
    }
    fn changes_failed(&self, account: i64, e: &Error) -> Result<()> {
        let e = e.to_string();
        self.w().execute("UPDATE waiting_change SET error = ?1 WHERE account = ?2 AND error IS NOT ?1", params![e, account])?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// First wait after a failed attempt. It doubles each time.
    pub retry: Duration,
    pub retry_most: Duration,
}
impl Default for Config {
    fn default() -> Self {
        Config { retry: Duration::from_secs(2), retry_most: Duration::from_secs(60) }
    }
}

/// Hands one account's changes to the server. Dropping it stops the work, which continues next time.
pub struct Changer {
    _job: StopOnDrop,
}
impl Changer {
    pub fn start<C: ChangeProvider>(store: Arc<Store>, account: i64, provider: C, cfg: Config) -> Self {
        let p = Arc::new(provider);
        Changer {
            _job: StopOnDrop(tokio::spawn(async move {
                loop {
                    // Ends only by crashing. Everything it needs to continue is in the database.
                    let mut h = StopOnDrop(tokio::spawn(run(store.clone(), account, p.clone(), cfg.clone())));
                    let _ = (&mut h.0).await;
                    tokio::time::sleep(cfg.retry).await;
                }
            })),
        }
    }
}

async fn run<C: ChangeProvider>(st: Arc<Store>, account: i64, p: Arc<C>, cfg: Config) {
    let mut waiting = st.changes_waiting.subscribe();
    let mut wait = cfg.retry;
    loop {
        waiting.mark_unchanged();
        let pause = match hand_over(&st, account, &*p).await {
            Ok(false) => {
                wait = cfg.retry;
                // Look again now and then in any case.
                Duration::from_secs(30)
            }
            Ok(true) => continue,
            Err(e) => {
                let _ = st.changes_failed(account, &e);
                let now = wait;
                wait = (wait * 2).min(cfg.retry_most);
                now
            }
        };
        tokio::select! {
            _ = waiting.changed() => {}
            () = tokio::time::sleep(pause) => {}
        }
    }
}

type Labels = Vec<String>;
/// The server's ID of a message and the wishes about it.
type Item = (String, Vec<i64>);

/// Sends what waits. Returns whether there may be more.
async fn hand_over<C: ChangeProvider>(st: &Store, account: i64, p: &C) -> std::result::Result<bool, Error> {
    let db = |e: crate::store::StoreError| Error::Offline(e.to_string());
    let wishes = st.wishes(account).map_err(db)?;
    if wishes.is_empty() {
        return Ok(false);
    }
    // Everything wanted for one message goes in one request, together with messages that want the same.
    let mut by_message: BTreeMap<String, (Labels, Labels, Vec<i64>)> = BTreeMap::new();
    for w in wishes {
        let m = by_message.entry(w.remote_id).or_default();
        if w.wanted { &mut m.0 } else { &mut m.1 }.push(w.label);
        m.2.push(w.id);
    }
    let mut groups: BTreeMap<(Labels, Labels), Vec<Item>> = BTreeMap::new();
    for (m, (mut add, mut remove, ids)) in by_message {
        add.sort();
        remove.sort();
        groups.entry((add, remove)).or_default().push((m, ids));
    }
    for ((add, remove), messages) in groups {
        let mut todo: Vec<Vec<Item>> = messages.chunks(C::MOST).map(<[_]>::to_vec).collect();
        while let Some(part) = todo.pop() {
            let remote: Vec<String> = part.iter().map(|m| m.0.clone()).collect();
            let ids: Vec<i64> = part.iter().flat_map(|m| m.1.clone()).collect();
            let done = p.change(&remote, &add, &remove).await;
            let mut new: BTreeMap<String, String> = BTreeMap::new();
            p.moved(|l| {
                st.rename_messages(account, l)?;
                new.extend(l.iter().cloned());
                Ok(())
            })
            .map_err(db)?;
            let remote: Vec<String> = remote.into_iter().map(|r| new.get(&r).cloned().unwrap_or(r)).collect();
            match done {
                Ok(()) => st.settle_changes(account, &ids, &remote, false).map_err(db)?,
                Err(Error::NotFound | Error::Refused(_)) if part.len() > 1 => {
                    // One message spoils the rest. Halve the list until it stands alone.
                    let part: Vec<Item> = remote.into_iter().zip(part.into_iter().map(|m| m.1)).collect();
                    let (a, b) = part.split_at(part.len() / 2);
                    todo.extend([a.to_vec(), b.to_vec()]);
                }
                Err(e @ (Error::NotFound | Error::Refused(_))) => {
                    st.settle_changes(account, &ids, &remote, true).map_err(db)?;
                    if matches!(e, Error::Refused(_)) {
                        let _ = st.record_error(account, &e.to_string(), false);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(true)
}
