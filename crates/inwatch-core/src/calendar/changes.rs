//! What the person does with events. Every change is on disk before the screen shows it, waits in a queue
//! until the server confirms it, and is never lost or saved twice (CAL-2, CAL-3).
//!
//! Before an existing event is changed, InWatch reads it again and writes only what the person changed.
//! That also settles an attempt whose answer was lost: if the server already has the change, nothing is
//! left to write and no guest is told twice.
use super::{
    Answer, Event, Field, Fields, Kind, When,
    agenda::{EventRef, Row},
    repeat,
    store::{ROW, json, put, remove, row, unjson},
};
use crate::{
    compose::new_message_id,
    outbox::Notice,
    store::{Durable, Result, Store, StoreError, now_ms},
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Deserialize;
use std::{collections::HashSet, time::Duration};

/// A change that is not saved within this time gets a visible notice.
const NOTICE_AFTER: i64 = 30_000;

/// Whether guests hear about a change. InWatch always asks (CAL-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notify {
    Everyone,
    Nobody,
}

/// How much of a repeating event a change is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    One,
    /// This time and all later ones.
    Following,
    All,
}

#[derive(Debug)]
pub enum SaveError {
    /// Guests are involved. Ask the person, then pass their choice.
    AskAboutGuests,
    /// Something the person can correct.
    Correct(String),
    Store(StoreError),
}
impl<E: Into<StoreError>> From<E> for SaveError {
    fn from(e: E) -> Self {
        SaveError::Store(e.into())
    }
}
impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::AskAboutGuests => f.write_str("Choose whether to tell the guests"),
            SaveError::Correct(e) => f.write_str(e),
            SaveError::Store(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for SaveError {}
type Saving<T> = std::result::Result<T, SaveError>;
fn correct<T>(e: impl Into<String>) -> Saving<T> {
    Err(SaveError::Correct(e.into()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wish {
    Create,
    Update,
    Delete,
    Answer { answer: Answer, comment: String },
}

/// How a change affects the times of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moved {
    No,
    Rule,
    /// All of them are at other times now, so earlier exceptions no longer fit.
    Time,
}
impl Moved {
    fn between(a: &Fields, b: &Fields) -> Self {
        if !Field::Time.same(a, b) {
            Moved::Time
        } else if !Field::Repeat.same(a, b) {
            Moved::Rule
        } else {
            Moved::No
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Queued,
    Failed,
    Conflict,
}

/// A change the server has not confirmed.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    pub id: i64,
    pub calendar: i64,
    pub wish: Wish,
    pub key: String,
    pub remote_id: Option<String>,
    /// Set for one time of a series, together with `original`.
    pub series: Option<String>,
    pub original: Option<String>,
    pub base: Option<Event>,
    pub fields: Fields,
    pub moved: Moved,
    pub tell: bool,
    pub rev: i64,
    pub since: i64,
    pub state: State,
    pub theirs: Option<Event>,
    pub clash: Vec<Field>,
    pub tries: i64,
    pub error: Option<String>,
    /// Waits for this change to be saved first.
    pub after: Option<i64>,
}

impl Pending {
    /// Belongs to a series that is not saved itself yet.
    pub fn is_part_of(&self, new: &Pending) -> bool {
        self.after == Some(new.id) && self.series.is_none() && self.original.is_some()
    }
    pub fn is_answer(&self) -> bool {
        matches!(self.wish, Wish::Answer { .. })
    }
    pub fn is_about(&self, calendar: i64, e: &Event) -> bool {
        self.calendar == calendar
            && (self.remote_id.as_deref() == Some(&e.remote_id)
                || (self.series.is_some() && self.series == e.series && self.original == e.original.as_ref().map(When::key)))
    }
    /// Whether the service made this event for this request.
    pub fn made(&self, e: &Event) -> bool {
        made_with(&self.key, e)
    }
    /// The person removed this, and nothing has gone wrong with that.
    pub fn hides(&self) -> bool {
        self.wish == Wish::Delete && self.state == State::Queued
    }
    /// Whether an exception still has a place in the series after this change.
    pub fn keeps(&self, exception: &Event) -> bool {
        match (self.moved, &exception.original) {
            (Moved::Time, _) => false,
            (Moved::Rule, Some(o)) => repeat::gives(&self.fields, o),
            _ => true,
        }
    }
    /// Why this is not saved, unless it is simply on its way.
    pub fn notice(&self, problem: Option<&str>, now: i64) -> Option<Notice> {
        let n = |reason: String, next_step| Some(Notice { reason, next_step });
        match self.state {
            State::Conflict => {
                let l: Vec<_> = self.clash.iter().map(|f| f.name()).collect();
                n(format!("Someone changed this event elsewhere at the same time: {}.", l.join(", ")), "Choose Keep Mine or Use Theirs.")
            }
            State::Failed if self.is_gone() => {
                n("This event was deleted elsewhere.".into(), "Save your version as a new event, or discard it.")
            }
            State::Failed => n(
                self.error.clone().unwrap_or("The calendar service refused this change".into()),
                "Correct it and save it again, or discard it.",
            ),
            State::Queued if problem.is_some() || now - self.since >= NOTICE_AFTER => {
                let e = problem.map(str::to_string).or(self.error.clone());
                n(
                    e.unwrap_or("The calendar service has not answered yet".into()),
                    "It is saved here and InWatch keeps trying. You can also discard it.",
                )
            }
            State::Queued => None,
        }
    }
    fn is_gone(&self) -> bool {
        self.error.as_deref() == Some(GONE)
    }
}
const GONE: &str = "gone";

/// Whether the request with this key created the event. The key is the ID at Google and the name of the
/// file on a CalDAV server.
fn made_with(key: &str, e: &Event) -> bool {
    let id = e.remote_id.strip_suffix(".ics").unwrap_or(&e.remote_id);
    !key.is_empty() && (e.made_by == key || id.rsplit('/').next() == Some(key))
}

/// One entry for the list of unsaved changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsaved {
    pub id: i64,
    pub account: i64,
    pub calendar: i64,
    /// "New event", "Change", "Removal" or "Answer".
    pub what: &'static str,
    pub fields: Fields,
    /// `None` while everything goes as it should.
    pub notice: Option<Notice>,
    /// The other version, when the person has to choose.
    pub theirs: Option<Fields>,
    /// The event is gone, so this can only become a new one.
    pub only_as_new: bool,
}

/// Puts the person's changes on top of what the server has now. Fails with the parts that both changed.
pub(crate) fn merge(base: &Fields, want: &Fields, now: &Fields) -> std::result::Result<(Fields, Vec<Field>), Vec<Field>> {
    let (mut out, mut changed, mut clash) = (now.clone(), vec![], vec![]);
    for f in Field::ALL {
        if f.same(base, want) || f.same(now, want) {
            continue;
        }
        if f == Field::Guests {
            // Guests are people, not a text: apply who was added, removed or changed.
            let is = |a: &super::Guest, b: &super::Guest| a.email.eq_ignore_ascii_case(&b.email);
            out.guests.retain(|g| want.guests.iter().any(|w| is(g, w)) || !base.guests.iter().any(|b| is(g, b)));
            for w in &want.guests {
                let before = base.guests.iter().find(|b| is(w, b));
                match out.guests.iter_mut().find(|g| is(g, w)) {
                    Some(g) if before.is_none_or(|b| b.optional != w.optional) => g.optional = w.optional,
                    None if before.is_none() => out.guests.push(w.clone()),
                    _ => {}
                }
            }
            if !f.same(now, &out) {
                changed.push(f);
            }
        } else if f.same(base, now) {
            f.copy(want, &mut out);
            changed.push(f);
        } else {
            clash.push(f);
        }
    }
    if clash.is_empty() { Ok((out, changed)) } else { Err(clash) }
}

/// The person has seen the other version and wants their own. What they never touched stays as it is there.
fn over(base: &Fields, want: &Fields, theirs: &Fields) -> Fields {
    let mut out = theirs.clone();
    for f in Field::ALL.into_iter().filter(|f| !f.same(base, want)) {
        f.copy(want, &mut out);
    }
    out
}

fn check(f: &Fields) -> Saving<()> {
    match (&f.start, &f.end) {
        (When::Day(a), When::Day(b)) if b <= a => return correct("The event must last at least one day"),
        (When::Time { at: a, .. }, When::Time { at: b, .. }) if b < a => return correct("The event ends before it starts"),
        (When::Day(_), When::Day(_)) | (When::Time { .. }, When::Time { .. }) => {}
        _ => return correct("An event either takes whole days or has a start and an end time"),
    }
    for w in [&f.start, &f.end] {
        if let When::Time { zone, .. } = w
            && super::time::known(zone).is_none()
        {
            return correct(format!("InWatch does not know the time zone \"{zone}\""));
        }
    }
    if let Some(g) = f.guests.iter().find(|g| !g.email.trim().split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.'))) {
        return correct(format!("\"{}\" is not a complete email address", g.email));
    }
    if !f.repeat.is_empty() {
        repeat::check(&f.start, &f.repeat).map_err(SaveError::Correct)?;
    }
    Ok(())
}

/// Facts about the calendar a change goes to.
struct Home {
    can_edit: bool,
    always_tells: bool,
    address: String,
}

/// A row for the queue.
struct New<'a> {
    calendar: i64,
    kind: &'a str,
    remote_id: Option<&'a str>,
    series: Option<&'a str>,
    original: Option<String>,
    base: Option<&'a Event>,
    fields: &'a Fields,
    moved: Moved,
    tell: bool,
    after: Option<i64>,
}

impl Store {
    // ---- What the person can do ----

    /// Adds an event. Once this returns, it is on disk and on the calendar.
    pub fn new_event(&self, calendar: i64, f: &Fields, n: Option<Notify>) -> Saving<i64> {
        check(f)?;
        let h = self.home(calendar)?;
        if !h.can_edit {
            return correct("You can only look at this calendar, not change it");
        }
        let tell = self.choice(&h, None, f, n, true)?;
        let new = New {
            calendar,
            kind: "create",
            remote_id: None,
            series: None,
            original: None,
            base: None,
            fields: f,
            moved: Moved::No,
            tell,
            after: None,
        };
        let id = self.changing(|tx| insert(tx, &new))?;
        Ok(id)
    }

    /// Changes an event. `f` is the item's fields as the person left them.
    pub fn change_event(&self, at: &EventRef, scope: Scope, f: &Fields, n: Option<Notify>) -> Saving<()> {
        // A new event can be saved at this very moment. Then look again at what it became.
        while !self.change_once(at, scope, f, n)? {}
        Ok(())
    }
    /// Returns false, changing nothing, if the change it wanted to correct was just saved.
    fn change_once(&self, at: &EventRef, scope: Scope, f: &Fields, n: Option<Notify>) -> Saving<bool> {
        check(f)?;
        let gone = || SaveError::Correct("This event is no longer on the calendar".into());
        let shown = self.item(at, "UTC")?.ok_or_else(gone)?;
        let (r, p) = self.look_up(at)?.ok_or_else(gone)?;
        let calendar = shown.calendar;
        let h = self.home(calendar)?;
        let theirs_only = [Field::Busy, Field::Private, Field::Reminders];
        let changed: Vec<Field> = Field::ALL.into_iter().filter(|x| !x.same(&shown.fields, f)).collect();
        if !shown.can_edit && changed.iter().any(|x| !theirs_only.contains(x)) {
            return correct("Only the organizer can change this event");
        }
        let others = changed.iter().any(|x| !theirs_only.contains(x));
        let Some(r) = r else {
            // Not on the server yet, so there is only the change to correct.
            let p = p.ok_or_else(gone)?;
            if shown.repeats && scope != Scope::All && at.original.as_deref() != Some(&p.fields.start.key()) {
                return correct("This repeating event has to be saved before you can change only some of its times");
            }
            let f = self.whole(&p.fields, at, &shown.fields, f)?;
            let tell = self.choice(&h, None, &f, n, others)?;
            return self.changing(|tx| {
                let Some(p) = pending_one(tx, p.id)? else { return Ok(false) };
                edit(tx, &p, &f, tell || p.tell)?;
                for q in all_pending(tx)?.iter().filter(|q| q.is_part_of(&p)) {
                    if q.base.as_ref().and_then(|b| b.original.as_ref()).is_none_or(|o| !repeat::gives(&f, o)) {
                        tx.execute("DELETE FROM event_change WHERE id = ?", [q.id])?;
                    }
                }
                Ok(true)
            });
        };
        let e = &r.event;
        let original = e.original.clone().or_else(|| When::from_key(at.original.as_deref()?, &e.fields.start));
        let repeats = e.kind != Kind::Single;
        if !repeats || (scope == Scope::One && original.is_some()) {
            let mut f = f.clone();
            let base = if repeats { self.one_time(&r, original.as_ref())? } else { e.clone() };
            if repeats {
                f.repeat.clear();
            }
            let tell = self.choice(&h, Some(&base), &f, n, others)?;
            let new = New {
                calendar,
                kind: "update",
                remote_id: (!base.remote_id.is_empty()).then_some(&base.remote_id),
                series: base.series.as_deref(),
                original: base.original.as_ref().map(When::key),
                base: Some(&base),
                fields: &f,
                moved: if repeats { Moved::No } else { Moved::between(&base.fields, &f) },
                tell,
                after: None,
            };
            return self.changing(|tx| upsert(tx, &new).map(|()| true));
        }
        let s = self.series_of(&r)?.ok_or_else(gone)?;
        let current = self.pending_for(calendar, &s.event)?.map_or_else(|| s.event.fields.clone(), |p| p.fields);
        let original = original.ok_or_else(gone)?;
        let whole = |fields: &Fields, tell: bool, after: Option<i64>, tx: &Transaction| {
            let new = New {
                calendar,
                kind: "update",
                remote_id: Some(&s.event.remote_id),
                series: None,
                original: None,
                base: Some(&s.event),
                fields,
                moved: Moved::between(&s.event.fields, fields),
                tell,
                after,
            };
            upsert(tx, &new)
        };
        let split = if scope == Scope::Following {
            repeat::split(&current.start, &current.repeat, &original).map_err(SaveError::Correct)?
        } else {
            None
        };
        let Some((head, tail)) = split else {
            let f = self.whole(&current, at, &shown.fields, f)?;
            let tell = self.choice(&h, Some(&s.event), &f, n, others)?;
            return self.changing(|tx| whole(&f, tell, None, tx).map(|()| true));
        };
        // The later times become a series of their own. It is saved before the first one is cut short, so
        // that nothing can go missing in between.
        let mut later = over(&shown.fields, f, &current);
        (later.start, later.end) = (f.start.clone(), f.end.clone());
        later.repeat = if Field::Repeat.same(&shown.fields, f) {
            repeat::shift(&original, &tail, &original, &f.start).map_err(SaveError::Correct)?.1
        } else {
            f.repeat.clone()
        };
        check(&later)?;
        // Times that were changed or removed before stay that way, unless all of them move now.
        let mut stay = vec![];
        if later.start.key() == original.key() && Field::Repeat.same(&shown.fields, f) {
            stay = self.own_times(calendar, &s.event)?;
            stay.retain(|e| e.original.as_ref().is_some_and(|o| o.index() > original.index()));
            for e in &mut stay {
                e.fields = along(&s.event, &current, &later, e, false);
            }
        }
        let new_series = Event { remote_id: String::new(), ..s.event.clone() };
        let earlier = Fields { repeat: head, ..current };
        let tell = self.choice(&h, Some(&s.event), &later, n, others)?;
        self.changing(|tx| {
            let new = New {
                calendar,
                kind: "create",
                remote_id: None,
                series: None,
                original: None,
                base: None,
                fields: &later,
                moved: Moved::No,
                tell,
                after: None,
            };
            let first = insert(tx, &new)?;
            keep(tx, calendar, first, tell, &new_series, &later, &stay)?;
            whole(&earlier, tell, Some(first), tx).map(|()| true)
        })
    }

    /// Removes an event. For a meeting that the person organizes, this calls it off.
    pub fn delete_event(&self, at: &EventRef, scope: Scope, n: Option<Notify>) -> Saving<()> {
        while !self.delete_once(at, scope, n)? {}
        Ok(())
    }
    fn delete_once(&self, at: &EventRef, scope: Scope, n: Option<Notify>) -> Saving<bool> {
        let gone = || SaveError::Correct("This event is no longer on the calendar".into());
        let (r, p) = self.look_up(at)?.ok_or_else(gone)?;
        let Some(r) = r else {
            let p = p.ok_or_else(gone)?;
            if at.original.is_some() && scope != Scope::All && at.original.as_deref() != Some(&p.fields.start.key()) {
                return correct("This repeating event has to be saved before you can remove only some of its times");
            }
            return self.changing(|tx| {
                let Some(p) = pending_one(tx, p.id)? else { return Ok(false) };
                tx.execute("DELETE FROM event_change WHERE after = ? AND series IS NULL AND original IS NOT NULL", [p.id])?;
                tx.execute("UPDATE event_change SET after = NULL WHERE after = ?", [p.id])?;
                if p.tries == 0 {
                    tx.execute("DELETE FROM event_change WHERE id = ?", [p.id])?;
                } else {
                    // The server may have it already. The key finds it.
                    tx.execute(
                        "UPDATE event_change SET kind = 'delete', state = 'queued', rev = rev + 1, next_try = NULL, since = ? WHERE id = ?",
                        [now_ms(), p.id],
                    )?;
                }
                Ok(true)
            });
        };
        let h = self.home(r.calendar)?;
        if !h.can_edit {
            return correct("You can only look at this calendar, not change it");
        }
        let e = &r.event;
        let original = e.original.clone().or_else(|| When::from_key(at.original.as_deref()?, &e.fields.start));
        let repeats = e.kind != Kind::Single;
        let one = !repeats || (scope == Scope::One && original.is_some());
        let base = match (repeats, one) {
            (false, _) => e.clone(),
            (true, true) => self.one_time(&r, original.as_ref())?,
            (true, false) => self.series_of(&r)?.ok_or_else(gone)?.event,
        };
        // Someone else's meeting only leaves this calendar.
        let tell = if e.mine || e.can_edit { self.choice(&h, Some(&base), &base.fields, n, true)? } else { n == Some(Notify::Everyone) };
        if !one && scope == Scope::Following {
            let current = self.pending_for(r.calendar, &base)?.map_or_else(|| base.fields.clone(), |p| p.fields);
            let cut = repeat::split(&current.start, &current.repeat, &original.ok_or_else(gone)?).map_err(SaveError::Correct)?;
            if let Some((head, _)) = cut {
                let f = Fields { repeat: head, ..current };
                let new = New {
                    calendar: r.calendar,
                    kind: "update",
                    remote_id: Some(&base.remote_id),
                    series: None,
                    original: None,
                    base: Some(&base),
                    fields: &f,
                    moved: Moved::between(&base.fields, &f),
                    tell,
                    after: None,
                };
                return self.changing(|tx| upsert(tx, &new).map(|()| true));
            }
        }
        let new = New {
            calendar: r.calendar,
            kind: "delete",
            remote_id: (!base.remote_id.is_empty()).then_some(&base.remote_id),
            series: base.series.as_deref(),
            original: base.original.as_ref().map(When::key),
            base: Some(&base),
            fields: &base.fields,
            moved: Moved::No,
            tell,
            after: None,
        };
        self.changing(|tx| {
            if base.kind == Kind::Series {
                // Changes to single times go with the series.
                tx.execute("DELETE FROM event_change WHERE calendar = ? AND series = ? AND busy = 0", params![r.calendar, base.remote_id])?;
            }
            upsert(tx, &new).map(|()| true)
        })
    }

    /// Answers an invitation. `tell` lets the organizer know, with the comment.
    pub fn answer_invitation(&self, at: &EventRef, scope: Scope, answer: Answer, comment: &str, tell: bool) -> Saving<()> {
        let gone = || SaveError::Correct("This event is no longer on the calendar".into());
        let r = self.look_up(at)?.and_then(|l| l.0).ok_or_else(gone)?;
        if r.event.my_answer.is_none() && self.series_of(&r)?.is_none_or(|s| s.event.my_answer.is_none()) {
            return correct("There is nothing to answer here");
        }
        let original = r.event.original.clone().or_else(|| When::from_key(at.original.as_deref()?, &r.event.fields.start));
        let base = match (r.event.kind, scope) {
            (Kind::Single, _) => r.event.clone(),
            (_, Scope::One) if original.is_some() => self.one_time(&r, original.as_ref())?,
            _ => self.series_of(&r)?.ok_or_else(gone)?.event,
        };
        self.changing(|tx| {
            // A newer answer replaces an older one that is still waiting.
            tx.execute(
                "DELETE FROM event_change WHERE calendar = ? AND kind = 'answer' AND busy = 0 AND remote_id IS ? AND series IS ? AND original IS ?",
                params![
                    r.calendar,
                    (!base.remote_id.is_empty()).then_some(&base.remote_id),
                    base.series,
                    base.original.as_ref().map(When::key)
                ],
            )?;
            let new = New {
                calendar: r.calendar,
                kind: "answer",
                remote_id: (!base.remote_id.is_empty()).then_some(&base.remote_id),
                series: base.series.as_deref(),
                original: base.original.as_ref().map(When::key),
                base: Some(&base),
                fields: &base.fields,
                moved: Moved::No,
                tell,
                after: None,
            };
            let id = insert(tx, &new)?;
            tx.execute("UPDATE event_change SET answer = ?, comment = ? WHERE id = ?", params![json(&answer), comment, id])?;
            Ok(())
        })
    }

    /// Everything of an account that the server has not confirmed.
    pub fn unsaved_events(&self, account: i64) -> Result<Vec<Unsaved>> {
        let homes: Vec<(i64, Option<String>)> = {
            let db = self.r();
            let mut s = db.prepare_cached(
                "SELECT c.id, coalesce(a.calendar_problem, c.problem) FROM calendar c JOIN account a ON a.id = c.account WHERE a.id = ?",
            )?;
            s.query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let now = now_ms();
        let l = self.pending()?.into_iter().filter_map(|p| {
            let (_, problem) = homes.iter().find(|(id, _)| *id == p.calendar)?;
            Some(Unsaved {
                id: p.id,
                account,
                calendar: p.calendar,
                what: match p.wish {
                    Wish::Create => "New event",
                    Wish::Update => "Change",
                    Wish::Delete => "Removal",
                    Wish::Answer { .. } => "Answer",
                },
                notice: p.notice(problem.as_deref(), now),
                theirs: p.theirs.as_ref().map(|e| e.fields.clone()),
                only_as_new: p.state == State::Failed && p.is_gone(),
                fields: p.fields,
            })
        });
        Ok(l.collect())
    }
    /// Tries a change again right away.
    pub fn try_change_again(&self, id: i64) -> Result<()> {
        self.changing(|tx| {
            tx.execute(
                "UPDATE event_change SET state = 'queued', next_try = NULL, error = NULL, since = ? WHERE id = ? AND state <> 'conflict'",
                [now_ms(), id],
            )?;
            Ok(())
        })
    }
    /// Drops a change, so the event is again as the server has it. A new event is gone. Returns false
    /// while a request about it is under way.
    pub fn discard_change(&self, id: i64) -> Result<bool> {
        self.changing(|tx| {
            let n = tx.execute("DELETE FROM event_change WHERE id = ? AND busy = 0", [id])?;
            if n == 1 {
                tx.execute("DELETE FROM event_change WHERE after = ?", [id])?;
            }
            Ok(n == 1)
        })
    }
    /// Settles a conflict in favor of the person's version.
    pub fn keep_mine(&self, id: i64) -> Result<()> {
        self.changing(|tx| {
            let Some(p) = pending_one(tx, id)? else { return Ok(()) };
            let (Some(base), Some(theirs)) = (&p.base, &p.theirs) else { return Ok(()) };
            let f = over(&base.fields, &p.fields, &theirs.fields);
            settle(tx, id, theirs, &f)
        })
    }
    /// Turns a change to an event that was deleted elsewhere into a new event.
    pub fn save_as_new(&self, id: i64) -> Result<()> {
        self.changing(|tx| {
            tx.execute(
                "UPDATE event_change SET kind = 'create', key = ?, remote_id = NULL, series = NULL, original = NULL, base = NULL, moved = 0,
                    rev = rev + 1, state = 'queued', tries = 0, next_try = NULL, error = NULL, since = ? WHERE id = ? AND state = 'failed' AND kind = 'update'",
                params![new_key(), now_ms(), id],
            )?;
            Ok(())
        })
    }

    // ---- Looking things up ----

    fn home(&self, calendar: i64) -> Saving<Home> {
        let q =
            "SELECT c.can_edit, c.always_tells, a.address FROM calendar c JOIN account a ON a.id = c.account WHERE c.id = ? AND c.gone = 0";
        let h = self
            .r()
            .prepare_cached(q)?
            .query_row([calendar], |r| Ok(Home { can_edit: r.get(0)?, always_tells: r.get(1)?, address: r.get(2)? }))
            .optional()?;
        h.ok_or_else(|| SaveError::Correct("This calendar no longer exists".into()))
    }
    /// Whether to tell guests. Refuses to go on without a choice, and never pretends to be quiet.
    fn choice(&self, h: &Home, base: Option<&Event>, f: &Fields, n: Option<Notify>, others: bool) -> Saving<bool> {
        let all = f.guests.iter().chain(base.iter().flat_map(|b| &b.fields.guests));
        if !others || !all.into_iter().any(|g| !g.email.eq_ignore_ascii_case(&h.address)) {
            return Ok(false);
        }
        match n {
            None => Err(SaveError::AskAboutGuests),
            Some(Notify::Nobody) if h.always_tells => {
                correct("This calendar service always tells guests about changes to a meeting. This cannot be saved without telling them.")
            }
            Some(n) => Ok(n == Notify::Everyone),
        }
    }
    /// The fields of a whole series after the person changed one time of it and chose all of them.
    fn whole(&self, current: &Fields, at: &EventRef, shown: &Fields, f: &Fields) -> Saving<Fields> {
        let mut out = over(shown, f, current);
        let same_rule = Field::Repeat.same(shown, f);
        out.repeat = if same_rule { current.repeat.clone() } else { f.repeat.clone() };
        (out.start, out.end) = (current.start.clone(), current.end.clone());
        if !Field::Time.same(shown, f) {
            let from = at.original.as_deref().and_then(|k| When::from_key(k, &current.start)).unwrap_or_else(|| current.start.clone());
            let lines: &[String] = if same_rule { &current.repeat } else { &[] };
            let (start, lines) = repeat::shift(&current.start, lines, &from, &f.start).map_err(SaveError::Correct)?;
            if same_rule {
                out.repeat = lines;
            }
            out.end = match (&start, &f.start, &f.end) {
                (When::Day(s), When::Day(a), When::Day(b)) => When::Day(s.saturating_add(a.until(*b).unwrap_or_default())),
                (When::Time { at: s, .. }, _, When::Time { zone, .. }) => {
                    When::Time { at: s + f.end.index() - f.start.index(), zone: zone.clone() }
                }
                _ => f.end.clone(),
            };
            out.start = start;
        }
        check(&out)?;
        Ok(out)
    }
    /// Follows a new event to what it became once it was saved.
    pub(crate) fn now_at(&self, at: &EventRef) -> Result<EventRef> {
        let mut at = at.clone();
        if let (None, Some(id)) = (at.event, at.change) {
            at.event = self.r().prepare_cached("SELECT id FROM event WHERE born = ?")?.query_row([id], |r| r.get(0)).optional()?;
            at.change = at.change.filter(|_| at.event.is_none());
        }
        Ok(at)
    }
    pub(crate) fn look_up(&self, at: &EventRef) -> Result<Option<(Option<Row>, Option<Pending>)>> {
        // Changes first: one that is saved between the two looks is then found as an event.
        if let (None, Some(id)) = (at.event, at.change)
            && let Some(p) = pending_one(&self.r(), id)?.filter(|p| p.wish == Wish::Create)
        {
            return Ok(Some((None, Some(p))));
        }
        let at = self.now_at(at)?;
        let db = self.r();
        if let Some(id) = at.event {
            let r = db.prepare_cached(&format!("{ROW} WHERE e.id = ?"))?.query_row([id], row).optional()?;
            return Ok(r.map(|r| (Some(r), None)));
        }
        Ok(None)
    }
    fn series_of(&self, r: &Row) -> Result<Option<Row>> {
        match (&r.event.series, r.event.kind) {
            (_, Kind::Series) => Ok(Some(r.clone())),
            (Some(s), _) => {
                let db = self.r();
                let mut q = db.prepare_cached(&format!("{ROW} WHERE e.calendar = ? AND e.remote_id = ?"))?;
                Ok(q.query_row(params![r.calendar, s], row).optional()?)
            }
            _ => Ok(None),
        }
    }
    /// One time of a series as an event of its own, as the server would give it.
    /// Which times of a series are gone or different, as far as this computer knows.
    fn own_times(&self, calendar: i64, s: &Event) -> Result<Vec<Event>> {
        let mut db = self.w();
        let tx = db.transaction()?; // Never committed.
        if tx.query_row("SELECT lists_times FROM calendar WHERE id = ?", [calendar], |r| r.get(0))? {
            remember_removed(&tx, calendar, s)?;
        }
        let mut q = tx.prepare_cached("SELECT data FROM event WHERE calendar = ? AND series = ? AND kind = 3")?;
        let mut l: Vec<Event> =
            q.query_map(params![calendar, s.remote_id], |r| unjson(0, &r.get::<_, String>(0)?))?.collect::<rusqlite::Result<_>>()?;
        // What the person did last counts.
        for p in all_pending(&tx)?.into_iter().filter(|p| p.calendar == calendar && p.series.as_ref() == Some(&s.remote_id)) {
            let Some(b) = p.base.filter(|_| matches!(p.wish, Wish::Update | Wish::Delete)) else { continue };
            l.retain(|e| e.original.as_ref().map(When::key) != p.original);
            l.push(Event { removed: p.wish == Wish::Delete, fields: p.fields, ..b });
        }
        Ok(l)
    }
    /// The server is about to forget these times of a series. This makes sure that they come back, even
    /// if InWatch stops right after that.
    pub(crate) fn keep_times(&self, p: &Pending, now: &Event, f: &Fields, l: &[Event]) -> Result<()> {
        let mut db = self.durable();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        forget_kept(&tx, p)?;
        let l: Vec<Event> = l.iter().map(|e| Event { fields: along(now, &now.fields, f, e, false), ..e.clone() }).collect();
        keep(&tx, p.calendar, p.id, p.tell, now, f, &l)?;
        tx.commit()?;
        Ok(())
    }
    fn one_time(&self, r: &Row, original: Option<&When>) -> Saving<Event> {
        if r.event.kind == Kind::Exception {
            return Ok(r.event.clone());
        }
        let gone = || SaveError::Correct("This event is no longer on the calendar".into());
        let s = self.series_of(r)?.ok_or_else(gone)?;
        let original = original.ok_or_else(gone)?;
        let mut e = s.event.at_time(&s.event.fields, original);
        if r.event.kind == Kind::Occurrence {
            e.remote_id.clone_from(&r.event.remote_id);
            let (original, t) = r.event.listed(&s.event.fields);
            (e.original, e.fields.start, e.fields.end) = (Some(original), t.start, t.end);
        }
        Ok(e)
    }
    /// Whether the local copy, as the service listed it, shows which request made this event.
    pub(crate) fn listed_with_key(&self, calendar: i64, remote: &str, key: &str) -> Result<bool> {
        let db = self.r();
        let mut q = db.prepare_cached("SELECT data FROM event WHERE calendar = ? AND remote_id = ?")?;
        let e: Option<Event> = q.query_row(params![calendar, remote], |r| unjson(0, &r.get::<_, String>(0)?)).optional()?;
        Ok(e.is_some_and(|e| made_with(key, &e)))
    }
    fn pending_for(&self, calendar: i64, e: &Event) -> Result<Option<Pending>> {
        Ok(self.pending()?.into_iter().find(|p| p.wish == Wish::Update && p.is_about(calendar, e)))
    }
    pub(crate) fn pending(&self) -> Result<Vec<Pending>> {
        all_pending(&self.r())
    }
    /// Runs a change that must be on disk before the screen shows it, and wakes whoever waits for it.
    fn changing<T, E: From<rusqlite::Error>>(
        &self,
        f: impl FnOnce(&Transaction) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut db: Durable = self.durable();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let r = f(&tx)?;
        tx.commit()?;
        drop(db);
        self.calendar_changed.send_replace(());
        self.calendar_wanted.send_replace(());
        Ok(r)
    }

    // ---- Steps taken by the worker ----

    /// After a crash, no request is under way.
    pub(crate) fn no_requests(&self, account: i64) -> Result<()> {
        self.w().execute(
            "UPDATE event_change SET busy = 0 WHERE busy = 1 AND calendar IN (SELECT id FROM calendar WHERE account = ?)",
            [account],
        )?;
        Ok(())
    }
    /// Changes whose turn it is. Those about one event or series go in the order they were made.
    pub(crate) fn due_changes(&self, account: i64) -> Result<Vec<i64>> {
        let db = self.w();
        let mut s = db.prepare_cached(
            "SELECT x.id FROM event_change x JOIN calendar c ON c.id = x.calendar
             WHERE c.account = ?1 AND x.state = 'queued' AND x.busy = 0 AND x.after IS NULL AND coalesce(x.next_try, 0) <= ?2
                AND NOT EXISTS(SELECT 1 FROM event_change y WHERE y.calendar = x.calendar AND y.id < x.id AND y.state = 'queued'
                    AND coalesce(y.series, y.remote_id, y.key) = coalesce(x.series, x.remote_id, x.key)) ORDER BY x.id",
        )?;
        Ok(s.query_map([account, now_ms()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// When the next waiting change is due, if any waits.
    pub(crate) fn next_change(&self, account: i64) -> Result<Option<i64>> {
        let q = "SELECT min(x.next_try) FROM event_change x JOIN calendar c ON c.id = x.calendar WHERE c.account = ? AND x.state = 'queued' AND x.busy = 0";
        Ok(self.w().prepare_cached(q)?.query_row([account], |r| r.get(0))?)
    }
    /// Takes a change for one attempt. This is on disk before the request goes out.
    pub(crate) fn begin_change(&self, id: i64) -> Result<Option<Pending>> {
        let mut db = self.durable();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let n = tx.execute("UPDATE event_change SET busy = 1, tries = tries + 1 WHERE id = ? AND state = 'queued' AND busy = 0", [id])?;
        let p = if n == 1 { pending_one(&tx, id)? } else { None };
        tx.commit()?;
        Ok(p)
    }
    /// The server has the change. `e` is the event as it is there now, or `None` if it is gone.
    pub(crate) fn change_saved(&self, p: &Pending, e: Option<&Event>) -> Result<()> {
        let mut db = self.w();
        if let Some(r) = e.and_then(|e| e.series.as_ref().or(Some(&e.remote_id))).or(p.series.as_ref()).or(p.remote_id.as_ref()) {
            let mut l = self.calendar_saves.lock();
            l.retain(|_, t| t.elapsed() < Duration::from_secs(600));
            l.insert((p.calendar, r.clone()), std::time::Instant::now());
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        match e {
            Some(e) => {
                put(&tx, p.calendar, e)?;
                if p.wish == Wish::Create {
                    tx.execute("UPDATE event SET born = ?1, unlisted = (SELECT round + 1 FROM calendar WHERE id = ?2) WHERE calendar = ?2 AND remote_id = ?3", params![p.id, p.calendar, e.remote_id])?;
                }
                tidy(&tx, p, e)?;
            }
            None => match (&p.base, &p.series) {
                // Remember that this time was removed, or the series would show it again.
                (Some(b), Some(_)) if !b.remote_id.is_empty() || p.remote_id.is_some() => {
                    let id = p.remote_id.clone().unwrap_or_else(|| b.remote_id.clone());
                    put(&tx, p.calendar, &Event { remote_id: id, removed: true, updated: b.updated + 1, ..b.clone() })?;
                }
                _ => {
                    if let Some(r) = &p.remote_id {
                        remove(&tx, p.calendar, r)?;
                    }
                }
            },
        }
        let done = tx.execute("DELETE FROM event_change WHERE id = ? AND rev = ?", [p.id, p.rev])?;
        if done == 0 && p.is_answer() {
            tx.execute("UPDATE event_change SET busy = 0, tries = 0 WHERE id = ?", [p.id])?;
        } else if done == 0 {
            // The person went on editing meanwhile. What they have now is a change to the saved event.
            let latest = pending_one(&tx, p.id)?.map(|l| l.fields);
            let moved = match (e, &latest) {
                (Some(e), Some(l)) if e.kind != Kind::Exception => Moved::between(&e.fields, l),
                _ => Moved::No,
            };
            tx.execute(
                "UPDATE event_change SET busy = 0, tries = 0, next_try = NULL, kind = iif(kind = 'create', 'update', kind),
                    remote_id = coalesce(?1, remote_id), base = coalesce(?2, base), moved = ?3 WHERE id = ?4",
                params![e.map(|e| &e.remote_id), e.map(json), moved as i64, p.id],
            )?;
        }
        if let Some(e) = e {
            tx.execute(
                "UPDATE event_change SET series = ?1, base = json_set(base, '$.series', ?1)
                 WHERE after = ?2 AND series IS NULL AND original IS NOT NULL",
                params![e.remote_id, p.id],
            )?;
        }
        tx.execute("UPDATE event_change SET after = NULL WHERE after = ?", [p.id])?;
        tx.commit()?;
        drop(db);
        self.calendar_changed.send_replace(());
        Ok(())
    }
    /// Keeps a change for another attempt, waiting longer each time.
    pub(crate) fn change_later(&self, p: &Pending, e: &str, first: Duration, most: Duration) -> Result<()> {
        let wait = (first.as_millis() as i64) << (p.tries - 1).clamp(0, 20);
        self.w().execute(
            "UPDATE event_change SET busy = 0, error = ?, next_try = ? WHERE id = ?",
            params![e, now_ms() + wait.min(most.as_millis() as i64), p.id],
        )?;
        self.calendar_changed.send_replace(());
        Ok(())
    }
    /// The server will not take it as it is. An edit made meanwhile gets its own chance.
    pub(crate) fn change_failed(&self, p: &Pending, e: Option<&str>) -> Result<()> {
        let db = self.w();
        forget_kept(&db, p)?;
        db.execute(
            "UPDATE event_change SET busy = 0, error = ?1, state = iif(rev = ?2, 'failed', 'queued') WHERE id = ?3",
            params![e.unwrap_or(GONE), p.rev, p.id],
        )?;
        drop(db);
        self.calendar_changed.send_replace(());
        Ok(())
    }
    pub(crate) fn change_clashes(&self, p: &Pending, theirs: &Event, clash: &[Field]) -> Result<()> {
        let db = self.w();
        forget_kept(&db, p)?;
        db.execute(
            "UPDATE event_change SET busy = 0, state = 'conflict', theirs = ?, clash = ? WHERE id = ?",
            params![json(theirs), json(&clash), p.id],
        )?;
        drop(db);
        self.calendar_changed.send_replace(());
        Ok(())
    }
}

/// Times that were waiting for this change to a series. They are only meant for when it succeeds.
fn forget_kept(db: &rusqlite::Connection, p: &Pending) -> Result<()> {
    if p.wish == Wish::Update {
        db.execute("DELETE FROM event_change WHERE after = ? AND original IS NOT NULL", [p.id])?;
    }
    Ok(())
}
/// Plans to change or remove these times of a series again, once the change `after` is saved. `f` is
/// the series as it will be then.
fn keep(tx: &Transaction, calendar: i64, after: i64, tell: bool, series: &Event, f: &Fields, l: &[Event]) -> Result<()> {
    // Removed ones first, because they make room for others at Microsoft.
    let mut l: Vec<&Event> = l.iter().collect();
    l.sort_by_key(|e| !e.removed);
    for e in l {
        let Some(original) = e.original.as_ref().filter(|o| repeat::gives(f, o)) else { continue };
        let base = series.at_time(f, original);
        let id = (!series.remote_id.is_empty()).then_some(&series.remote_id);
        // The person is changing this time again. That then builds on the plain one.
        let n = tx.execute(
            "UPDATE event_change SET base = ?1, remote_id = NULL WHERE calendar = ?2 AND series = ?3 AND original = ?4 AND kind IN ('update', 'delete')",
            params![json(&base), calendar, id, original.key()],
        )?;
        if n == 0 {
            tx.execute(
                "INSERT INTO event_change(calendar, kind, key, series, original, base, fields, tell, after, since) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    calendar,
                    if e.removed { "delete" } else { "update" },
                    new_key(),
                    id,
                    original.key(),
                    json(&base),
                    json(if e.removed { &base.fields } else { &e.fields }),
                    tell,
                    after,
                    now_ms()
                ],
            )?;
        }
    }
    Ok(())
}

/// One changed time after its series changed. What was still like the series changes along. What this time
/// has of its own stays, except at Google (`all`), which gives every time the new version.
pub(crate) fn along(series: &Event, before: &Fields, after: &Fields, e: &Event, all: bool) -> Fields {
    let Some(o) = &e.original else { return e.fields.clone() };
    let (before, after) = (series.at_time(before, o).fields, series.at_time(after, o).fields);
    let mut f = over(&before, &e.fields, &after);
    for c in Field::ALL.into_iter().filter(|c| all && !matches!(c, Field::Time | Field::Repeat) && !c.same(&before, &after)) {
        c.copy(&after, &mut f);
    }
    f
}

/// Brings the times of a series in line after it was saved with another time or rule.
fn tidy(tx: &Transaction, p: &Pending, e: &Event) -> Result<()> {
    let times: bool = tx.query_row("SELECT lists_times FROM calendar WHERE id = ?", [p.calendar], |r| r.get(0))?;
    let new = p.wish == Wish::Create && e.kind == Kind::Series;
    if let Some(b) = p.base.as_ref().filter(|_| p.wish == Wish::Update && e.kind == Kind::Series && p.moved != Moved::Time) {
        let mut q = tx.prepare_cached("SELECT id, data FROM event WHERE calendar = ? AND series = ? AND kind = 3")?;
        let l: Vec<(i64, Event)> = q
            .query_map(params![p.calendar, e.remote_id], |r| Ok((r.get(0)?, unjson(1, &r.get::<_, String>(1)?)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let q = "SELECT a.provider = 'google' FROM calendar c JOIN account a ON a.id = c.account WHERE c.id = ?";
        let all: bool = tx.query_row(q, [p.calendar], |r| r.get(0))?;
        for (id, x) in l.into_iter().filter(|(_, x)| !x.removed) {
            let fields = along(e, &b.fields, &e.fields, &x, all);
            tx.execute("UPDATE event SET data = ? WHERE id = ?", params![json(&Event { fields, ..x }), id])?;
        }
    }
    if p.moved == Moved::No && !new {
        return Ok(());
    }
    let mut q = tx.prepare_cached("SELECT id, data FROM event WHERE calendar = ? AND series = ? AND kind = 3")?;
    let l: Vec<(i64, Event)> = q
        .query_map(params![p.calendar, e.remote_id], |r| Ok((r.get(0)?, unjson(1, &r.get::<_, String>(1)?)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, _) in l.iter().filter(|(_, x)| !p.keeps(x)) {
        tx.execute("DELETE FROM event WHERE id = ?", [id])?;
    }
    if times {
        // The server lists the new times a little later. Until then they are worked out here.
        if let Some(b) = p.base.as_ref().filter(|_| p.moved == Moved::Rule) {
            remember_removed(tx, p.calendar, b)?;
        } else if !new {
            // Times of a new series that are here already were listed while its answer was on its way. The
            // server will not list them again.
            tx.execute("DELETE FROM event WHERE calendar = ? AND series = ? AND kind = 2", params![p.calendar, e.remote_id])?;
        }
        tx.execute(
            "UPDATE event SET here = (SELECT round + 1 FROM calendar WHERE id = ?1) WHERE calendar = ?1 AND remote_id = ?2 AND kind = 1",
            params![p.calendar, e.remote_id],
        )?;
    }
    // A service that does not say when an event changed gives the whole series each time, so that is enough.
    if !new && e.updated > 0 {
        // Which times and exceptions survive is the server's decision, so read them again soon.
        tx.execute("UPDATE calendar SET last_listing = 0 WHERE id = ?", [p.calendar])?;
    }
    Ok(())
}

/// A service that lists every time of a series leaves out the removed ones. Notes which those are, while
/// InWatch works out the times itself.
fn remember_removed(tx: &Transaction, calendar: i64, s: &Event) -> Result<()> {
    let (from, to): (i64, i64) =
        tx.query_row("SELECT window_from, window_to FROM calendar WHERE id = ?", [calendar], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut q = tx.prepare_cached("SELECT data FROM event WHERE calendar = ? AND series = ? AND kind IN (2, 3)")?;
    let l: Vec<Event> =
        q.query_map(params![calendar, s.remote_id], |r| unjson(0, &r.get::<_, String>(0)?))?.collect::<rusqlite::Result<_>>()?;
    if l.iter().all(|o| o.kind == Kind::Exception) {
        return Ok(()); // Not listed yet, so nothing can be told from that.
    }
    let listed: HashSet<String> = l.iter().map(|o| o.listed(&s.fields).0.key()).collect();
    for t in repeat::between(&s.fields.start, &s.fields.end, &s.fields.repeat, from, to).unwrap_or_default() {
        let key = t.start.key();
        if !listed.contains(&key) {
            let mut e = Event {
                kind: Kind::Exception,
                series: Some(s.remote_id.clone()),
                original: Some(t.start.clone()),
                removed: true,
                ..s.clone()
            };
            e.remote_id = format!("removed {key} {}", s.remote_id);
            (e.fields.start, e.fields.end) = (t.start, t.end);
            put(tx, calendar, &e)?;
        }
    }
    Ok(())
}

/// A key both services accept: Google allows only the letters a to v and digits.
pub(super) fn new_key() -> String {
    new_message_id("").split('@').next().unwrap_or_default().into()
}

fn insert(tx: &Transaction, n: &New) -> std::result::Result<i64, SaveError> {
    tx.execute(
        "INSERT INTO event_change(calendar, kind, key, remote_id, series, original, base, fields, moved, tell, after, since)
         VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            n.calendar,
            n.kind,
            new_key(),
            n.remote_id,
            n.series,
            n.original,
            n.base.map(json),
            json(n.fields),
            n.moved as i64,
            n.tell,
            n.after,
            now_ms()
        ],
    )?;
    Ok(tx.last_insert_rowid())
}
/// Adds a change, or makes it part of one about the same event that is still waiting.
fn upsert(tx: &Transaction, n: &New) -> Saving<()> {
    let q = format!(
        "{PENDING} WHERE calendar = ?1 AND kind IN ('update', 'delete')
            AND ((?2 IS NOT NULL AND remote_id = ?2) OR (?3 IS NOT NULL AND series = ?3 AND original = ?4))"
    );
    let old = tx.prepare_cached(&q)?.query_row(params![n.calendar, n.remote_id, n.series, n.original], pending_row).optional()?;
    let Some(old) = old else {
        insert(tx, n)?;
        return Ok(());
    };
    if n.kind == "delete" {
        tx.execute(
            "UPDATE event_change SET kind = 'delete', tell = ?, rev = rev + 1, state = 'queued', theirs = NULL, clash = NULL, next_try = NULL,
                error = NULL, since = ? WHERE id = ?",
            params![n.tell, now_ms(), old.id],
        )?;
        return Ok(());
    }
    tx.execute("UPDATE event_change SET after = coalesce(?, after) WHERE id = ?", params![n.after, old.id])?;
    edit(tx, &old, n.fields, n.tell || old.tell)
}
/// Replaces what the person wants with their latest version.
fn edit(tx: &Transaction, old: &Pending, f: &Fields, tell: bool) -> Saving<()> {
    let (mut base, mut f) = (old.base.clone(), f.clone());
    if let (Some(b), Some(t)) = (&base, &old.theirs) {
        f = over(&b.fields, &f, &t.fields);
        base = Some(t.clone());
    }
    let moved = base.as_ref().filter(|b| b.series.is_none()).map_or(Moved::No, |b| Moved::between(&b.fields, &f));
    tx.execute(
        "UPDATE event_change SET kind = iif(kind = 'delete', 'update', kind), fields = ?, base = ?, moved = ?, tell = ?, rev = rev + 1,
            state = 'queued', theirs = NULL, clash = NULL, next_try = NULL, error = NULL, since = ? WHERE id = ?",
        params![json(&f), base.as_ref().map(json), moved as i64, tell, now_ms(), old.id],
    )?;
    Ok(())
}
fn settle(tx: &Transaction, id: i64, base: &Event, f: &Fields) -> Result<()> {
    tx.execute(
        "UPDATE event_change SET fields = ?, base = ?, rev = rev + 1, state = 'queued', theirs = NULL, clash = NULL, next_try = NULL,
            error = NULL, since = ? WHERE id = ? AND state = 'conflict'",
        params![json(f), json(base), now_ms(), id],
    )?;
    Ok(())
}

const PENDING: &str =
    "SELECT id, calendar, kind, key, remote_id, series, original, base, fields, moved, tell, rev, since, state, theirs, clash,
    tries, error, answer, comment, after FROM event_change";
fn pending_one(db: &rusqlite::Connection, id: i64) -> Result<Option<Pending>> {
    Ok(db.prepare_cached(&format!("{PENDING} WHERE id = ?"))?.query_row([id], pending_row).optional()?)
}
pub(crate) fn all_pending(db: &rusqlite::Connection) -> Result<Vec<Pending>> {
    let mut s = db.prepare_cached(&format!("{PENDING} ORDER BY id"))?;
    Ok(s.query_map([], pending_row)?.collect::<rusqlite::Result<_>>()?)
}
fn pending_row(r: &rusqlite::Row) -> rusqlite::Result<Pending> {
    fn maybe<T: for<'a> Deserialize<'a>>(r: &rusqlite::Row, i: usize) -> rusqlite::Result<Option<T>> {
        r.get::<_, Option<String>>(i)?.map(|s| unjson(i, &s)).transpose()
    }
    Ok(Pending {
        id: r.get(0)?,
        calendar: r.get(1)?,
        wish: match r.get::<_, String>(2)?.as_str() {
            "create" => Wish::Create,
            "update" => Wish::Update,
            "delete" => Wish::Delete,
            _ => Wish::Answer { answer: maybe(r, 18)?.unwrap_or_default(), comment: r.get(19)? },
        },
        key: r.get(3)?,
        remote_id: r.get(4)?,
        series: r.get(5)?,
        original: r.get(6)?,
        base: maybe(r, 7)?,
        fields: unjson(8, &r.get::<_, String>(8)?)?,
        moved: match r.get(9)? {
            0i64 => Moved::No,
            1 => Moved::Rule,
            _ => Moved::Time,
        },
        tell: r.get(10)?,
        rev: r.get(11)?,
        since: r.get(12)?,
        state: match r.get::<_, String>(13)?.as_str() {
            "queued" => State::Queued,
            "failed" => State::Failed,
            _ => State::Conflict,
        },
        theirs: maybe(r, 14)?,
        clash: maybe(r, 15)?.unwrap_or_default(),
        tries: r.get(16)?,
        error: r.get(17)?,
        after: r.get(20)?,
    })
}
