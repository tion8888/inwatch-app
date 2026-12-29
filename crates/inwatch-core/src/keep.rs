//! How much old mail stays on this device. A phone has less room than a computer, so it can leave the text and
//! the attachments of older messages at the mail service. Their headers and first words always stay, so that
//! lists, folders and counts are complete.
//!
//! Such a message has stage 3. Opening it downloads it, and it then stays for some days. Nothing is removed
//! that is flagged, snoozed or a draft, or that has something waiting for the server.
use crate::{
    store::{Result, Store, now_ms},
    sync::StopOnDrop,
};
use rusqlite::{Connection, OptionalExtension, Transaction};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) const TABLES: &str = "
ALTER TABLE message ADD COLUMN opened INTEGER;   -- when the person last opened it, noted only while there is a limit
CREATE INDEX message_opened ON message(opened) WHERE opened IS NOT NULL;
-- Stage 3: the header is here, and the text stays at the service until somebody opens the message.
CREATE INDEX message_left ON message(account, date) WHERE stage = 3;
";
const SETTING: &str = "core.keep.days";
const DAY: i64 = 24 * 3600 * 1000;
/// A message that was opened stays this long, however old it is.
const OPENED: i64 = 14 * DAY;
/// Others may use the database after this long.
const STEP: Duration = Duration::from_millis(20);
/// Free pages that are not worth giving back. New mail soon uses them.
const SPARE: i64 = 256;

/// ?1 is the oldest date to keep and ?2 the earliest opening that counts.
const KEPT: &str = "(m.date >= ?1 OR coalesce(m.opened, 0) >= ?2
    OR EXISTS(SELECT 1 FROM rule_todo t WHERE t.message = m.id)
    OR EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label WHERE x.message = m.id AND l.remote_id IN ('STARRED', 'DRAFT'))
    OR EXISTS(SELECT 1 FROM snooze s WHERE s.account = m.account AND s.remote_id = m.remote_id AND s.woke_at IS NULL)
    OR EXISTS(SELECT 1 FROM waiting_change w WHERE w.account = m.account AND w.remote_id = m.remote_id))";

/// The limit at one moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limit {
    oldest: i64,
    opened: i64,
}

fn days(db: &Connection) -> Result<Option<u32>> {
    let d: Option<String> = db.prepare_cached("SELECT value FROM setting WHERE name = ?")?.query_row([SETTING], |r| r.get(0)).optional()?;
    Ok(d.and_then(|d| d.parse().ok()))
}
pub(crate) fn limit(db: &Connection) -> Result<Option<Limit>> {
    let now = now_ms();
    Ok(days(db)?.map(|d| Limit { oldest: now - i64::from(d) * DAY, opened: now - OPENED }))
}

/// Call this after a header was saved with its labels.
pub(crate) fn header_saved(tx: &Transaction, limit: Option<Limit>, message: i64) -> Result<()> {
    let Some(l) = limit else { return Ok(()) };
    tx.prepare_cached(&format!("UPDATE message AS m SET stage = 3 WHERE m.id = ?3 AND m.stage = 1 AND NOT {KEPT}"))?
        .execute([l.oldest, l.opened, message])?;
    Ok(())
}

/// Call this after the text of a message was saved. Attachments of old messages are not downloaded just to
/// search them, and those of others are, also if the message was here before.
pub(crate) fn text_saved(tx: &Transaction, limit: Option<Limit>, message: i64) -> Result<()> {
    let oldest = limit.map_or(i64::MIN, |l| l.oldest);
    tx.prepare_cached(
        "INSERT OR IGNORE INTO file_todo(attachment, account, date) SELECT a.id, m.account, m.date
         FROM attachment a JOIN message m ON m.id = a.message WHERE a.message = ?1 AND m.date >= ?2 AND a.mime NOT LIKE 'image/%'
            AND NOT EXISTS(SELECT 1 FROM file_text f WHERE f.attachment = a.id)",
    )?
    .execute([message, oldest])?;
    if limit.is_some() {
        tx.prepare_cached(
            "DELETE FROM file_todo WHERE attachment IN (SELECT a.id FROM attachment a JOIN message m ON m.id = a.message
                WHERE a.message = ?1 AND m.date < ?2)",
        )?
        .execute([message, oldest])?;
    }
    Ok(())
}

fn remove(tx: &Transaction, message: i64) -> Result<()> {
    let run = |sql: &str| tx.prepare_cached(sql)?.execute([message]);
    run("UPDATE message SET stage = 3, error = NULL, attempts = 0, retry_at = NULL WHERE id = ? AND stage > 0")?;
    run("DELETE FROM file_todo WHERE attachment IN (SELECT id FROM attachment WHERE message = ?)")?;
    // Their names stay, for the list and for searches.
    run("UPDATE attachment SET data = NULL, error = NULL WHERE message = ? AND (data IS NOT NULL OR error IS NOT NULL)")?;
    if run("DELETE FROM content WHERE message = ?")? + run("DELETE FROM file_text WHERE message = ?")? > 0 {
        // The index forgets the text as well. Searching it is then up to the service.
        run(
            "INSERT INTO search_todo SELECT id, account, date, 1 FROM message WHERE id = ? ON CONFLICT(message) DO UPDATE SET turn = turn + 1",
        )?;
    }
    Ok(())
}

/// Where the text of a message is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Here,
    /// Older than the limit. Opening the message downloads it.
    AtService,
    Coming,
    /// It could not be downloaded, and is tried again later.
    Failed(String),
}

/// Room that mail and calendars take, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub used: u64,
    /// With room that is free inside the files.
    pub on_disk: u64,
}

/// Where a round of [`Store::keep_some`] has got to.
#[derive(Debug, Default)]
pub struct Round {
    begun: bool,
    /// Date and ID of the last message that was looked at.
    at: Option<(i64, i64)>,
}

impl Store {
    /// How many days of mail stay here in full. Nothing means all of it.
    pub fn keep_days(&self) -> Result<Option<u32>> {
        days(&self.r())
    }
    /// Takes effect in the background, in both directions.
    pub fn set_keep_days(&self, days: Option<u32>) -> Result<()> {
        match days {
            Some(d) => self.set_setting(SETTING, &d.to_string())?,
            None => {
                self.w().execute("DELETE FROM setting WHERE name = ?", [SETTING])?;
            }
        }
        self.keep_changed.send_replace(());
        Ok(())
    }

    /// The person opened a message. If its text is not here, it goes to the front of the queue.
    pub fn want(&self, message: i64) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        let now = now_ms();
        if limit(&tx)?.is_some() {
            // Once a day is enough, so that reading does not write all the time.
            tx.prepare_cached("UPDATE message SET opened = ?1 WHERE id = ?2 AND coalesce(opened, 0) < ?1 - ?3")?
                .execute([now, message, DAY])?;
        }
        tx.prepare_cached(
            "UPDATE message SET urgent = 2, retry_at = NULL, stage = CASE stage WHEN 3 THEN 1 ELSE stage END
             WHERE id = ? AND stage <> 2 AND (urgent <> 2 OR retry_at IS NOT NULL OR stage = 3)",
        )?
        .execute([message])?;
        tx.commit()?;
        Ok(())
    }

    pub fn account_of(&self, message: i64) -> Result<Option<i64>> {
        Ok(self.r().prepare_cached("SELECT account FROM message WHERE id = ?")?.query_row([message], |r| r.get(0)).optional()?)
    }

    /// Where the text of a message is. Nothing if the message is gone.
    pub fn text_place(&self, message: i64) -> Result<Option<Place>> {
        Ok(self
            .r()
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM content WHERE message = m.id), stage, retry_at IS NOT NULL, coalesce(error, '')
                 FROM message m WHERE id = ?",
            )?
            .query_row([message], |r| {
                Ok(if r.get(0)? {
                    Place::Here
                } else if r.get(2)? {
                    Place::Failed(r.get(3)?)
                } else if r.get::<_, i64>(1)? == 3 {
                    Place::AtService
                } else {
                    Place::Coming
                })
            })
            .optional()?)
    }

    /// Does a little of what the limit asks for: first what has to be downloaded again, then what can go.
    /// It can stop after any step. Returns whether there is more to do in this round.
    pub fn keep_some(&self, round: &mut Round) -> Result<bool> {
        let mut db = self.w_sync();
        let begun = Instant::now();
        let tx = db.transaction()?;
        let limit = limit(&tx)?;
        let oldest = limit.map_or(i64::MIN, |l| l.oldest);
        if !round.begun {
            // Newest first. What is not reached in one step is reached in the next.
            let mut n = 0;
            let accounts: Vec<i64> =
                tx.prepare_cached("SELECT id FROM account")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for a in accounts {
                n += tx
                    .prepare_cached(
                        "UPDATE message SET stage = 1, urgent = 0 WHERE id IN
                            (SELECT id FROM message INDEXED BY message_left WHERE account = ? AND stage = 3 AND date >= ? ORDER BY date DESC LIMIT 200)",
                    )?
                    .execute([a, oldest])?;
            }
            // Flagged or snoozed on another device since.
            n += tx
                .prepare_cached(
                    "UPDATE message SET stage = 1, urgent = 0 WHERE id IN (
                        SELECT m.id FROM label l CROSS JOIN membership x ON x.label = l.id CROSS JOIN message m ON m.id = x.message
                            WHERE l.remote_id IN ('STARRED', 'DRAFT') AND m.stage = 3
                        UNION SELECT m.id FROM snooze s JOIN message m ON m.account = s.account AND m.remote_id = s.remote_id
                            WHERE s.woke_at IS NULL AND m.stage = 3
                        LIMIT 200)",
                )?
                .execute([])?;
            // Opened while they were too old to have their attachments read for searches.
            n += tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO file_todo(attachment, account, date) SELECT a.id, m.account, m.date
                     FROM message m CROSS JOIN attachment a ON a.message = m.id
                     WHERE m.opened IS NOT NULL AND m.stage = 2 AND m.date >= ? AND a.mime NOT LIKE 'image/%'
                        AND NOT EXISTS(SELECT 1 FROM file_text f WHERE f.attachment = a.id)
                        AND NOT EXISTS(SELECT 1 FROM file_todo f WHERE f.attachment = a.id) LIMIT 200",
                )?
                .execute([oldest])?;
            tx.commit()?;
            round.begun = n == 0;
            return Ok(n > 0 || limit.is_some());
        }
        let Some(l) = limit else { return Ok(false) };
        let (date, id) = round.at.unwrap_or((l.oldest, i64::MIN));
        let page: Vec<(i64, i64, bool)> = tx
            .prepare_cached(&format!(
                "SELECT m.id, m.date, (m.stage IN (1, 2) OR EXISTS(SELECT 1 FROM content WHERE message = m.id)
                    OR EXISTS(SELECT 1 FROM attachment WHERE message = m.id AND data IS NOT NULL)) AND NOT {KEPT}
                 FROM message m INDEXED BY message_known
                 WHERE (m.stage > 0 OR m.date > 0) AND (m.date, m.id) < (?3, ?4) ORDER BY m.date DESC, m.id DESC LIMIT 500"
            ))?
            .query_map([l.oldest, l.opened, date, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut more = page.len() == 500;
        for (id, date, go) in page {
            if begun.elapsed() >= STEP {
                more = true;
                break;
            }
            if go {
                remove(&tx, id)?;
            }
            round.at = Some((date, id));
        }
        tx.commit()?;
        Ok(more)
    }

    /// Gives a little of the room inside the database back to the disk. Returns whether there is more.
    pub fn free_some(&self) -> Result<bool> {
        let db = self.w_sync();
        let n = |what: &str| db.query_row(&format!("PRAGMA {what}"), [], |r| r.get::<_, i64>(0));
        // Databases from before this was possible keep the room for new mail.
        if n("auto_vacuum")? != 2 || n("freelist_count")? <= SPARE {
            return Ok(false);
        }
        let begun = Instant::now();
        while begun.elapsed() < STEP && n("freelist_count")? > SPARE {
            // It gives back one page for each row that is read.
            let mut s = db.prepare_cached("PRAGMA incremental_vacuum(32)")?;
            let mut rows = s.query([])?;
            while rows.next()?.is_some() {}
        }
        Ok(n("freelist_count")? > SPARE)
    }

    pub fn space(&self) -> Result<Space> {
        let db = self.r();
        let n = |what: &str| db.query_row(&format!("PRAGMA {what}"), [], |r| r.get::<_, i64>(0));
        // The encryption gives this one as text.
        let page: String = db.query_row("PRAGMA cipher_page_size", [], |r| r.get(0))?;
        let used = (n("page_count")? - n("freelist_count")?) * page.parse().unwrap_or(4096);
        let size = |end: &str| {
            let mut p = self.path().as_os_str().to_owned();
            p.push(end);
            std::fs::metadata(p).map_or(0, |m| m.len())
        };
        Ok(Space { used: used.max(0) as u64, on_disk: ["", "-wal", "-shm"].map(size).iter().sum() })
    }
}

/// Applies the limit for all accounts. Dropping it stops the work, which continues next time.
pub struct Keeper {
    _job: StopOnDrop,
}
impl Keeper {
    /// `every` is the time between rounds. A new limit begins one at once.
    pub fn start(store: Arc<Store>, every: Duration) -> Self {
        let mut changed = store.keep_changed.subscribe();
        let job = async move {
            loop {
                changed.borrow_and_update();
                let mut round = Round::default();
                loop {
                    let st = store.clone();
                    let step = move || {
                        let more = st.keep_some(&mut round).and_then(|m| Ok(m || st.free_some()?));
                        (more, round)
                    };
                    let Ok((more, r)) = tokio::task::spawn_blocking(step).await else { break };
                    round = r;
                    // A short breath, so that this never keeps the device busy alone.
                    match more {
                        Ok(true) => tokio::time::sleep(Duration::from_millis(5)).await,
                        _ => break,
                    }
                }
                let _ = tokio::time::timeout(every, changed.changed()).await;
            }
        };
        Keeper { _job: StopOnDrop(tokio::spawn(job)) }
    }
}
