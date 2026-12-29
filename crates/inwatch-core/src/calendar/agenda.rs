//! What the calendar screens show: every account in one view, with the person's own changes already in
//! place, whether or not the server has them yet.
use super::{
    Answer, Busy, Event, Fields, Join, Kind, When,
    changes::{Moved, Pending, Wish, all_pending, along},
    links,
    repeat::{self, Time},
    store::{ROW, row, unjson},
    time::{DAY, midnight, tz},
};
use crate::{
    outbox::Notice,
    store::{Result, Store, now_ms},
};
use jiff::{ToSpan, civil::Date, tz::TimeZone};
use rusqlite::params;
use std::collections::{HashMap, HashSet};

/// Points at one thing on the calendar. It stays valid while the event is saved or changes, until the
/// local copy is rebuilt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct EventRef {
    pub event: Option<i64>,
    /// Which time of a series.
    pub original: Option<String>,
    /// For an event that exists only here so far.
    pub change: Option<i64>,
}

/// Whether the server has what the screen shows (CAL-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    Yes,
    /// On its way. This normally takes a moment.
    Saving,
    /// Only on this computer, and why. Nothing the person entered is lost.
    NotSaved(Notice),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub at: EventRef,
    pub account: i64,
    pub calendar: i64,
    /// Milliseconds since 1970. For whole days, midnight in the zone that was asked for.
    pub starts: i64,
    pub ends: i64,
    /// The first day and the day after the last, for an event that takes whole days.
    pub days: Option<(Date, Date)>,
    pub fields: Fields,
    pub repeats: bool,
    pub organizer: String,
    pub mine: bool,
    pub my_answer: Option<Answer>,
    pub called_off: bool,
    pub can_edit: bool,
    pub join: Option<Join>,
    /// Opens the event in the provider's web view, in the right account.
    pub web_link: String,
    pub saved: Saved,
    /// The change behind `saved`, to try again or take back.
    pub change: Option<i64>,
    /// Something else that the person is busy with overlaps this.
    pub conflict: bool,
    /// Another account shows the same meeting.
    pub also_elsewhere: bool,
    /// Something InWatch cannot show correctly, such as a rule it cannot read.
    pub warning: Option<String>,
    uid: String,
    own: bool,
    /// The event this is, or the series it belongs to.
    family: String,
}
impl Item {
    /// Whether the person is busy with this. Free, declined and called off events do not count.
    pub fn takes_time(&self) -> bool {
        self.own && self.fields.busy != Busy::Free && self.my_answer != Some(Answer::Declined) && !self.called_off
    }
    /// Whether both are the same meeting, seen in two calendars.
    pub fn same_meeting(&self, o: &Item) -> bool {
        self.calendar != o.calendar
            && self.starts == o.starts
            && self.ends == o.ends
            && ((!self.uid.is_empty() && self.uid == o.uid)
                || (!self.organizer.is_empty()
                    && self.organizer.eq_ignore_ascii_case(&o.organizer)
                    && self.fields.title.trim() == o.fields.title.trim()))
    }
    /// Whether both need the person at the same time. One ending as the other starts is fine.
    pub fn conflicts_with(&self, o: &Item) -> bool {
        self.at != o.at && self.takes_time() && o.takes_time() && self.starts < o.ends && o.starts < self.ends && !self.same_meeting(o)
    }
}

/// An event in the local copy.
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub id: i64,
    pub calendar: i64,
    /// The times of this series are worked out here, not listed by the server.
    pub here: bool,
    pub event: Event,
}

struct Home {
    account: i64,
    address: String,
    provider: String,
    problem: Option<String>,
    reminders: Vec<i64>,
    can_edit: bool,
    own: bool,
}

/// What to gather.
struct Span<'a> {
    from: i64,
    to: i64,
    zone: &'a TimeZone,
    hidden_too: bool,
}

/// Everything needed for one answer, read at one moment.
struct Book<'a> {
    homes: HashMap<i64, Home>,
    pending: Vec<Pending>,
    span: Span<'a>,
    now: i64,
    out: Vec<Item>,
}

impl Book<'_> {
    fn is_google(&self, calendar: i64) -> bool {
        self.homes.get(&calendar).is_some_and(|h| h.provider == "google")
    }
    fn saved(&self, p: Option<&Pending>) -> (Saved, Option<i64>) {
        let Some(p) = p else { return (Saved::Yes, None) };
        let problem = self.homes.get(&p.calendar).and_then(|h| h.problem.as_deref());
        (p.notice(problem, self.now).map_or(Saved::Saving, Saved::NotSaved), Some(p.id))
    }

    /// Adds one time of an event, if it falls inside the span.
    fn add(&mut self, at: EventRef, calendar: i64, e: &Event, t: &Time, fields: Fields, by: &[&Pending]) {
        let Some(h) = self.homes.get(&calendar) else { return };
        let (starts, ends) = (t.start.at(self.span.zone), t.end.at(self.span.zone));
        if !(starts < self.span.to && (ends > self.span.from || starts >= self.span.from)) {
            return;
        }
        let answer = by.iter().find_map(|p| match &p.wish {
            Wish::Answer { answer, .. } => Some(*answer),
            _ => None,
        });
        // The one that needs the person most speaks for the event.
        let worst = by.iter().max_by_key(|p| matches!(self.saved(Some(p)).0, Saved::NotSaved(_)));
        let (saved, change) = self.saved(worst.copied());
        let mut web_link = e.web_link.clone();
        if h.provider == "google" && !web_link.is_empty() {
            let mark = if web_link.contains('?') { '&' } else { '?' };
            web_link = format!("{web_link}{mark}authuser={}", h.address.replace('+', "%2B"));
        }
        let join = e.join.clone().or_else(|| links::find(&fields.place)).or_else(|| links::find(&fields.notes));
        let days = match (&t.start, &t.end) {
            (When::Day(a), When::Day(b)) => Some((*a, (*b).max(a.tomorrow().unwrap_or(*a)))),
            _ => None,
        };
        self.out.push(Item {
            at,
            account: h.account,
            calendar,
            starts,
            ends: days.map_or(ends, |(_, b)| midnight(b, self.span.zone)),
            days,
            repeats: e.kind != Kind::Single || !fields.repeat.is_empty(),
            organizer: e.organizer.clone(),
            mine: e.mine,
            my_answer: if e.my_answer.is_some() && h.own { answer.or(e.my_answer) } else { None },
            called_off: e.called_off,
            can_edit: e.can_edit && h.can_edit,
            own: h.own,
            family: e.series.clone().unwrap_or_else(|| e.remote_id.clone()),
            join,
            web_link,
            saved,
            change,
            conflict: false,
            also_elsewhere: false,
            warning: None,
            uid: e.uid.clone(),
            fields: Fields { start: t.start.clone(), end: t.end.clone(), ..fields },
        });
    }

    /// The times of a series that touch the span. If its rule cannot be read, the first time stays
    /// visible, with a warning.
    fn times(&self, f: &Fields) -> (Vec<Time>, Option<String>) {
        match repeat::between(&f.start, &f.end, &f.repeat, self.span.from - DAY, self.span.to + DAY) {
            Ok(t) => (t, None),
            Err(e) => {
                (vec![Time { start: f.start.clone(), end: f.end.clone() }], Some(format!("InWatch cannot show when this repeats: {e}")))
            }
        }
    }

    fn series(&mut self, r: &Row, rows: &[Row], exceptions: &HashSet<String>) {
        let (e, google) = (&r.event, self.is_google(r.calendar));
        let pending = self.pending.clone();
        let mine: Vec<&Pending> = pending.iter().filter(|p| p.is_about(r.calendar, e)).collect();
        if mine.iter().any(|p| p.hides()) {
            return;
        }
        let edit = mine.iter().find(|p| matches!(p.wish, Wish::Update));
        let fields = edit.map_or(&e.fields, |p| &p.fields);
        let moved = edit.map_or(Moved::No, |p| p.moved);
        let one: Vec<&Pending> = pending.iter().filter(|p| p.calendar == r.calendar && p.series.as_deref() == Some(&e.remote_id)).collect();
        let changed: HashSet<&str> = one.iter().filter(|p| !p.is_answer()).filter_map(|p| p.original.as_deref()).collect();
        let with = |key: &str| -> Vec<&Pending> {
            mine.iter().copied().chain(one.iter().copied().filter(|p| p.is_answer() && p.original.as_deref() == Some(key))).collect()
        };
        let at = |key: &str| EventRef { event: Some(r.id), original: Some(key.into()), change: None };
        if r.here || moved != Moved::No {
            let (times, warning) = self.times(fields);
            let n = self.out.len();
            // A service that lists every time does not say which ones were removed. They are the ones it left out.
            let gone = if !r.here && moved == Moved::Rule {
                let listed = rows.iter().filter(|o| o.event.kind == Kind::Occurrence && o.event.series.as_deref() == Some(&e.remote_id));
                let listed: HashSet<String> = listed.map(|o| o.event.listed(&e.fields).0.key()).collect();
                self.times(&e.fields).0.iter().map(|t| t.start.key()).filter(|k| !listed.contains(k) && !exceptions.contains(k)).collect()
            } else {
                HashSet::new()
            };
            for t in times {
                let key = t.start.key();
                if !changed.contains(key.as_str()) && !gone.contains(&key) && (moved == Moved::Time || !exceptions.contains(&key)) {
                    self.add(at(&key), r.calendar, e, &t, fields.clone(), &with(&key));
                }
            }
            for i in &mut self.out[n..] {
                i.warning.clone_from(&warning);
            }
        } else {
            for o in rows.iter().filter(|o| o.event.kind == Kind::Occurrence && o.event.series.as_deref() == Some(&e.remote_id)) {
                let (original, t) = o.event.listed(&e.fields);
                let key = original.key();
                if !changed.contains(key.as_str()) {
                    let at = EventRef { event: Some(o.id), original: Some(key.clone()), change: None };
                    self.add(at, r.calendar, e, &t, fields.clone(), &with(&key));
                }
            }
        }
        // Times of this series that the person changed. They may have moved into the span or out of it.
        for p in one.iter().filter(|p| !p.is_answer() && !p.hides()) {
            let known = rows.iter().find(|x| x.calendar == r.calendar && p.remote_id.as_deref() == Some(&x.event.remote_id));
            let key = p.original.clone().unwrap_or_default();
            let (id, e) = known.filter(|x| x.event.kind == Kind::Exception).map_or((r.id, e), |x| (x.id, &x.event));
            let t = Time { start: p.fields.start.clone(), end: p.fields.end.clone() };
            let by: Vec<&Pending> = with(&key).into_iter().filter(|q| !mine.iter().any(|m| m.id == q.id)).chain([*p]).collect();
            let own = match (&p.base, edit.and_then(|s| Some((s.id, s.base.as_ref()?)))) {
                (Some(b), Some((id, s))) => {
                    let one = Event { fields: p.fields.clone(), ..b.clone() };
                    along(e, &s.fields, fields, &one, google && p.id < id) // They are saved in this order.
                }
                _ => p.fields.clone(),
            };
            let f = Fields { repeat: fields.repeat.clone(), ..own };
            self.add(EventRef { event: Some(id), original: Some(key), change: None }, r.calendar, e, &t, f, &by);
        }
    }

    fn single(&mut self, r: &Row, rows: &[Row]) {
        let (e, google) = (&r.event, self.is_google(r.calendar));
        let pending = self.pending.clone();
        let mine: Vec<&Pending> = pending.iter().filter(|p| p.is_about(r.calendar, e)).collect();
        if e.kind == Kind::Exception {
            let series = rows.iter().find(|s| s.calendar == r.calendar && Some(&s.event.remote_id) == e.series.as_ref());
            // The whole series is being removed or moved, and this goes with it.
            let gone = |s: &Row| pending.iter().any(|p| p.is_about(s.calendar, &s.event) && (p.hides() || !p.keeps(e)));
            // A changed one is shown together with its series.
            if series.is_some_and(|s| gone(s) || mine.iter().any(|p| !p.is_answer())) {
                return;
            }
        }
        if e.removed || mine.iter().any(|p| p.hides()) {
            return;
        }
        let mut fields = mine.iter().find(|p| matches!(p.wish, Wish::Update)).map_or(&e.fields, |p| &p.fields).clone();
        let original = e.original.as_ref().map(When::key);
        let times = if fields.repeat.is_empty() || e.kind == Kind::Exception {
            vec![Time { start: fields.start.clone(), end: fields.end.clone() }]
        } else {
            self.times(&fields).0 // The person just made it repeat.
        };
        if let Some(s) = rows.iter().find(|s| s.calendar == r.calendar && e.series.as_ref() == Some(&s.event.remote_id)) {
            // A change to the whole series that is on its way shows here as well.
            let edit = pending.iter().find(|p| p.is_about(s.calendar, &s.event) && matches!(p.wish, Wish::Update));
            if let Some((p, b)) = edit.and_then(|p| Some((p, p.base.as_ref()?))) {
                fields = along(&s.event, &b.fields, &p.fields, &Event { fields, ..e.clone() }, google);
            }
            fields.repeat.clone_from(&s.event.fields.repeat);
        }
        for t in times {
            let original = original.clone().or_else(|| (!fields.repeat.is_empty()).then(|| t.start.key()));
            self.add(EventRef { event: Some(r.id), original, change: None }, r.calendar, e, &t, fields.clone(), &mine);
        }
    }

    /// Events that exist only here so far.
    fn new_ones(&mut self) {
        for p in self.pending.clone().iter().filter(|p| matches!(p.wish, Wish::Create)) {
            let e = Event::unsaved(&p.fields);
            let (times, warning) = if p.fields.repeat.is_empty() {
                (vec![Time { start: p.fields.start.clone(), end: p.fields.end.clone() }], None)
            } else {
                self.times(&p.fields)
            };
            for mut t in times {
                let original = (!p.fields.repeat.is_empty()).then(|| t.start.key());
                let mut fields = p.fields.clone();
                if let Some(q) = self.pending.iter().find(|q| q.is_part_of(p) && q.original == original) {
                    if q.wish == Wish::Delete {
                        continue;
                    }
                    t = Time { start: q.fields.start.clone(), end: q.fields.end.clone() };
                    fields = Fields { repeat: fields.repeat, ..q.fields.clone() };
                }
                let n = self.out.len();
                self.add(EventRef { event: None, original, change: Some(p.id) }, p.calendar, &e, &t, fields, &[p]);
                if let Some(i) = self.out.get_mut(n) {
                    i.warning.clone_from(&warning);
                }
            }
        }
    }

    fn compare(&mut self) {
        self.out.sort_by(|a, b| (a.starts, b.ends, a.calendar, &a.fields.title).cmp(&(b.starts, a.ends, b.calendar, &b.fields.title)));
        let mut marks = vec![(false, false); self.out.len()];
        for i in 0..self.out.len() {
            for j in i + 1..self.out.len() {
                let (a, b) = (&self.out[i], &self.out[j]);
                if b.starts >= a.ends && b.starts > a.starts {
                    break; // Everything after this starts even later.
                }
                if a.same_meeting(b) {
                    marks[i].1 = true;
                    marks[j].1 = true;
                } else if a.conflicts_with(b) {
                    marks[i].0 = true;
                    marks[j].0 = true;
                }
            }
        }
        for (i, (conflict, also)) in self.out.iter_mut().zip(marks) {
            (i.conflict, i.also_elsewhere) = (conflict, also);
        }
    }
}

impl Event {
    /// When a listed time was planned and when it is. The service gives only moments, so whether it takes
    /// whole days, and in which zone it was planned, comes from the series.
    pub(crate) fn listed(&self, series: &Fields) -> (When, Time) {
        let fit = |w: &When, like: &When| match like {
            When::Day(_) => When::Day(w.wall().date()),
            When::Time { zone, .. } => When::Time { at: w.index(), zone: zone.clone() },
        };
        let (s, e) = (&self.fields.start, &self.fields.end);
        let original = self.original.as_ref().unwrap_or(s);
        (fit(original, &series.start), Time { start: fit(s, &series.start), end: fit(e, &series.end) })
    }
    /// One time of this series as the rule gives it, when the series is like `f`.
    pub(crate) fn at_time(&self, f: &Fields, original: &When) -> Event {
        let length = f.end.index() - f.start.index();
        let end = match (original, &f.end) {
            (When::Time { at, .. }, When::Time { zone, .. }) => When::Time { at: at + length, zone: zone.clone() },
            (w, _) => When::Day(w.wall().date().saturating_add((length / DAY).days())),
        };
        Event {
            remote_id: String::new(),
            kind: Kind::Exception,
            series: Some(self.remote_id.clone()),
            original: Some(original.clone()),
            fields: Fields { start: original.clone(), end, repeat: vec![], ..f.clone() },
            ..self.clone()
        }
    }
    /// Stands in for an event that the server does not have.
    fn unsaved(f: &Fields) -> Self {
        Event {
            remote_id: String::new(),
            kind: if f.repeat.is_empty() { Kind::Single } else { Kind::Series },
            version: String::new(),
            updated: 0,
            uid: String::new(),
            series: None,
            original: None,
            removed: false,
            called_off: false,
            fields: f.clone(),
            organizer: String::new(),
            mine: true,
            my_answer: None,
            can_edit: true,
            join: None,
            web_link: String::new(),
            made_by: String::new(),
        }
    }
}

impl Store {
    /// Everything from the start of one day up to the start of another, in the clock of `zone` and in
    /// order. Hidden calendars are left out. Whole days belong to their date in every zone.
    pub fn agenda(&self, from: Date, to: Date, zone: &str) -> Result<Vec<Item>> {
        let zone = &tz(zone);
        self.gather(Span { from: midnight(from, zone), to: midnight(to, zone), zone, hidden_too: false })
    }

    /// One event with its current details, or `None` if it is gone.
    pub fn item(&self, at: &EventRef, zone: &str) -> Result<Option<Item>> {
        let zone = &tz(zone);
        let now = self.now_at(at)?;
        let i = self.item_at(&now, zone)?;
        // It may have been saved for the first time while this was looking for it.
        if i.is_none() && now.event.is_none() { self.item_at(&self.now_at(at)?, zone) } else { Ok(i) }
    }
    fn item_at(&self, at: &EventRef, zone: &TimeZone) -> Result<Option<Item>> {
        let Some((a, b)) = self.span_of(at)? else { return Ok(None) };
        let row = self.look_up(at)?.and_then(|l| l.0);
        let all = self.gather(Span { from: a - DAY, to: b + DAY, zone, hidden_too: true })?;
        // The service may have listed this time of a series on its own meanwhile.
        let same = |i: &Item| {
            let r = row.as_ref()?;
            Some(
                at.original.is_some()
                    && i.at.original == at.original
                    && i.calendar == r.calendar
                    && i.family == *r.event.series.as_ref().unwrap_or(&r.event.remote_id),
            )
        };
        // What was one event can be a series by now. Then this is its first time.
        let first = |i: &Item| {
            at.original.is_none()
                && row.as_ref().map_or(i.at.change == at.change && i.at.event == at.event, |r| {
                    i.calendar == r.calendar && i.family == *r.event.series.as_ref().unwrap_or(&r.event.remote_id)
                })
        };
        let n = all.iter().position(|i| i.at == *at);
        let n = n.or_else(|| all.iter().position(|i| same(i) == Some(true))).or_else(|| all.iter().position(first));
        Ok(n.and_then(|n| all.into_iter().nth(n)))
    }
    /// What else the person is busy with during an event, in shown calendars of every account.
    pub fn conflicts(&self, i: &Item, zone: &str) -> Result<Vec<Item>> {
        let zone = &tz(zone);
        let all = self.gather(Span { from: i.starts, to: i.ends.max(i.starts + 1), zone, hidden_too: false })?;
        Ok(all.into_iter().filter(|o| i.conflicts_with(o)).collect())
    }

    /// Invitations without an answer that are not over yet. They stay here until they are answered,
    /// whatever happens to the mail about them (CAL-5). For a series, this is its next time.
    pub fn invitations(&self, zone: &str) -> Result<Vec<Item>> {
        let now = now_ms();
        let rows: Vec<Row> = {
            let db = self.r();
            let mut s = db.prepare_cached(&format!("{ROW} WHERE e.asks = 1 AND e.ends > ? AND c.gone = 0 AND c.own = 1"))?;
            s.query_map([now - DAY], row)?.collect::<rusqlite::Result<_>>()?
        };
        let whole: HashSet<(i64, &str)> =
            rows.iter().filter(|r| r.event.kind == Kind::Series).map(|r| (r.calendar, r.event.remote_id.as_str())).collect();
        let zone = &tz(zone);
        let mut out = vec![];
        for r in &rows {
            let s = r.event.series.as_deref().unwrap_or("");
            if whole.contains(&(r.calendar, s)) {
                continue; // Answering the series answers this one too.
            }
            // Look near first, because most invitations are about the next few days.
            let (mut from, mut length) = (now, 14 * DAY);
            let near = r.event.fields.start.index();
            if r.event.kind != Kind::Series {
                (from, length) = (near.max(now) - DAY, 2 * DAY);
            }
            while from < now + 500 * DAY {
                let all = self.gather_only(Span { from, to: from + length, zone, hidden_too: true }, Some(r))?;
                if let Some(i) = all.into_iter().find(|i| i.ends > now) {
                    if i.my_answer == Some(Answer::Waiting) {
                        out.push(i);
                    }
                    break;
                }
                if r.event.kind != Kind::Series {
                    break;
                }
                from += length;
                length *= 3;
            }
        }
        out.sort_by_key(|i| i.starts);
        Ok(out)
    }

    /// Reminders that fall due in a span of time, with the event each one is about.
    pub fn reminders(&self, from: i64, to: i64, zone: &str) -> Result<Vec<(i64, Item)>> {
        let zone = &tz(zone);
        // Nothing reminds earlier than four weeks ahead at either service.
        let all = self.gather(Span { from: from - DAY, to: to + 29 * DAY, zone, hidden_too: false })?;
        let defaults: HashMap<i64, Vec<i64>> = self.homes(true)?.into_iter().map(|(id, h)| (id, h.reminders)).collect();
        let mut out = vec![];
        for i in all.into_iter().filter(|i| !i.called_off && i.my_answer != Some(Answer::Declined)) {
            let l = i.fields.reminders.as_ref().or_else(|| defaults.get(&i.calendar).filter(|_| i.days.is_none()));
            for m in l.cloned().unwrap_or_default() {
                let t = i.starts - m * 60_000;
                if t >= from && t < to {
                    out.push((t, i.clone()));
                }
            }
        }
        out.sort_by_key(|(t, _)| *t);
        Ok(out)
    }

    fn homes(&self, hidden_too: bool) -> Result<HashMap<i64, Home>> {
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT c.id, c.account, a.address, a.provider, coalesce(a.calendar_problem, c.problem), c.reminders, c.can_edit, c.own FROM calendar c JOIN account a ON a.id = c.account
             WHERE c.shown = 1 OR ?",
        )?;
        Ok(s.query_map([hidden_too], |r| {
            let h = Home {
                account: r.get(1)?,
                address: r.get(2)?,
                provider: r.get(3)?,
                problem: r.get(4)?,
                reminders: unjson(5, &r.get::<_, String>(5)?)?,
                can_edit: r.get(6)?,
                own: r.get(7)?,
            };
            Ok((r.get(0)?, h))
        })?
        .collect::<rusqlite::Result<_>>()?)
    }

    fn gather(&self, span: Span) -> Result<Vec<Item>> {
        self.gather_only(span, None)
    }
    /// Gathers the items of a span, from everything or from one event and its series.
    fn gather_only(&self, span: Span, only: Option<&Row>) -> Result<Vec<Item>> {
        let homes = self.homes(span.hidden_too)?;
        let mut pending;
        let mut have: HashMap<i64, Row> = HashMap::new();
        let mut exceptions: HashMap<i64, HashSet<String>> = HashMap::new();
        {
            let mut db = self.r();
            let tx = db.transaction()?; // One moment in time for everything.
            pending = all_pending(&tx)?;
            if let Some(o) = only {
                pending.retain(|p| p.calendar == o.calendar && !matches!(p.wish, Wish::Create));
            }
            let mut take = |filter: &str, args: &dyn Fn(&mut rusqlite::Statement) -> rusqlite::Result<Vec<Row>>| -> Result<()> {
                let mut s = tx.prepare_cached(&format!("{ROW} WHERE {filter}"))?;
                have.extend(args(&mut s)?.into_iter().map(|r| (r.id, r)));
                Ok(())
            };
            let (from, to) = (span.from - DAY, span.to + DAY);
            if let Some(o) = only {
                let e = &o.event;
                take("e.calendar = ? AND (e.remote_id = ? OR e.series = ? AND e.ends >= ? AND e.starts < ?)", &|s| {
                    s.query_map(params![o.calendar, e.remote_id, e.remote_id, from, to], row)?.collect()
                })?;
            } else {
                for c in homes.keys() {
                    take("e.calendar = ? AND e.ends >= ? AND e.starts < ?", &|s| s.query_map([*c, from, to], row)?.collect())?;
                }
                // What the person changed may have been somewhere else before.
                for p in &pending {
                    take("e.calendar = ?1 AND e.remote_id IN (?2, ?3)", &|s| {
                        s.query_map(params![p.calendar, p.remote_id, p.series], row)?.collect()
                    })?;
                }
            }
            for r in have.values().filter(|r| r.event.kind == Kind::Series) {
                let mut s = tx.prepare_cached("SELECT original FROM event WHERE calendar = ? AND series = ? AND kind = 3")?;
                let l = s.query_map(params![r.calendar, r.event.remote_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                exceptions.insert(r.id, l);
            }
        }
        let mut rows: Vec<Row> = have.into_values().filter(|r| homes.contains_key(&r.calendar)).collect();
        rows.sort_by_key(|r| r.id);
        // A new event can be listed before the answer to saving it arrives. Until then the one from here
        // stands for both.
        let new: Vec<&Pending> = pending.iter().filter(|p| p.wish == Wish::Create && p.tries > 0).collect();
        if !new.is_empty() {
            let twice = |r: &Row| new.iter().any(|p| p.calendar == r.calendar && p.made(&r.event));
            let twice: HashSet<(i64, String)> = rows.iter().filter(|r| twice(r)).map(|r| (r.calendar, r.event.remote_id.clone())).collect();
            let of = |r: &Row, id: &str| twice.contains(&(r.calendar, id.to_string()));
            rows.retain(|r| !of(r, &r.event.remote_id) && !r.event.series.as_ref().is_some_and(|s| of(r, s)));
        }
        let mut b = Book { homes, pending, span, now: now_ms(), out: vec![] };
        for r in &rows {
            match r.event.kind {
                Kind::Series => b.series(r, &rows, exceptions.get(&r.id).unwrap_or(&HashSet::new())),
                Kind::Single | Kind::Exception => b.single(r, &rows),
                Kind::Occurrence => {} // Shown by its series.
            }
        }
        b.new_ones();
        b.compare();
        Ok(b.out)
    }

    /// Where on the calendar something is now, or was.
    fn span_of(&self, at: &EventRef) -> Result<Option<(i64, i64)>> {
        let Some((r, p)) = self.look_up(at)? else { return Ok(None) };
        let series = r.as_ref().map(|r| r.event.series.clone().unwrap_or(r.event.remote_id.clone()));
        let calendar = r.as_ref().map(|r| r.calendar);
        let mut l = vec![];
        if let Some(r) = &r {
            l.push(r.event.fields.clone());
        }
        l.extend(p.map(|p| p.fields));
        for p in self.pending()? {
            if Some(p.calendar) == calendar && (p.series == series || p.remote_id == series) && !p.is_answer() {
                l.push(p.fields);
            }
        }
        let mut span = l.iter().fold((i64::MAX, i64::MIN), |s, f| (s.0.min(f.start.index()), s.1.max(f.end.index())));
        // A time of a series is where its rule put it, plus the length of the event.
        if let Some(o) = at.original.as_deref().and_then(|k| When::from_key(k, &l.first()?.start)) {
            let longest = l.iter().map(|f| f.end.index() - f.start.index()).max().unwrap_or(0);
            let own = r.is_some_and(|r| r.event.kind != Kind::Series);
            span = if own { (span.0.min(o.index()), span.1.max(o.index() + longest)) } else { (o.index(), o.index() + longest) };
            for p in self.pending()?.iter().filter(|p| Some(p.calendar) == calendar && p.series == series && p.original == at.original) {
                span = (span.0.min(p.fields.start.index()), span.1.max(p.fields.end.index()));
            }
        }
        Ok(Some(span))
    }
}
