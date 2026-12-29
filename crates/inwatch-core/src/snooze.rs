//! Snooze: a message leaves the inbox and comes back at a chosen time, unread and at the top.
//!
//! Neither service offers this to other apps, so the time is kept on this computer. Meanwhile the message
//! is archived everywhere. If InWatch is closed at that time, the message comes back at the next start.
use crate::{
    changes::Changed,
    provider::UNREAD,
    store::{Result, Store, now_ms},
    sync::StopOnDrop,
};
use rusqlite::{OptionalExtension, params};
use std::{sync::Arc, time::Duration};

pub(crate) const TABLES: &str = "
-- A rebuild must never touch this.
CREATE TABLE snooze(
    account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, remote_id TEXT NOT NULL,
    until INTEGER NOT NULL,
    focused INTEGER NOT NULL,     -- it goes back to Focused
    woke_at INTEGER,              -- set once it is back, which is then its place in the inbox
    PRIMARY KEY(account, remote_id)) STRICT, WITHOUT ROWID;
CREATE INDEX snooze_due ON snooze(until) WHERE woke_at IS NULL;
CREATE INDEX snooze_woke ON snooze(woke_at) WHERE woke_at IS NOT NULL;
-- The place in a list follows the date of the message, except in the inbox after a snooze.
DROP TRIGGER membership_follow;
CREATE TRIGGER membership_unread_follows AFTER UPDATE OF unread ON message WHEN old.unread <> new.unread
    BEGIN UPDATE membership SET unread = new.unread WHERE message = new.id; END;
CREATE TRIGGER membership_date_follows AFTER UPDATE OF date ON message WHEN old.date <> new.date
    BEGIN UPDATE membership SET date = new.date WHERE message = new.id AND NOT EXISTS(
        SELECT 1 FROM snooze s JOIN label l ON l.id = membership.label AND l.remote_id = 'INBOX'
        WHERE s.account = new.account AND s.remote_id = new.remote_id AND s.woke_at IS NOT NULL); END;
CREATE TRIGGER snooze_place AFTER INSERT ON membership
    WHEN EXISTS(SELECT 1 FROM snooze WHERE woke_at IS NOT NULL) AND EXISTS(
        SELECT 1 FROM message m JOIN snooze s ON s.account = m.account AND s.remote_id = m.remote_id AND s.woke_at IS NOT NULL
        JOIN label l ON l.id = new.label AND l.remote_id = 'INBOX' WHERE m.id = new.message)
    BEGIN
        UPDATE membership SET date = (SELECT s.woke_at FROM message m
            JOIN snooze s ON s.account = m.account AND s.remote_id = m.remote_id WHERE m.id = new.message)
        WHERE message = new.message AND label = new.label;
    END;
";

/// How long a message that came back keeps its place in the inbox after it left there again.
const REMEMBER: i64 = 86_400_000;

/// Everything that decides what happens to a snoozed message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub now: i64,
    pub until: i64,
    pub woke_at: Option<i64>,
    /// It is in the database with its labels.
    pub here: bool,
    /// The account's mail is complete here, so a message that is missing no longer exists.
    pub complete: bool,
    pub in_inbox: bool,
    /// A change that InWatch made to its place in the inbox has not reached the service yet.
    pub waiting: bool,
    /// It is in the trash or in spam.
    pub thrown_away: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    Keep,
    Wake,
    Forget,
}

pub fn fate(s: Seen) -> Fate {
    if !s.here {
        return if s.complete { Fate::Forget } else { Fate::Keep };
    }
    match s.woke_at {
        Some(at) if !s.in_inbox && at < s.now - REMEMBER => Fate::Forget,
        Some(_) => Fate::Keep,
        None if s.thrown_away => Fate::Forget,
        // Someone moved it back elsewhere, for example on a phone.
        None if s.in_inbox && !s.waiting => Fate::Forget,
        None if s.until <= s.now => Fate::Wake,
        None => Fate::Keep,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snoozed {
    pub message: i64,
    /// Milliseconds since 1970.
    pub until: i64,
}

impl Store {
    /// Takes messages out of the inbox until a moment. Pass the result to [`Store::undo`] to take that back.
    /// Snoozing again only changes the time.
    pub fn snooze(&self, messages: &[i64], until: i64) -> Result<Vec<Changed>> {
        self.make(messages.iter().map(|m| (*m, vec![("INBOX".to_string(), false)])), true, |tx| {
            for m in messages {
                tx.prepare_cached(
                    "INSERT INTO snooze(account, remote_id, until, focused)
                     SELECT account, remote_id, ?2, EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label
                        WHERE x.message = ?1 AND l.remote_id = 'FOCUSED') FROM message WHERE id = ?1
                     ON CONFLICT(account, remote_id) DO UPDATE SET until = ?2, woke_at = NULL, focused = max(focused, excluded.focused)",
                )?
                .execute([*m, until])?;
            }
            Ok(())
        })
    }
    /// Brings snoozed messages back now.
    pub fn wake(&self, messages: &[i64]) -> Result<()> {
        self.bring_back(messages, now_ms())
    }
    /// Everything snoozed, the next to come back first.
    pub fn snoozed(&self, account: Option<i64>) -> Result<Vec<Snoozed>> {
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT m.id, s.until FROM snooze s JOIN message m ON m.account = s.account AND m.remote_id = s.remote_id
             WHERE s.woke_at IS NULL AND (m.stage > 0 OR m.date > 0) AND (?1 IS NULL OR s.account = ?1) ORDER BY s.until, m.id",
        )?;
        Ok(s.query_map([account], |r| Ok(Snoozed { message: r.get(0)?, until: r.get(1)? }))?.collect::<rusqlite::Result<_>>()?)
    }
    /// Messages that came back after this moment, for notifications. The second value is when each did.
    pub fn woken(&self, since: i64) -> Result<Vec<(i64, i64)>> {
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT m.id, s.woke_at FROM snooze s JOIN message m ON m.account = s.account AND m.remote_id = s.remote_id
             WHERE s.woke_at > ? ORDER BY s.woke_at, m.id",
        )?;
        Ok(s.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    fn bring_back(&self, messages: &[i64], now: i64) -> Result<()> {
        let mut wanted = vec![];
        {
            let db = self.w();
            let q = "SELECT s.focused FROM message m JOIN snooze s ON s.account = m.account AND s.remote_id = m.remote_id
                     WHERE m.id = ? AND s.woke_at IS NULL";
            for m in messages {
                let focused: Option<bool> = db.prepare_cached(q)?.query_row([m], |r| r.get(0)).optional()?;
                let Some(focused) = focused else { continue };
                let mut l = vec![("INBOX".to_string(), true), (UNREAD.to_string(), true)];
                l.extend(focused.then(|| ("FOCUSED".to_string(), true)));
                wanted.push((*m, l));
            }
        }
        let ids: Vec<i64> = wanted.iter().map(|w| w.0).collect();
        // Both happen together or not at all.
        self.make(wanted.into_iter(), true, |tx| {
            for m in ids {
                tx.prepare_cached(
                    "UPDATE snooze SET woke_at = ?2 WHERE woke_at IS NULL
                        AND (account, remote_id) = (SELECT account, remote_id FROM message WHERE id = ?1)",
                )?
                .execute([m, now])?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Brings back what is due, and forgets what someone has dealt with elsewhere. Returns how many came back.
    pub fn run_snoozes(&self, now: i64) -> Result<usize> {
        type Row = (i64, String, Option<i64>, i64, Option<i64>, bool, bool, bool);
        let rows: Vec<Row> = {
            let db = self.w_sync();
            let mut s = db.prepare_cached(
                "SELECT s.account, s.remote_id, m.id, s.until, s.woke_at,
                    EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id = 'INBOX'),
                    EXISTS(SELECT 1 FROM waiting_change w WHERE w.account = s.account AND w.remote_id = s.remote_id AND w.label = 'INBOX'),
                    EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id IN ('TRASH', 'SPAM'))
                 FROM snooze s LEFT JOIN message m ON m.account = s.account AND m.remote_id = s.remote_id
                     -- With a date, it is known and only fetched again.
                     AND (m.stage > 0 OR m.date > 0)",
            )?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut due = vec![];
        let mut complete: std::collections::HashMap<i64, bool> = Default::default();
        for (account, remote_id, message, until, woke_at, in_inbox, waiting, thrown_away) in rows {
            let complete = match (message, complete.get(&account)) {
                (Some(_), _) => true,
                (None, Some(c)) => *c,
                (None, None) => *complete.entry(account).or_insert(self.status(account)?.complete()),
            };
            match fate(Seen { now, until, woke_at, here: message.is_some(), complete, in_inbox, waiting, thrown_away }) {
                Fate::Keep => {}
                Fate::Wake => due.extend(message),
                Fate::Forget => {
                    // Only if it is still as it was a moment ago.
                    self.w_sync().execute(
                        "DELETE FROM snooze WHERE account = ? AND remote_id = ? AND until = ? AND woke_at IS ?",
                        params![account, remote_id, until, woke_at],
                    )?;
                }
            }
        }
        if !due.is_empty() {
            self.bring_back(&due, now)?;
        }
        Ok(due.len())
    }
}

/// Brings messages back for all accounts. Dropping it stops the work, which continues next time.
pub struct Alarm {
    _job: StopOnDrop,
}
impl Alarm {
    /// Looks at the clock this often. That also works when the computer was asleep or its clock was changed.
    pub fn start(store: Arc<Store>, every: Duration) -> Self {
        Alarm {
            _job: StopOnDrop(tokio::spawn(async move {
                loop {
                    let st = store.clone();
                    let _ = tokio::task::spawn_blocking(move || st.run_snoozes(now_ms())).await;
                    tokio::time::sleep(every).await;
                }
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snoozed_message_is_never_lost_and_never_disturbs_what_someone_decided() {
        let flag = [false, true];
        for woke_at in [None, Some(50), Some(50 - 2 * REMEMBER)] {
            for (until, here, complete) in [(10, 0, 0), (10, 0, 1), (10, 1, 0), (10, 1, 1), (200, 0, 1), (200, 1, 0), (200, 1, 1)] {
                for bits in 0..8 {
                    let s = Seen {
                        now: 100,
                        until,
                        woke_at,
                        here: flag[here],
                        complete: flag[complete],
                        in_inbox: bits & 1 > 0,
                        waiting: bits & 2 > 0,
                        thrown_away: bits & 4 > 0,
                    };
                    let f = fate(s);
                    let asleep = s.here && s.woke_at.is_none();
                    // It comes back exactly when it is due and nobody has moved it.
                    assert_eq!(f == Fate::Wake, asleep && s.until <= s.now && !s.thrown_away && (!s.in_inbox || s.waiting), "{s:?}");
                    // Nothing is forgotten while it could still matter.
                    if f == Fate::Forget {
                        assert!(s.thrown_away || s.in_inbox || (!s.here && s.complete) || s.woke_at.is_some(), "{s:?}");
                    }
                }
            }
        }
    }
}
