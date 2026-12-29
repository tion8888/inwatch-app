//! Removing an account from this computer. Nothing changes at the mail service.
//!
//! First, in one step, everything that exists only here goes and the account is marked as leaving. That step
//! refuses if there is anything the person was not shown. The copies of its mail then go in small parts, so
//! that other accounts never wait long. After a crash, the rest goes at the next start.
use crate::{
    compose::{Draft, new_message_id},
    rules::Rule,
    store::{Result, Store, now_ms},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
};

pub(crate) const TABLES: &str = "
ALTER TABLE account ADD COLUMN leaving INTEGER NOT NULL DEFAULT 0;   -- being removed from this computer
";
/// Rows deleted in one transaction.
const CHUNK: i64 = 500;
/// The highest ID an account ever had. A new account must never get the ID, and so the settings and
/// sign-in, of one that was removed.
const LAST_ID: &str = "account.last";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Draft,
    Unsent,
    /// A change to a message that the service has not accepted yet.
    MailChange,
    CalendarChange,
    Rule,
    Snooze,
    Signature,
}
/// Something that is lost when the account goes, because it exists only on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlyHere {
    pub kind: Kind,
    /// Different after every edit. Only good until the app quits.
    pub key: String,
    /// For drafts and unsent messages, to ask for a copy with [`Store::copy_of_outgoing`].
    pub outgoing: Option<i64>,
    pub title: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The service may be sending a message right now. Nobody knows yet, so it cannot be dropped.
    Sending,
    /// There is something now that the person was not shown.
    More(Vec<OnlyHere>),
}

fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn only_here(db: &Connection, account: i64) -> rusqlite::Result<(Vec<OnlyHere>, bool)> {
    let mut out = vec![];
    let mut sending = false;
    let mut s = db.prepare_cached(
        "SELECT id, state, draft || ' ' || coalesce((SELECT group_concat(f.id) FROM outgoing_file f WHERE f.outgoing = o.id), ''),
            coalesce(json_extract(draft, '$.subject'), '') FROM outgoing o
         WHERE account = ? AND state <> 'confirmed' ORDER BY id",
    )?;
    let mut rows = s.query([account])?;
    while let Some(r) = rows.next()? {
        let (id, state, text): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
        sending |= state == "submitting";
        out.push(OnlyHere {
            kind: if state == "draft" { Kind::Draft } else { Kind::Unsent },
            // Saving a draft again without a change must not count as an edit.
            key: format!("outgoing {id} {state} {:x}", hash(&text)),
            outgoing: Some(id),
            title: r.get(3)?,
        });
    }
    let mut list = |kind, q: &str| -> rusqlite::Result<()> {
        let mut s = db.prepare_cached(q)?;
        for x in s.query_map([account], |r| Ok(OnlyHere { kind, key: r.get(0)?, outgoing: None, title: r.get(1)? }))? {
            out.push(x?);
        }
        Ok(())
    };
    list(
        Kind::MailChange,
        "SELECT 'change ' || w.id, coalesce(m.subject, '') FROM waiting_change w
         LEFT JOIN message m ON m.account = w.account AND m.remote_id = w.remote_id WHERE w.account = ? ORDER BY w.id",
    )?;
    list(
        Kind::CalendarChange,
        "SELECT 'event ' || x.id || ' ' || x.rev || ' ' || x.state, coalesce(json_extract(x.fields, '$.title'), '')
         FROM event_change x JOIN calendar c ON c.id = x.calendar WHERE c.account = ? ORDER BY x.id",
    )?;
    list(
        Kind::Snooze,
        "SELECT 'snooze ' || s.remote_id || ' ' || s.until, coalesce(m.subject, '') FROM snooze s
         LEFT JOIN message m ON m.account = s.account AND m.remote_id = s.remote_id
         WHERE s.account = ? AND s.woke_at IS NULL ORDER BY s.until, s.remote_id",
    )?;
    list(Kind::Signature, "SELECT 'signature ' || address || ' ' || html, address FROM signature WHERE account = ? ORDER BY address")?;
    let mut s = db.prepare_cached("SELECT id, rule FROM rule WHERE account = ? AND remote_id IS NULL ORDER BY id")?;
    for r in s.query_map([account], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, rule) = r?;
        let title = serde_json::from_str::<Rule>(&rule).map(|r| r.name).unwrap_or_default();
        out.push(OnlyHere { kind: Kind::Rule, key: format!("rule {id} {rule}"), outgoing: None, title });
    }
    Ok((out, sending))
}

impl Store {
    /// What would be lost with this account.
    pub fn only_here(&self, account: i64) -> Result<Vec<OnlyHere>> {
        Ok(only_here(&self.r(), account)?.0)
    }

    /// The message as a file that every mail app can open.
    pub fn copy_of_outgoing(&self, id: i64) -> Result<Option<Vec<u8>>> {
        let row: Option<(Option<Vec<u8>>, String)> =
            self.r().query_row("SELECT raw, draft FROM outgoing WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((raw, draft)) = row else { return Ok(None) };
        if raw.is_some() {
            return Ok(raw);
        }
        let Ok(d) = serde_json::from_str::<Draft>(&draft) else { return Ok(None) };
        let files: Vec<_> = self.files(id)?.into_iter().map(|(_, f)| f).collect();
        // Unlike for sending, it need not be complete.
        Ok(d.write(&files, &new_message_id(&d.from.address), now_ms()).ok())
    }

    /// Takes the account away from the person's view for good, with everything that exists only here.
    /// `seen` are the keys of what the person was shown. Stop everything that works on the account first, and
    /// call [`Store::leave_some`] afterwards until nothing is left.
    pub fn begin_leaving(&self, account: i64, seen: &[String]) -> Result<std::result::Result<(), Refused>> {
        let seen: HashSet<&str> = seen.iter().map(String::as_str).collect();
        let mut db = self.durable();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (l, sending) = only_here(&tx, account)?;
        if sending {
            return Ok(Err(Refused::Sending));
        }
        if l.iter().any(|x| !seen.contains(x.key.as_str())) {
            return Ok(Err(Refused::More(l)));
        }
        tx.execute("UPDATE account SET leaving = 1 WHERE id = ?", [account])?;
        drop_local(&tx, account)?;
        tx.execute(
            "DELETE FROM setting WHERE name GLOB ?1 OR name GLOB ?2",
            [format!("account.{account}.*"), format!("signature.{account}.*")],
        )?;
        tx.execute(
            "INSERT INTO setting VALUES(?1, (SELECT max(id) FROM account))
             ON CONFLICT(name) DO UPDATE SET value = max(CAST(value AS INTEGER), CAST(excluded.value AS INTEGER))",
            [LAST_ID],
        )?;
        tx.commit()?;
        drop(db);
        self.outgoing_changed.send_replace(());
        self.calendar_changed.send_replace(());
        Ok(Ok(()))
    }

    /// Accounts whose removal has begun and not ended.
    pub fn leaving(&self) -> Result<Vec<i64>> {
        let db = self.r();
        let mut s = db.prepare_cached("SELECT id FROM account WHERE leaving = 1")?;
        Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Deletes the next part of an account that is leaving. Returns whether there is more. The person does not
    /// wait for this, so it stands in line with sync.
    pub fn leave_some(&self, account: i64) -> Result<bool> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        let leaving = tx.query_row("SELECT leaving FROM account WHERE id = ?", [account], |r| r.get(0)).optional()?;
        if leaving != Some(true) {
            return Ok(false);
        }
        let parts = [
            "DELETE FROM message WHERE id IN (SELECT id FROM message WHERE account = ?1 LIMIT ?2)",
            "DELETE FROM event WHERE id IN (SELECT e.id FROM calendar c JOIN event e ON e.calendar = c.id WHERE c.account = ?1 LIMIT ?2)",
            "DELETE FROM seen WHERE account = ?1 AND remote_id IN (SELECT remote_id FROM seen WHERE account = ?1 LIMIT ?2)",
            "DELETE FROM rule_done WHERE account = ?1 AND remote_id IN (SELECT remote_id FROM rule_done WHERE account = ?1 LIMIT ?2)",
        ];
        for q in parts {
            if tx.prepare_cached(q)?.execute([account, CHUNK])? > 0 {
                tx.commit()?;
                return Ok(true);
            }
        }
        // A task that was just ending may have added something since.
        drop_local(&tx, account)?;
        tx.execute("DELETE FROM account WHERE id = ?", [account])?;
        tx.commit()?;
        drop(db);
        *self.people.lock() = Default::default();
        Ok(false)
    }

    pub(crate) fn new_account_id(db: &Connection) -> rusqlite::Result<i64> {
        let q = "SELECT max(coalesce((SELECT max(id) FROM account), 0), coalesce((SELECT CAST(value AS INTEGER) FROM setting WHERE name = ?), 0)) + 1";
        db.query_row(q, [LAST_ID], |r| r.get(0))
    }
}

/// The tables that refuse to lose an account by themselves, and what is quick to delete.
fn drop_local(tx: &Connection, account: i64) -> rusqlite::Result<()> {
    for q in [
        "DELETE FROM event_change WHERE calendar IN (SELECT id FROM calendar WHERE account = ?)",
        "DELETE FROM outgoing WHERE account = ?",
        "DELETE FROM waiting_change WHERE account = ?",
        "DELETE FROM spare_draft WHERE account = ?",
        "DELETE FROM snooze WHERE account = ?",
        "DELETE FROM rule WHERE account = ?",
        "DELETE FROM rule_leftover WHERE account = ?",
        "DELETE FROM signature WHERE account = ?",
        "DELETE FROM identity WHERE account = ?",
    ] {
        tx.execute(q, params![account])?;
    }
    Ok(())
}
