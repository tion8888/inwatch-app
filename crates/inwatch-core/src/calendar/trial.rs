//! Saves temporary events to a calendar, to learn whether a real service treats them as InWatch expects.
//!
//! Every event it makes is named "InWatch test", has no guests and lies far ahead. [`OwnOnly`] refuses
//! to touch anything else, whatever mistake there may be elsewhere. All of them are removed at the end,
//! and a run that was interrupted is cleaned up by the next one.
use super::{
    Answer, Busy, CalendarProvider, Changes, Event, Field, Fields, Item, Notify, RemoteCalendar, SaveError, Scope, Target, Traits, When,
    changes::{State, new_key},
    check::{Listed, Shown, differences},
    links,
    sync::CalendarEngine,
    time::{DAY, moment, tz, wall},
};
use crate::{
    provider::{Error, Position, Result},
    store::{Store, now_ms},
};
use jiff::{ToSpan, civil::Date};
use std::{
    collections::BTreeSet,
    sync::Mutex,
    time::{Duration, Instant},
};

const NAME: &str = "InWatch test";
/// Days from today to the first test event, and the range that is watched.
const AHEAD: i64 = 620;
const RANGE: i64 = 130;

/// Lets only the test's own events through to the main calendar.
pub struct OwnOnly<P> {
    provider: P,
    main: String,
}
impl<P: CalendarProvider> OwnOnly<P> {
    pub async fn new(provider: P) -> Result<Self> {
        let main = provider.calendars().await?.into_iter().find(|c| c.main).ok_or(Error::NotFound)?.remote_id;
        Ok(OwnOnly { provider, main })
    }
    fn allow<'a>(&self, c: &Target, all: impl IntoIterator<Item = &'a Fields>) -> Result<()> {
        let soon = now_ms() + (AHEAD - 20) * DAY;
        let fine = |f: &Fields| f.title.starts_with(NAME) && f.guests.is_empty() && !f.online && f.start.index() > soon;
        if c.remote_id == self.main && all.into_iter().all(fine) {
            Ok(())
        } else {
            Err(Error::Refused("this test may only touch its own events".into()))
        }
    }
}
impl<P: CalendarProvider> CalendarProvider for OwnOnly<P> {
    fn traits(&self) -> Traits {
        self.provider.traits()
    }
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        self.provider.calendars().await
    }
    async fn changes(&self, c: &Target, since: Option<&Position>, window: (i64, i64)) -> Result<Changes> {
        self.provider.changes(c, since, window).await
    }
    async fn event(&self, c: &Target, id: &str) -> Result<Event> {
        self.provider.event(c, id).await
    }
    async fn instance(&self, c: &Target, series: &str, original: &When) -> Result<Event> {
        self.provider.instance(c, series, original).await
    }
    async fn changed_times(&self, c: &Target, series: &Event) -> Result<Vec<Event>> {
        self.provider.changed_times(c, series).await
    }
    async fn find_created(&self, c: &Target, key: &str) -> Result<Option<Event>> {
        self.provider.find_created(c, key).await
    }
    async fn create(&self, c: &Target, key: &str, f: &Fields, _: Notify) -> Result<Event> {
        self.allow(c, [f])?;
        self.provider.create(c, key, f, Notify::Nobody).await
    }
    async fn update(&self, c: &Target, now: &Event, f: &Fields, changed: &[Field], _: Notify) -> Result<Event> {
        self.allow(c, [&now.fields, f])?;
        self.provider.update(c, now, f, changed, Notify::Nobody).await
    }
    async fn delete(&self, c: &Target, now: &Event, _: Notify) -> Result<()> {
        self.allow(c, [&now.fields])?;
        self.provider.delete(c, now, Notify::Nobody).await
    }
    async fn answer(&self, _: &Target, _: &Event, _: Answer, _: &str, _: bool) -> Result<()> {
        Err(Error::Refused("this test answers no invitations".into()))
    }
}
impl<P: Listed> Listed for OwnOnly<P> {
    async fn listed(&self, c: &Target, from: i64, to: i64) -> Result<Vec<Shown>> {
        self.provider.listed(c, from, to).await
    }
    async fn explain(&self, series: &str, around: i64) -> String {
        self.provider.explain(series, around).await
    }
}

/// How one kind of change went.
#[derive(Debug, Clone)]
pub struct Step {
    pub what: &'static str,
    /// Until the service had it.
    pub saved: Duration,
    /// What InWatch showed right after the change and the service then did otherwise. These lines are
    /// about test events only.
    pub surprises: Vec<String>,
    /// What went wrong on the way and was tried again.
    pub hitches: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub steps: Vec<Step>,
    /// Why the test stopped early.
    pub stopped: Option<String>,
    /// Test events the service still shows after the cleanup. This has to be 0. `None` if the service
    /// could not be asked, so that some may be left.
    pub left_over: Option<usize>,
    /// The days on which test events can be, for someone who has to look for them.
    pub days: Option<(Date, Date)>,
}

type Failed = Box<dyn std::error::Error + Send + Sync>;

/// How long to wait for things. Real services need more time than fake ones.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    pub look_again: Duration,
    /// A service may need a moment until its own lists are right.
    pub settle: Duration,
    pub most: Duration,
    /// For removing the test events, which matters more than anything else here.
    pub cleaning: Duration,
}
impl Default for Patience {
    fn default() -> Self {
        Patience {
            look_again: Duration::from_secs(3),
            settle: Duration::from_secs(5),
            most: Duration::from_secs(120),
            cleaning: Duration::from_secs(900),
        }
    }
}

/// Whether a later attempt can work: the connection broke, or the service had a bad moment.
fn passing(e: &Error) -> bool {
    matches!(e, Error::Offline(_) | Error::NoAnswer | Error::RateLimited | Error::Server(500..))
}

struct Trial<'a, P> {
    store: &'a Store,
    sync: &'a CalendarEngine<OwnOnly<P>>,
    account: i64,
    calendar: i64,
    zone: String,
    first: Date,
    wait: Patience,
    steps: Vec<Step>,
    hitches: Mutex<Vec<String>>,
}

/// Runs every step and then removes everything, whether or not the steps worked.
///
/// The store must be one of its own, because this shows only the main calendar.
pub async fn run<P: Listed>(
    store: &Store,
    sync: &CalendarEngine<OwnOnly<P>>,
    account: i64,
    wait: Patience,
) -> std::result::Result<Outcome, Failed> {
    let mut main = None;
    for c in store.calendars()?.into_iter().filter(|c| c.account == account) {
        store.show_calendar(c.id, c.main)?;
        if c.main {
            main = Some(c);
        }
    }
    let main = main.ok_or("this account has no main calendar")?;
    let first = wall(now_ms(), &tz(&main.zone)).date().checked_add(AHEAD.days())?;
    let mut t = Trial { store, sync, account, calendar: main.id, zone: main.zone, first, wait, steps: vec![], hitches: Mutex::default() };
    let days = Some(t.range()?);
    let mut left_over = t.clean_up().await;
    let stopped = match left_over {
        Some(0) => {
            let r = t.steps().await;
            let hitches = std::mem::take(&mut *t.hitches.lock().unwrap());
            if r.is_err() && !hitches.is_empty() {
                t.steps.push(Step { what: "the step that failed", saved: Duration::ZERO, surprises: vec![], hitches });
            }
            left_over = t.clean_up().await;
            r.err().map(|e| e.to_string())
        }
        Some(_) => Some("the start: events of an earlier test could not be removed, so nothing new was added".into()),
        None => Some("the start: the service could not be asked about events of an earlier test, so nothing new was added".into()),
    };
    Ok(Outcome { steps: t.steps, stopped, left_over, days })
}

impl<P: Listed> Trial<'_, P> {
    fn range(&self) -> std::result::Result<(Date, Date), Failed> {
        Ok((self.first.checked_sub(10.days())?, self.first.checked_add(RANGE.days())?))
    }
    fn items(&self) -> std::result::Result<Vec<Item>, Failed> {
        let (a, b) = self.range()?;
        let l = self.store.agenda(a, b, &self.zone)?;
        Ok(l.into_iter().filter(|i| i.calendar == self.calendar && i.fields.title.starts_with(NAME)).collect())
    }
    fn named(&self, title: &str, n: usize) -> std::result::Result<Item, Failed> {
        let l = self.items()?.into_iter().filter(|i| i.fields.title.contains(title));
        l.into_iter().nth(n).ok_or_else(|| format!("number {} of \"{title}\" is missing", n + 1).into())
    }
    fn seen(&self) -> std::result::Result<BTreeSet<String>, Failed> {
        let one = |i: &Item| {
            let f = &i.fields;
            let (a, b) = (f.start.wall(), f.end.wall());
            let place = format!("place \"{}\", notes \"{}\"", f.place.trim(), links::plain(&f.notes).trim());
            format!("{a} to {b} {}, {place}, {:?}, private {}, reminders {:?}", f.title.trim(), f.busy, f.private, f.reminders)
        };
        Ok(self.items()?.iter().map(one).collect())
    }
    fn at(&self, days: i64, hour: i8, minutes: i64) -> When {
        let day = self.first.checked_add(days.days()).unwrap_or(self.first);
        When::Time { at: moment(day.at(hour, 0, 0, 0), &tz(&self.zone)) + minutes * 60_000, zone: self.zone.clone() }
    }
    fn draft(&self, title: &str, days: i64, repeat: Option<&str>) -> Fields {
        let mut f = Fields::new(&format!("{NAME} {title}"), self.at(days, 10, 0), self.at(days, 10, 45));
        f.reminders = Some(vec![30]);
        f.repeat = repeat.into_iter().map(str::to_string).collect();
        f
    }

    /// Asks the service, again and again while the connection is broken.
    async fn asked<T>(&self, mut ask: impl AsyncFnMut() -> Result<T>) -> Result<T> {
        let begin = Instant::now();
        loop {
            match ask().await {
                Err(e) if passing(&e) && begin.elapsed() < self.wait.most => tokio::time::sleep(self.wait.look_again).await,
                r => return r,
            }
        }
    }
    /// Changes that InWatch no longer tries to save, with the reason. A broken connection is none:
    /// those changes are still on their way.
    fn given_up(&self) -> std::result::Result<Vec<(i64, String)>, Failed> {
        let l = self.store.pending()?.into_iter().filter(|p| p.calendar == self.calendar && p.state != State::Queued);
        Ok(l.map(|p| (p.id, p.notice(None, now_ms()).map(|n| n.reason).unwrap_or_default())).collect())
    }
    async fn unsaved(&self) -> std::result::Result<(), Failed> {
        let begin = Instant::now();
        let mut seen = BTreeSet::new();
        loop {
            for p in self.store.pending()?.into_iter().filter(|p| p.calendar == self.calendar) {
                let Some(e) = p.error.clone().filter(|e| seen.len() < 6 && seen.insert((p.id, e.clone()))) else { continue };
                let when = p.original.clone().unwrap_or_default();
                let mut line = format!("{:?} of {when} after {:.1} s, attempt {}: {e}", p.wish, begin.elapsed().as_secs_f32(), p.tries);
                if let (Some(s), Some(o)) = (&p.series, p.base.as_ref().and_then(|b| b.original.as_ref())) {
                    line += &format!("\n        looking for {}\n        {}", o.wall(), self.sync.provider().explain(s, o.index()).await);
                }
                self.hitches.lock().unwrap().push(line);
            }
            if self.store.unsaved_events(self.account)?.is_empty() {
                return Ok(());
            }
            if let Some((_, reason)) = self.given_up()?.first() {
                return Err(format!("not saved: {reason}").into());
            }
            if begin.elapsed() > self.wait.most {
                let l = self.store.pending()?.into_iter().filter(|p| p.calendar == self.calendar);
                let why: BTreeSet<String> = l.filter_map(|p| Some(format!("{:?}: {}", p.wish, p.error?))).collect();
                return Err(format!("not saved in time {why:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    /// Waits until this computer shows what the service shows, and still does a moment later.
    async fn settled(&self) -> std::result::Result<(), Failed> {
        let begin = Instant::now();
        let (a, b) = self.range()?;
        let mut good = false;
        loop {
            self.sync.check_now();
            tokio::time::sleep(if good { self.wait.settle } else { self.wait.look_again }).await;
            let r = match differences(self.store, self.account, self.sync.provider(), a, b).await {
                Err(e) if e.downcast_ref().is_some_and(passing) && begin.elapsed() < self.wait.most => {
                    good = false;
                    continue;
                }
                r => r?,
            };
            if r.differences.is_empty() && good {
                return Ok(());
            }
            good = r.differences.is_empty();
            if begin.elapsed() > self.wait.most {
                let l: BTreeSet<_> = r.differences.iter().map(|d| d.what.as_str()).collect();
                return Err(format!("this computer and the service still differ: {l:?}").into());
            }
        }
    }
    async fn step(
        &mut self,
        what: &'static str,
        change: impl FnOnce(&Self) -> std::result::Result<(), Failed>,
    ) -> std::result::Result<(), Failed> {
        let named = |e: Failed| -> Failed { format!("{what}: {e}").into() };
        let begin = Instant::now();
        change(self).map_err(named)?;
        let expected = self.seen()?;
        self.unsaved().await.map_err(named)?;
        let saved = begin.elapsed();
        self.settled().await.map_err(named)?;
        let real = self.seen()?;
        let lost = expected.difference(&real).map(|l| format!("expected: {l}"));
        let surprises = lost.chain(real.difference(&expected).map(|l| format!("service:  {l}"))).collect();
        let hitches = std::mem::take(&mut *self.hitches.lock().unwrap());
        self.steps.push(Step { what, saved, surprises, hitches });
        Ok(())
    }

    async fn steps(&mut self) -> std::result::Result<(), Failed> {
        let no = |e: SaveError| -> Failed { e.into() };
        let add = |t: &Self, f: Fields| t.store.new_event(t.calendar, &f, None).map(drop).map_err(no);
        let change = |t: &Self, i: &Item, s: Scope, f: Fields| t.store.change_event(&i.at, s, &f, None).map_err(no);
        let remove = |t: &Self, i: &Item, s: Scope| t.store.delete_event(&i.at, s, None).map_err(no);
        let later = |f: &Fields, minutes: i64| {
            let by = |w: &When| match w {
                When::Time { at, zone } => When::Time { at: at + minutes * 60_000, zone: zone.clone() },
                When::Day(d) => When::Day(*d),
            };
            Fields { start: by(&f.start), end: by(&f.end), ..f.clone() }
        };

        self.step("a new event", |t| {
            let f = t.draft("single", 0, None);
            add(t, Fields { place: "Room 1".into(), notes: "First line".into(), private: true, ..f })
        })
        .await?;
        self.step("new time, title and availability", |t| {
            let i = t.named("single", 0)?;
            let f = later(&i.fields, 90);
            change(t, &i, Scope::One, Fields { title: format!("{NAME} single, renamed"), busy: Busy::Free, ..f })
        })
        .await?;
        self.step("an event that takes whole days", |t| {
            let f = t.draft("days", 0, None);
            add(t, Fields { start: When::Day(t.first), end: When::Day(t.first.checked_add(2.days())?), ..f })
        })
        .await?;
        self.step("remove one event", |t| remove(t, &t.named("single", 0)?, Scope::One)).await?;
        self.same_key_twice().await?;

        self.step("a weekly series", |t| add(t, t.draft("weekly", 0, Some("RRULE:FREQ=WEEKLY;COUNT=11")))).await?;
        self.step("move one time of it", |t| {
            let i = t.named("weekly", 2)?;
            change(t, &i, Scope::One, later(&i.fields, 26 * 60))
        })
        .await?;
        self.step("rename one time of it", |t| {
            let i = t.named("weekly", 3)?;
            change(t, &i, Scope::One, Fields { title: format!("{NAME} weekly, special"), ..i.fields.clone() })
        })
        .await?;
        self.step("remove one time of it", |t| remove(t, &t.named("weekly", 4)?, Scope::One)).await?;
        self.step("new place for all times", |t| {
            let i = t.named("weekly", 0)?;
            change(t, &i, Scope::All, Fields { place: "Room 2".into(), ..i.fields.clone() })
        })
        .await?;
        self.step("own place for one time", |t| {
            let i = t.named("weekly, special", 0)?;
            change(t, &i, Scope::One, Fields { place: "Own room".into(), ..i.fields.clone() })
        })
        .await?;
        self.step("another place for all times", |t| {
            let i = t.named("weekly", 0)?;
            change(t, &i, Scope::All, Fields { place: "Room 2b".into(), ..i.fields.clone() })
        })
        .await?;
        self.step("move all times by 30 minutes", |t| {
            let i = t.named("weekly", 0)?;
            change(t, &i, Scope::All, later(&i.fields, 30))
        })
        .await?;
        self.step("move a late time", |t| {
            let i = t.named("weekly", 7)?;
            change(t, &i, Scope::One, later(&i.fields, 60))
        })
        .await?;
        self.step("move an early time", |t| {
            let i = t.named("weekly", 1)?;
            change(t, &i, Scope::One, later(&i.fields, 45))
        })
        .await?;
        self.step("remove an early time", |t| remove(t, &t.named("weekly", 2)?, Scope::One)).await?;
        self.step("new place for the 6th and later times", |t| {
            let i = t.named("weekly", 5)?;
            change(t, &i, Scope::Following, Fields { place: "Room 3".into(), ..i.fields.clone() })
        })
        .await?;
        self.step("remove the 9th and later times", |t| remove(t, &t.named("weekly", 8)?, Scope::Following)).await?;

        self.step("a series across a clock change", |t| add(t, t.draft("clocks", 1, Some("RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=9")))).await?;
        self.step("a series on the last day of the month", |t| {
            let days = i64::from(t.first.days_in_month() - t.first.day());
            add(t, t.draft("month", days, Some("RRULE:FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1;COUNT=3")))
        })
        .await?;
        self.step("remove a whole series", |t| remove(t, &t.named("clocks", 0)?, Scope::All)).await
    }

    /// An answer can get lost, and then InWatch asks again. That must never make a second event.
    async fn same_key_twice(&mut self) -> std::result::Result<(), Failed> {
        let what = "asking twice makes one event";
        let c = self.store.calendar_target(self.calendar)?.ok_or("the calendar is gone")?;
        let (f, key, begin) = (self.draft("twice", 3, None), new_key(), Instant::now());
        let p = self.sync.provider();
        let one = self.asked(async || p.create(&c, &key, &f, Notify::Nobody).await).await.map_err(|e| format!("{what}: {e}"))?;
        let two =
            self.asked(async || p.create(&c, &key, &f, Notify::Nobody).await).await.map_err(|e| format!("{what}, second time: {e}"))?;
        let saved = begin.elapsed();
        self.settled().await?;
        let n = self.items()?.iter().filter(|i| i.fields.title.contains("twice")).count();
        let mut surprises = vec![];
        if n != 1 || one.remote_id != two.remote_id {
            surprises.push(format!("service:  {n} events"));
        }
        if self.asked(async || p.find_created(&c, &key).await).await?.is_none_or(|e| e.remote_id != one.remote_id) {
            surprises.push("service:  the event cannot be found again by its key".into());
        }
        // InWatch recognizes a new event by its key when it is listed before the answer to saving it.
        if !self.store.listed_with_key(self.calendar, &one.remote_id, &key)? {
            surprises.push("service:  the list of changes does not say which request made an event".into());
        }
        self.steps.push(Step { what, saved, surprises, hitches: vec![] });
        Ok(())
    }

    /// Removes every test event and returns how many the service still shows, or `None` if it did not say.
    /// Nothing that goes wrong on the way ends this before its time is up.
    async fn clean_up(&self) -> Option<usize> {
        let begin = Instant::now();
        let mut clean = false;
        loop {
            let left = self.remove_all().await;
            // A save whose answer was lost can still arrive, so one look is not enough.
            let nothing = matches!(left, Ok((0, true)));
            if (nothing && clean) || begin.elapsed() > self.wait.cleaning {
                return left.ok().map(|l| l.0);
            }
            clean = nothing;
            tokio::time::sleep(if clean { self.wait.settle } else { self.wait.look_again }).await;
        }
    }
    /// One attempt at that. Returns how many the service still shows, and whether this computer is done too.
    async fn remove_all(&self) -> std::result::Result<(usize, bool), Failed> {
        // What could not be saved would only stand in the way.
        for (id, _) in self.given_up()? {
            self.store.discard_change(id)?;
        }
        let mut done = BTreeSet::new();
        for i in self.items()? {
            // One removal takes the whole series, and the rest of it is then gone from the list.
            if done.insert(i.at.event) && self.store.item(&i.at, &self.zone)?.is_some() {
                let _ = self.store.delete_event(&i.at, Scope::All, None);
            }
        }
        let _ = self.unsaved().await;
        self.sync.check_now();
        tokio::time::sleep(self.wait.look_again).await;
        let c = self.store.calendar_target(self.calendar)?.ok_or("the calendar is gone")?;
        let (a, b) = (now_ms() + (AHEAD - 20) * DAY, now_ms() + (AHEAD + RANGE + 20) * DAY);
        let ours = |s: &Shown| s.title.as_ref().is_some_and(|t| t.starts_with(NAME));
        let left = self.sync.provider().listed(&c, a, b).await?.iter().filter(|s| ours(s)).count();
        Ok((left, self.items()?.is_empty() && self.store.unsaved_events(self.account)?.is_empty()))
    }
}
