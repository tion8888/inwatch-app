//! Keeps the calendars of one account up to date and delivers the person's changes.
//!
//! Checking and saving run side by side, and so do the calendars, so one that is slow or broken never
//! holds up the others (SYNC-5).
use super::{
    CalendarProvider, Change, Event, Field, Kind, Notify, Target, When,
    changes::{Moved, Pending, Wish, merge},
    store::{Applied, Place},
    time::DAY,
};
use crate::{
    provider::{Error, Result},
    store::{Store, StoreError, now_ms},
    sync::StopOnDrop,
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify as Bell, task::JoinSet, time::Instant};

#[derive(Clone, Debug)]
pub struct Config {
    /// Time between checks for changes. CAL-1 allows 60 seconds from change to screen.
    pub poll: Duration,
    /// Time between complete listings, which repair any difference (SYNC-6).
    pub relist: Duration,
    /// Time between looks for new or removed calendars.
    pub calendars: Duration,
    /// Nothing may take longer than this without an answer (SYNC-4).
    pub watchdog: Duration,
    /// First wait after a save that did not go through. It doubles each time.
    pub retry: Duration,
    pub retry_most: Duration,
    /// A saved position that makes the service fail this many times in a row is given up, and everything is listed again.
    pub stuck: u32,
    /// Calendars checked at once.
    pub parallel: usize,
    /// Days before and after today to keep here, for services that list only a window of dates.
    pub window: (i64, i64),
}
impl Default for Config {
    fn default() -> Self {
        Config {
            poll: Duration::from_secs(20),
            relist: Duration::from_secs(24 * 3600),
            calendars: Duration::from_secs(600),
            watchdog: Duration::from_secs(60),
            retry: Duration::from_secs(2),
            retry_most: Duration::from_secs(60),
            stuck: 15,
            parallel: 3,
            window: (400, 800),
        }
    }
}

enum Fail {
    Provider(Error),
    Store(StoreError),
}
impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail::Provider(e)
    }
}
impl From<StoreError> for Fail {
    fn from(e: StoreError) -> Self {
        Fail::Store(e)
    }
}
impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Provider(e) => f.write_str(&words(e)),
            Fail::Store(e) => e.fmt(f),
        }
    }
}
/// The shared error texts speak of mail.
fn words(e: &Error) -> String {
    e.to_string().replace("mail service", "calendar service").replace("this message", "this change").replace("Gmail", "Google Calendar")
}

struct Shared<P> {
    store: Arc<Store>,
    account: i64,
    provider: P,
    cfg: Config,
    now: Bell,
    /// How often the service failed on the saved position of a calendar, one time after the other.
    failed: Mutex<HashMap<i64, u32>>,
}
impl<P> Shared<P> {
    /// Every request passes through here, so that none can hang for good.
    async fn ask<T>(&self, f: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::time::timeout(self.cfg.watchdog, f).await.unwrap_or(Err(Error::NoAnswer))
    }
    /// Counts one more failure. Without an end to them, the calendar would stand still for good.
    fn is_stuck(&self, id: i64) -> bool {
        let mut l = self.failed.lock().unwrap();
        let n = l.entry(id).or_default();
        *n += 1;
        *n >= self.cfg.stuck
    }
}

/// The calendars of one account. Dropping it stops the work, which continues where it was next time.
pub struct CalendarEngine<P> {
    shared: Arc<Shared<P>>,
    _jobs: [StopOnDrop; 2],
}
impl<P: CalendarProvider> CalendarEngine<P> {
    pub fn start(store: Arc<Store>, account: i64, provider: P, cfg: Config) -> Self {
        let shared = Arc::new(Shared { store, account, provider, cfg, now: Bell::new(), failed: Mutex::default() });
        let _jobs = [forever(&shared, watch), forever(&shared, deliver)];
        CalendarEngine { shared, _jobs }
    }
    /// Check and save right away, for example when the network returns or the computer wakes.
    pub fn check_now(&self) {
        let s = &self.shared;
        let _ = s.store.changes_now(s.account);
        s.now.notify_one();
        s.store.calendar_wanted.send_replace(());
    }
    pub fn provider(&self) -> &P {
        &self.shared.provider
    }
}

/// Starts a job again if it crashes. Everything it needs to continue is in the database.
fn forever<P: CalendarProvider, F: Future<Output = ()> + Send + 'static>(
    s: &Arc<Shared<P>>,
    job: impl Fn(Arc<Shared<P>>) -> F + Send + 'static,
) -> StopOnDrop {
    let s = s.clone();
    StopOnDrop(tokio::spawn(async move {
        loop {
            let mut h = StopOnDrop(tokio::spawn(job(s.clone())));
            let _ = (&mut h.0).await;
            tokio::time::sleep(s.cfg.retry).await;
        }
    }))
}

// ---- Checking for changes ----

async fn watch<P: CalendarProvider>(s: Arc<Shared<P>>) {
    let mut listed: Option<Instant> = None;
    let mut wanted = s.store.calendar_wanted.subscribe();
    let mut failures = 0u32;
    loop {
        if listed.is_none_or(|t| t.elapsed() >= s.cfg.calendars) {
            match s.ask(s.provider.calendars()).await {
                Ok(l) => {
                    if s.store.set_calendars(s.account, &l, s.provider.traits()).is_ok() {
                        listed = Some(Instant::now());
                    }
                    failures = 0;
                    let _ = s.store.calendars_problem(s.account, None);
                }
                Err(e) => {
                    failures += 1;
                    let _ = s.store.calendars_problem(s.account, Some(&words(&e)));
                }
            }
        }
        let mut waiting = s.store.calendar_ids(s.account).unwrap_or_default();
        waiting.reverse();
        let mut running = JoinSet::new();
        loop {
            while running.len() < s.cfg.parallel
                && let Some(id) = waiting.pop()
            {
                let s = s.clone();
                running.spawn(async move {
                    if let Err(e) = check(&s, id).await {
                        let _ = s.store.calendar_problem(id, &e.to_string());
                    }
                });
            }
            match running.join_next().await {
                None => break,
                Some(_) => continue,
            }
        }
        let wait = s.cfg.poll * (1 << failures.min(2));
        let until = Instant::now() + wait;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(until) => break,
                () = s.now.notified() => break,
                Ok(()) = wanted.changed() => {
                    // Saving wakes this too, and only needs a look when dates are missing.
                    if s.store.needs_listing(s.account).unwrap_or(false) { break }
                }
            }
        }
    }
}

/// Reads what changed in one calendar.
async fn check<P: CalendarProvider>(s: &Shared<P>, id: i64) -> std::result::Result<(), Fail> {
    let today = now_ms() / DAY * DAY;
    let window = (today - s.cfg.window.0 * DAY, today + s.cfg.window.1 * DAY);
    let Some(target) = s.store.calendar_target(id)? else { return Ok(()) };
    let mut again = true;
    let Some(mut at) = s.store.begin_round(id, s.cfg.relist.as_millis() as i64, window)? else { return Ok(()) };
    let complete = at.position.is_none();
    let mut known: HashSet<String> = HashSet::new();
    let mut crossed = 0;
    loop {
        let asked = std::time::Instant::now();
        let mut c = match s.ask(s.provider.changes(&target, at.position.as_ref(), at.window)).await {
            Ok(c) => {
                s.failed.lock().unwrap().remove(&id);
                c
            }
            // List everything again, just once (SYNC-2). What is here stays until then.
            Err(e)
                if again
                    && at.position.is_some()
                    && (e == Error::PositionRejected || (matches!(e, Error::Server(500..)) && s.is_stuck(id))) =>
            {
                again = false;
                s.failed.lock().unwrap().remove(&id);
                s.store.relist(id)?;
                match s.store.begin_round(id, i64::MAX, window)? {
                    Some(p) => at = p,
                    None => return Ok(()),
                }
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        // Microsoft lists a time of a series without its title or guests. Those come from the series, so
        // that has to be current as well.
        known.extend(c.items.iter().filter_map(|i| match i {
            Change::Changed(e) if e.kind == Kind::Series => Some(e.remote_id.clone()),
            _ => None,
        }));
        if !complete {
            let need: HashSet<String> = c
                .items
                .iter()
                .filter_map(|i| match i {
                    Change::Changed(e) if e.kind == Kind::Occurrence => e.series.clone(),
                    _ => None,
                })
                .filter(|x| !known.contains(x))
                .collect();
            for x in need {
                match s.ask(s.provider.event(&target, &x)).await {
                    Ok(e) => c.items.push(Change::Changed(Box::new(e))),
                    Err(Error::NotFound) => {}
                    Err(e @ Error::BadAnswer(_)) => c.items.push(Change::Unreadable(x.clone(), e.to_string())),
                    Err(e) => return Err(e.into()),
                }
                known.insert(x);
            }
        }
        match s.store.apply_events(id, &at, &c, asked)? {
            Applied::Yes => {}
            Applied::TooOld if crossed < 5 => {
                crossed += 1;
                continue;
            }
            // The next check goes on from here.
            Applied::TooOld | Applied::Reset => return Ok(()),
        }
        if !c.more {
            break;
        }
        at = Place { position: Some(c.next), ..at };
    }
    for x in s.store.missing_series(id)? {
        match s.ask(s.provider.event(&target, &x)).await {
            Ok(e) => s.store.save_event(id, &e)?,
            Err(Error::NotFound | Error::BadAnswer(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    for x in s.store.unlisted(id)? {
        match s.ask(s.provider.event(&target, &x)).await {
            Ok(_) => s.store.looked_at(id, &x, true)?,
            Err(Error::NotFound) => s.store.looked_at(id, &x, false)?,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

// ---- Saving changes ----

async fn deliver<P: CalendarProvider>(s: Arc<Shared<P>>) {
    let _ = s.store.no_requests(s.account);
    let mut wanted = s.store.calendar_wanted.subscribe();
    let mut running = JoinSet::new();
    loop {
        if running.len() < s.cfg.parallel {
            for id in s.store.due_changes(s.account).unwrap_or_default().into_iter().take(s.cfg.parallel - running.len()) {
                match s.store.begin_change(id) {
                    Ok(Some(p)) => {
                        let s = s.clone();
                        running.spawn(async move {
                            // A crash while saving must not leave the change marked as under way.
                            let (s2, p2) = (s.clone(), p.clone());
                            let mut h = StopOnDrop(tokio::spawn(async move {
                                if let Err(e) = save(&s2, &p2).await {
                                    settle(&s2, &p2, e);
                                }
                            }));
                            if (&mut h.0).await.is_err() {
                                let _ = s.store.change_failed(&p, Some("InWatch could not save this change"));
                            }
                        });
                    }
                    _ => continue,
                }
            }
        }
        let next = s.store.next_change(s.account).ok().flatten().map_or(5000, |t| t - now_ms());
        let wait = Duration::from_millis(next.clamp(20, 5000) as u64);
        tokio::select! {
            Some(_) = running.join_next() => {}
            Ok(()) = wanted.changed() => {}
            () = tokio::time::sleep(wait) => {}
        }
    }
}

/// One time of a series that was looked for by its date, and not often enough to be sure that it is gone.
/// For a removal there is less to lose.
fn not_listed_yet(p: &Pending) -> bool {
    p.remote_id.is_none() && p.series.is_some() && p.tries < if p.wish == Wish::Delete { 3 } else { 6 }
}

/// Decides what a failure means for the change.
fn settle<P>(s: &Shared<P>, p: &Pending, e: Fail) {
    let _ = match &e {
        // The service looked at it and said no.
        Fail::Provider(Error::Refused(e)) => s.store.change_failed(p, Some(&format!("The calendar service refused this change: {e}"))),
        Fail::Provider(e @ (Error::Denied(_) | Error::Server(400..=499))) => s.store.change_failed(p, Some(&words(e))),
        Fail::Provider(Error::NotFound) if p.wish == Wish::Create => {
            s.store.change_failed(p, Some("This calendar no longer exists at the calendar service"))
        }
        // Right after its series was saved, a service may not know this time yet.
        Fail::Provider(Error::NotFound) if not_listed_yet(p) => {
            s.store.change_later(p, "The calendar service does not list this time of the event yet", s.cfg.retry, s.cfg.retry_most)
        }
        Fail::Provider(Error::NotFound) => s.store.change_failed(p, None),
        // Everything else can pass.
        e => s.store.change_later(p, &e.to_string(), s.cfg.retry, s.cfg.retry_most),
    };
}

async fn save<P: CalendarProvider>(s: &Shared<P>, p: &Pending) -> std::result::Result<(), Fail> {
    let target = s.store.calendar_target(p.calendar)?.ok_or(Error::NotFound)?;
    let (t, st) = (&target, &s.store);
    let tell = if p.tell { Notify::Everyone } else { Notify::Nobody };
    if p.wish == Wish::Create {
        let found = if p.tries > 1 { s.ask(s.provider.find_created(t, &p.key)).await? } else { None };
        let e = match found {
            Some(e) => e,
            None => s.ask(s.provider.create(t, &p.key, &p.fields, tell)).await?,
        };
        // An earlier attempt may have created it before the person edited it again.
        let mut e = e;
        if p.tries > 1
            && p.rev > 0
            && let Ok((f, mut changed)) = merge(&e.fields, &p.fields, &e.fields)
        {
            changed.retain(|c| *c != Field::Reminders || p.fields.reminders.is_some());
            if !changed.is_empty() {
                e = match s.ask(s.provider.update(t, &e, &f, &changed, tell)).await {
                    Err(Error::Server(409 | 412)) => return Err(Error::NoAnswer.into()),
                    r => r?,
                };
            }
        }
        st.change_saved(p, Some(&e))?;
        return Ok(());
    }
    // A conflicting change can slip in between reading and writing. Then both start over.
    for _ in 0..4 {
        let now = match current(s, t, p).await {
            Ok(e) if !e.removed => e,
            Err(Fail::Provider(Error::NotFound)) if not_listed_yet(p) => return Err(Error::NotFound.into()),
            Ok(_) | Err(Fail::Provider(Error::NotFound)) if p.wish == Wish::Delete => {
                st.change_saved(p, None)?;
                return Ok(());
            }
            Ok(_) => return Err(Error::NotFound.into()),
            Err(e) => return Err(e),
        };
        let r = match &p.wish {
            Wish::Create => unreachable!("handled above"),
            Wish::Delete => match s.ask(s.provider.delete(t, &now, tell)).await {
                Ok(()) | Err(Error::NotFound) => {
                    let p = Pending { remote_id: Some(now.remote_id), ..p.clone() };
                    st.change_saved(&p, None)?;
                    return Ok(());
                }
                Err(e) => Err::<Event, _>(e),
            },
            Wish::Answer { answer, comment } => {
                if p.tries == 1 || now.my_answer != Some(*answer) {
                    s.ask(s.provider.answer(t, &now, *answer, comment, p.tell)).await?;
                }
                // Microsoft takes a declined meeting off the calendar.
                match s.ask(s.provider.event(t, &now.remote_id)).await {
                    Ok(e) => st.change_saved(p, Some(&e))?,
                    Err(Error::NotFound) => {
                        let p = Pending { remote_id: Some(now.remote_id), ..p.clone() };
                        st.change_saved(&p, None)?;
                    }
                    Err(e) => return Err(e.into()),
                }
                return Ok(());
            }
            Wish::Update => {
                let base = p.base.as_ref().map_or(&now.fields, |b| &b.fields);
                match merge(base, &p.fields, &now.fields) {
                    Err(clash) => {
                        st.change_clashes(p, &now, &clash)?;
                        return Ok(());
                    }
                    Ok((_, changed)) if changed.is_empty() => Ok(now),
                    Ok((f, changed)) => {
                        let resets =
                            now.kind == Kind::Series && changed.iter().any(|c| matches!(c, Field::Repeat)) && p.moved == Moved::Rule;
                        if resets && s.provider.traits().forgets_times {
                            let l = s.ask(s.provider.changed_times(t, &now)).await?;
                            st.keep_times(p, &now, &f, &l)?;
                        }
                        s.ask(s.provider.update(t, &now, &f, &changed, tell)).await
                    }
                }
            }
        };
        match r {
            Ok(e) => return Ok(st.change_saved(p, Some(&e))?),
            Err(Error::Server(409 | 412)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::NoAnswer.into())
}

/// The event as the server has it right now.
async fn current<P: CalendarProvider>(s: &Shared<P>, t: &Target, p: &Pending) -> std::result::Result<Event, Fail> {
    let original = p.base.as_ref().and_then(|b| b.original.as_ref());
    Ok(match (&p.remote_id, &p.series, original) {
        (Some(id), _, _) => s.ask(s.provider.event(t, id)).await?,
        (None, Some(series), Some(o)) => s.ask(s.provider.instance(t, series, o as &When)).await?,
        // Removed before anyone knew whether it had been saved.
        _ => s.ask(s.provider.find_created(t, &p.key)).await?.ok_or(Error::NotFound)?,
    })
}
