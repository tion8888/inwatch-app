//! The local copy of every calendar.
use super::{Answer, Change, Changes, Event, Kind, RemoteCalendar, Target, Traits, agenda::Row, repeat, time::DAY};
use crate::{
    provider::Position,
    store::{Result, Store, now_ms},
};
use rusqlite::{OptionalExtension, Transaction, params};
use std::{collections::HashSet, time::Instant};

pub(crate) const TABLES: &str = "
ALTER TABLE account ADD COLUMN calendar_problem TEXT;
CREATE TABLE calendar(
    id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, remote_id TEXT NOT NULL,
    name TEXT NOT NULL, color TEXT NOT NULL, zone TEXT NOT NULL, main INTEGER NOT NULL, own INTEGER NOT NULL, can_edit INTEGER NOT NULL,
    reminders TEXT NOT NULL, shown INTEGER NOT NULL DEFAULT 1,
    gone INTEGER NOT NULL DEFAULT 0,      -- no longer on the server, and kept only for unsaved changes
    lists_times INTEGER NOT NULL, always_tells INTEGER NOT NULL,
    position TEXT CHECK(position <> ''),
    listing INTEGER NOT NULL DEFAULT 0,   -- a complete listing is under way
    generation INTEGER NOT NULL DEFAULT 0,-- goes up with every complete listing
    round INTEGER NOT NULL DEFAULT 0,     -- goes up with every check
    window_from INTEGER NOT NULL DEFAULT 0, window_to INTEGER NOT NULL DEFAULT 0,
    last_ok INTEGER, problem TEXT,
    last_listing INTEGER,                 -- 0 asks for another one
    UNIQUE(account, remote_id)) STRICT;
CREATE TABLE event(
    id INTEGER PRIMARY KEY AUTOINCREMENT, calendar INTEGER NOT NULL REFERENCES calendar ON DELETE CASCADE,
    remote_id TEXT NOT NULL, kind INTEGER NOT NULL, -- 0 single, 1 series, 2 listed time, 3 exception
    series TEXT, original TEXT, removed INTEGER NOT NULL,
    starts INTEGER NOT NULL, ends INTEGER NOT NULL, -- of a whole series, for one. Days count as in UTC.
    asks INTEGER NOT NULL, updated INTEGER NOT NULL, generation INTEGER NOT NULL,
    here INTEGER,                         -- work this series out here until the check with this number is done
    born INTEGER,                         -- the event_change that created it
    unlisted INTEGER,                     -- saved from here before this check, and not listed by the server yet
    data TEXT NOT NULL, UNIQUE(calendar, remote_id)) STRICT;
CREATE INDEX event_unlisted ON event(calendar) WHERE unlisted IS NOT NULL;
CREATE INDEX event_born ON event(born) WHERE born IS NOT NULL;
CREATE INDEX event_time ON event(calendar, ends, starts);
CREATE INDEX event_series ON event(calendar, series) WHERE series IS NOT NULL;
CREATE INDEX event_asks ON event(ends) WHERE asks = 1;
CREATE TABLE event_aside(
    calendar INTEGER NOT NULL REFERENCES calendar ON DELETE CASCADE, remote_id TEXT NOT NULL, error TEXT NOT NULL,
    generation INTEGER NOT NULL, PRIMARY KEY(calendar, remote_id)) STRICT, WITHOUT ROWID;
-- What the person did that the server has not confirmed. A rebuild must never touch these, and a calendar
-- or account cannot be removed while it still has some.
CREATE TABLE event_change(
    id INTEGER PRIMARY KEY AUTOINCREMENT, calendar INTEGER NOT NULL REFERENCES calendar,
    kind TEXT NOT NULL CHECK(kind IN ('create', 'update', 'delete', 'answer')),
    key TEXT NOT NULL UNIQUE,             -- lets the server recognise a second attempt
    remote_id TEXT, series TEXT, original TEXT,
    base TEXT,                            -- the event as it was when the person began
    fields TEXT NOT NULL, moved INTEGER NOT NULL DEFAULT 0, -- 1 the rule, 2 the time
    answer TEXT, comment TEXT NOT NULL DEFAULT '', tell INTEGER NOT NULL,
    busy INTEGER NOT NULL DEFAULT 0,      -- a request about it is under way
    after INTEGER,                        -- waits for this change to be saved first
    rev INTEGER NOT NULL DEFAULT 0,       -- goes up with every edit by the person
    since INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued', 'failed', 'conflict')),
    theirs TEXT, clash TEXT,              -- set together in state conflict
    tries INTEGER NOT NULL DEFAULT 0, next_try INTEGER, error TEXT) STRICT;
CREATE INDEX event_change_of ON event_change(calendar);
";

/// A calendar, for the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    pub id: i64,
    pub account: i64,
    pub name: String,
    pub color: String,
    /// The calendar's own time zone.
    pub zone: String,
    pub main: bool,
    pub can_edit: bool,
    pub shown: bool,
    /// Guests always hear about changes here. "Save without telling them" is not possible.
    pub always_tells: bool,
}

/// Facts about one account's calendars, never just "Connected" (SYNC-8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarStatus {
    /// When every calendar had last been checked.
    pub last_ok: Option<i64>,
    /// What is wrong right now, if anything.
    pub problem: Option<String>,
    /// Some calendars are still being read for the first time.
    pub incomplete: bool,
    pub events: i64,
    /// Events InWatch could not read.
    pub set_aside: i64,
    /// Changes the server has not confirmed.
    pub unsaved: i64,
}

/// Where the check of one calendar stands.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    pub position: Option<Position>,
    pub window: (i64, i64),
    pub round: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Applied {
    Yes,
    /// The calendar was reset meanwhile.
    Reset,
    /// Something in it was saved from here after this was asked for, so it may be too old. Ask again.
    TooOld,
}

fn number(k: Kind) -> i64 {
    match k {
        Kind::Single => 0,
        Kind::Series => 1,
        Kind::Occurrence => 2,
        Kind::Exception => 3,
    }
}
pub(crate) fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("plain data")
}
pub(crate) fn unjson<T: serde::de::DeserializeOwned>(i: usize, s: &str) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e)))
}

/// Saves one event as the server has it. An older answer that arrives late changes nothing.
pub(crate) fn put(tx: &Transaction, calendar: i64, e: &Event) -> Result<()> {
    let f = &e.fields;
    let ends = match e.kind {
        // A rule InWatch cannot read stays visible, with a note.
        Kind::Series => repeat::finish(&f.start, &f.end, &f.repeat).unwrap_or(None).unwrap_or(i64::MAX),
        _ => f.end.index(),
    };
    let asks = e.my_answer == Some(Answer::Waiting) && !e.called_off && !e.removed && e.kind != Kind::Occurrence;
    tx.prepare_cached(
        "INSERT INTO event(calendar, remote_id, kind, series, original, removed, starts, ends, asks, updated, data, generation)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, generation FROM calendar WHERE id = ?1
         ON CONFLICT(calendar, remote_id) DO UPDATE SET generation = excluded.generation, unlisted = NULL,
            kind = iif(updated > ?10 AND ?10 > 0, kind, ?3), series = iif(updated > ?10 AND ?10 > 0, series, ?4),
            original = iif(updated > ?10 AND ?10 > 0, original, ?5), removed = iif(updated > ?10 AND ?10 > 0, removed, ?6),
            starts = iif(updated > ?10 AND ?10 > 0, starts, ?7), ends = iif(updated > ?10 AND ?10 > 0, ends, ?8),
            asks = iif(updated > ?10 AND ?10 > 0, asks, ?9), data = iif(updated > ?10 AND ?10 > 0, data, ?11),
            updated = max(updated, ?10)",
    )?
    .execute(params![
        calendar,
        e.remote_id,
        number(e.kind),
        e.series,
        e.original.as_ref().map(|o| o.key()),
        e.removed,
        f.start.index(),
        ends,
        asks,
        e.updated,
        json(e)
    ])?;
    tx.prepare_cached("DELETE FROM event_aside WHERE calendar = ? AND remote_id = ?")?.execute(params![calendar, e.remote_id])?;
    Ok(())
}
/// Removes an event, and every time of it if it was a series.
pub(crate) fn remove(tx: &Transaction, calendar: i64, remote: &str) -> Result<()> {
    tx.prepare_cached(
        "DELETE FROM event WHERE id IN (SELECT id FROM event WHERE calendar = ?1 AND remote_id = ?2
            UNION ALL SELECT id FROM event WHERE calendar = ?1 AND series = ?2)",
    )?
    .execute(params![calendar, remote])?;
    tx.prepare_cached("DELETE FROM event_aside WHERE calendar = ? AND remote_id = ?")?.execute(params![calendar, remote])?;
    Ok(())
}

/// Removes the parts of an event or series that are not listed.
fn only(tx: &Transaction, calendar: i64, remote: &str, parts: &[String]) -> Result<()> {
    let mut q = tx.prepare_cached(
        "SELECT id, remote_id FROM event WHERE calendar = ?1 AND remote_id = ?2
            UNION ALL SELECT id, remote_id FROM event WHERE calendar = ?1 AND series = ?2",
    )?;
    let l: Vec<(i64, String)> = q.query_map(params![calendar, remote], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let parts: HashSet<&str> = parts.iter().map(String::as_str).collect();
    for (id, _) in l.iter().filter(|(_, r)| !parts.contains(r.as_str())) {
        tx.prepare_cached("DELETE FROM event WHERE id = ?")?.execute([id])?;
    }
    // Parts are named after the whole, followed by `#`. `$` comes right after that.
    tx.prepare_cached(
        "DELETE FROM event_aside WHERE calendar = ?1 AND (remote_id = ?2 OR (remote_id > ?2 || '#' AND remote_id < ?2 || '$'))",
    )?
    .execute(params![calendar, remote])?;
    Ok(())
}

pub(crate) const ROW: &str =
    "SELECT e.id, e.calendar, e.here IS NOT NULL OR c.lists_times = 0, e.data FROM event e JOIN calendar c ON c.id = e.calendar";
pub(crate) fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row { id: r.get(0)?, calendar: r.get(1)?, here: r.get(2)?, event: unjson(3, &r.get::<_, String>(3)?)? })
}

impl Store {
    // ---- Calendars ----

    /// Replaces the list of calendars. A calendar with unsaved changes is kept until those are settled.
    pub(crate) fn set_calendars(&self, account: i64, l: &[RemoteCalendar], t: Traits) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        tx.execute("UPDATE calendar SET gone = 1 WHERE account = ?", [account])?;
        for c in l {
            tx.execute(
                "INSERT INTO calendar(account, remote_id, name, color, zone, main, can_edit, reminders, lists_times, always_tells, own)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) ON CONFLICT(account, remote_id) DO UPDATE SET gone = 0,
                    name = ?3, color = ?4, zone = ?5, main = ?6, can_edit = ?7, reminders = ?8, lists_times = ?9, always_tells = ?10, own = ?11",
                params![
                    account,
                    c.remote_id,
                    c.name,
                    c.color,
                    c.zone,
                    c.main,
                    c.can_edit,
                    json(&c.reminders),
                    t.lists_times,
                    t.always_tells,
                    c.own
                ],
            )?;
        }
        tx.execute(
            "DELETE FROM calendar WHERE account = ? AND gone = 1 AND NOT EXISTS(SELECT 1 FROM event_change WHERE calendar = calendar.id)",
            [account],
        )?;
        tx.commit()?;
        self.calendar_changed.send_replace(());
        Ok(())
    }
    pub fn calendars(&self) -> Result<Vec<Calendar>> {
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT id, account, name, color, zone, main, can_edit, shown, always_tells FROM calendar WHERE gone = 0
             ORDER BY account, main DESC, name COLLATE NOCASE, id",
        )?;
        Ok(s.query_map([], |r| {
            Ok(Calendar {
                id: r.get(0)?,
                account: r.get(1)?,
                name: r.get(2)?,
                color: r.get(3)?,
                zone: r.get(4)?,
                main: r.get(5)?,
                can_edit: r.get(6)?,
                shown: r.get(7)?,
                always_tells: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    /// Shows or hides a calendar. It stays up to date either way.
    pub fn show_calendar(&self, id: i64, shown: bool) -> Result<()> {
        self.w().execute("UPDATE calendar SET shown = ? WHERE id = ?", params![shown, id])?;
        self.calendar_changed.send_replace(());
        Ok(())
    }
    pub(crate) fn calendar_ids(&self, account: i64) -> Result<Vec<i64>> {
        let db = self.w_sync();
        let mut s = db.prepare_cached("SELECT id FROM calendar WHERE account = ? AND gone = 0 ORDER BY main DESC, shown DESC, id")?;
        Ok(s.query_map([account], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn calendar_target(&self, id: i64) -> Result<Option<Target>> {
        let db = self.r();
        let mut s = db.prepare_cached("SELECT remote_id, zone FROM calendar WHERE id = ?")?;
        Ok(s.query_row([id], |r| Ok(Target { remote_id: r.get(0)?, zone: r.get(1)? })).optional()?)
    }

    // ---- Checking for changes ----

    /// Begins a check. Starts a complete listing when one is due, or when the window of dates has to move.
    pub(crate) fn begin_round(&self, id: i64, relist_after: i64, default: (i64, i64)) -> Result<Option<Place>> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        let q = "SELECT position, listing, lists_times, window_from, window_to, last_listing FROM calendar WHERE id = ?";
        let row = tx.prepare_cached(q)?.query_row([id], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        });
        let Some((position, listing, times, mut from, mut to, last)) = row.optional()? else { return Ok(None) };
        let now = now_ms();
        // The window moves along long before the person can reach its end.
        let moves = times && (to == 0 || default.1 - to > 60 * DAY);
        let due = last.is_some_and(|l| now - l >= relist_after);
        let mut position = position.and_then(|p| Position::new(&p));
        if position.is_none() || moves || (due && !listing) {
            if moves {
                from = if from == 0 { default.0 } else { from.min(default.0) };
                to = to.max(default.1);
            }
            tx.execute(
                "UPDATE calendar SET position = NULL, listing = 1, generation = generation + 1, window_from = ?, window_to = ?,
                    last_listing = iif(last_listing = 0, 1, last_listing) WHERE id = ?",
                [from, to, id],
            )?;
            position = None;
        }
        let round = tx.query_row("UPDATE calendar SET round = round + 1 WHERE id = ? RETURNING round", [id], |r| r.get(0))?;
        tx.commit()?;
        Ok(Some(Place { position, window: (from, to), round }))
    }

    /// Applies one page of changes and the position that covers them, together or not at all (SYNC-1).
    /// Changes nothing if the calendar is no longer at `at`, or if a save from here crossed this answer.
    pub(crate) fn apply_events(&self, id: i64, at: &Place, c: &Changes, asked: Instant) -> Result<Applied> {
        let mut db = self.w_sync();
        // Only an event that says when it changed can be told from an older version of itself.
        let undated = |i: &Change| match i {
            Change::Only(r, _) => Some(r.clone()),
            Change::Changed(e) if e.updated == 0 => Some(e.series.as_ref().unwrap_or(&e.remote_id).clone()),
            _ => None,
        };
        let saves = self.calendar_saves.lock();
        if !saves.is_empty() && c.items.iter().filter_map(undated).any(|r| saves.get(&(id, r)).is_some_and(|t| *t >= asked)) {
            return Ok(Applied::TooOld);
        }
        drop(saves);
        let tx = db.transaction()?;
        let moved = tx
            .prepare_cached("UPDATE calendar SET position = ?1 WHERE id = ?2 AND position IS ?3 AND round = ?4")?
            .execute(params![c.next.as_str(), id, at.position.as_ref().map(Position::as_str), at.round])?;
        if moved == 0 {
            return Ok(Applied::Reset);
        }
        for i in &c.items {
            match i {
                Change::Changed(e) => put(&tx, id, e)?,
                Change::Gone(r) => remove(&tx, id, r)?,
                Change::Only(r, parts) => only(&tx, id, r, parts)?,
                Change::Unreadable(r, why) => {
                    // The copy from before stays, because it is better than nothing.
                    tx.prepare_cached(
                        "UPDATE event SET generation = (SELECT generation FROM calendar WHERE id = ?1) WHERE id IN (SELECT id FROM event
                        WHERE calendar = ?1 AND remote_id = ?2 UNION ALL SELECT id FROM event WHERE calendar = ?1 AND series = ?2)",
                    )?
                    .execute(params![id, r])?;
                    tx.prepare_cached("INSERT OR REPLACE INTO event_aside SELECT id, ?2, ?3, generation FROM calendar WHERE id = ?1")?
                        .execute(params![id, r, why])?;
                }
            }
        }
        if !c.more {
            // After a complete listing, whatever it did not mention is gone.
            for t in ["event", "event_aside"] {
                tx.prepare_cached(&format!(
                    "DELETE FROM {t} WHERE calendar = ?1 AND (SELECT listing FROM calendar WHERE id = ?1)
                        AND generation < (SELECT generation FROM calendar WHERE id = ?1)"
                ))?
                .execute([id])?;
            }
            // The server has had time to list the times of series that were saved from here.
            tx.prepare_cached(
                "UPDATE event SET here = NULL WHERE calendar = ?1 AND here <= ?2 AND (here <= ?2 - 3
                    OR EXISTS(SELECT 1 FROM event o WHERE o.calendar = ?1 AND o.series = event.remote_id))",
            )?
            .execute([id, at.round])?;
            tx.prepare_cached(
                "UPDATE calendar SET last_listing = iif(listing AND last_listing IS NOT 0, ?1, last_listing), listing = 0, last_ok = ?1, problem = NULL WHERE id = ?2",
            )?
            .execute([now_ms(), id])?;
        }
        tx.commit()?;
        if !c.items.is_empty() || !c.more {
            self.calendar_changed.send_replace(());
        }
        Ok(Applied::Yes)
    }
    /// The server no longer accepts the position: list everything again, keeping what is here meanwhile.
    pub(crate) fn relist(&self, id: i64) -> Result<()> {
        self.w_sync().execute("UPDATE calendar SET position = NULL, round = round + 1 WHERE id = ?", [id])?;
        Ok(())
    }
    /// Listed times whose series has not arrived.
    pub(crate) fn missing_series(&self, id: i64) -> Result<Vec<String>> {
        let db = self.w_sync();
        let mut s = db.prepare_cached(
            "SELECT DISTINCT o.series FROM event o WHERE o.calendar = ?1 AND o.kind = 2
                AND NOT EXISTS(SELECT 1 FROM event s WHERE s.calendar = ?1 AND s.remote_id = o.series)",
        )?;
        Ok(s.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// New events from here that the server still has not listed. If someone removed one before it was
    /// listed, the list of changes may never mention it, so these have to be looked at one by one.
    pub(crate) fn unlisted(&self, id: i64) -> Result<Vec<String>> {
        let db = self.w_sync();
        let mut s = db.prepare_cached(
            "SELECT e.remote_id FROM event e JOIN calendar c ON c.id = e.calendar WHERE e.calendar = ? AND e.unlisted <= c.round",
        )?;
        Ok(s.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The answer to that look: the event is still there, or it is gone.
    pub(crate) fn looked_at(&self, id: i64, remote: &str, there: bool) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        if there {
            // Outside the listed dates it will never be listed, and at some point looking is enough.
            tx.execute(
                "UPDATE event SET unlisted = NULL WHERE calendar = ?1 AND remote_id = ?2 AND EXISTS(SELECT 1 FROM calendar c WHERE c.id = ?1
                    AND (c.lists_times = 0 OR ends < c.window_from OR starts >= c.window_to OR c.round - unlisted > 10))",
                params![id, remote],
            )?;
        } else {
            remove(&tx, id, remote)?;
        }
        tx.commit()?;
        drop(db);
        self.calendar_changed.send_replace(());
        Ok(())
    }
    pub(crate) fn save_event(&self, id: i64, e: &Event) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        put(&tx, id, e)?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn calendar_problem(&self, id: i64, e: &str) -> Result<()> {
        self.w_sync().execute("UPDATE calendar SET problem = ? WHERE id = ?", params![e, id])?;
        self.calendar_changed.send_replace(());
        Ok(())
    }

    /// Records what is wrong with the account as a whole, or that nothing is.
    pub(crate) fn calendars_problem(&self, account: i64, e: Option<&str>) -> Result<()> {
        self.w_sync().execute("UPDATE account SET calendar_problem = ? WHERE id = ?", params![e, account])?;
        self.calendar_changed.send_replace(());
        Ok(())
    }
    pub(crate) fn needs_listing(&self, account: i64) -> Result<bool> {
        let q = "SELECT EXISTS(SELECT 1 FROM calendar WHERE account = ? AND gone = 0 AND (position IS NULL OR last_listing = 0))";
        Ok(self.w_sync().prepare_cached(q)?.query_row([account], |r| r.get(0))?)
    }
    /// Stop waiting between attempts to save.
    pub(crate) fn changes_now(&self, account: i64) -> Result<()> {
        let q = "UPDATE event_change SET next_try = NULL WHERE next_try IS NOT NULL AND calendar IN (SELECT id FROM calendar WHERE account = ?)";
        self.w().execute(q, [account])?;
        Ok(())
    }

    /// Makes sure that these dates are on this computer, for services that list only a window of dates.
    /// Returns false while they are still on their way, so the screen can say so.
    pub fn want_dates(&self, from: i64, to: i64) -> Result<bool> {
        let inside = "lists_times = 0 OR (window_from <= ?1 AND window_to >= ?2)";
        let ready = format!("SELECT count(*) FROM calendar WHERE gone = 0 AND NOT (({inside}) AND listing = 0 AND position IS NOT NULL)");
        let n: i64 = self.r().prepare_cached(&ready)?.query_row([from, to], |r| r.get(0))?;
        if n == 0 {
            return Ok(true);
        }
        let changed = self.w().execute(
            &format!(
                "UPDATE calendar SET position = NULL, round = round + 1, window_from = min(window_from, ?1), window_to = max(window_to, ?2)
                 WHERE window_to > 0 AND NOT ({inside})"
            ),
            [from - 90 * DAY, to + 90 * DAY],
        );
        if changed? > 0 {
            self.calendar_wanted.send_replace(());
        }
        Ok(false)
    }

    /// Throws away the local copy of an account's calendars and reads them again. Unsaved changes stay (SYNC-9).
    pub fn rebuild_calendars(&self, account: i64) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        for t in ["event", "event_aside"] {
            tx.execute(&format!("DELETE FROM {t} WHERE calendar IN (SELECT id FROM calendar WHERE account = ?)"), [account])?;
        }
        // A new round number makes an answer that is still on its way useless.
        tx.execute(
            "UPDATE calendar SET position = NULL, last_listing = NULL, last_ok = NULL, round = round + 1 WHERE account = ?",
            [account],
        )?;
        tx.commit()?;
        self.calendar_changed.send_replace(());
        self.calendar_wanted.send_replace(());
        Ok(())
    }

    pub fn calendar_status(&self, account: i64) -> Result<CalendarStatus> {
        let db = self.r();
        let s = db.query_row(
            "SELECT iif(count(*) = count(last_ok), min(last_ok), NULL),
                coalesce((SELECT calendar_problem FROM account WHERE id = ?1), max(problem)), count(*) = 0 OR count(*) > count(last_ok)
             FROM calendar WHERE account = ?1 AND gone = 0",
            [account],
            |r| Ok(CalendarStatus { last_ok: r.get(0)?, problem: r.get(1)?, incomplete: r.get(2)?, ..Default::default() }),
        )?;
        let n = |t: &str| {
            db.query_row(&format!("SELECT count(*) FROM {t} x JOIN calendar c ON c.id = x.calendar WHERE c.account = ?"), [account], |r| {
                r.get(0)
            })
        };
        Ok(CalendarStatus { events: n("event")?, set_aside: n("event_aside")?, unsaved: n("event_change")?, ..s })
    }
    /// Changes whenever something in the calendars does, so the screen knows when to read again.
    pub fn watch_calendars(&self) -> tokio::sync::watch::Receiver<()> {
        self.calendar_changed.subscribe()
    }
}
