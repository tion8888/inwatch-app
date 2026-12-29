//! Keeps the local copy matching the server, through interruptions of every kind.
//!
//! Each account has jobs that never wait for each other: checking for changes, comparing with the
//! server, and downloading new, recent and older mail (SYNC-5).
use crate::{
    calendar::proposal,
    files,
    provider::{self, Changes, Content, Error, MailProvider, Priority},
    search::Search,
    store::{AttachmentInfo, Fetched, Store, StoreError, Todo, now_ms},
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::Notify,
    task::{self, JoinHandle, JoinSet},
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct Config {
    /// Time between checks for changes.
    pub poll: Duration,
    /// Time between full comparisons with the server (SYNC-6).
    pub compare: Duration,
    /// First wait before a set-aside message is tried again. It doubles, up to 32 times this.
    pub retry_after: Duration,
    /// A job with no progress for this long is restarted (SYNC-4).
    pub watchdog: Duration,
    /// Downloads at once for older mail. New and recent mail have half as many each.
    pub parallel: usize,
    /// The service may ask InWatch to slow down for this long before that counts as a problem.
    pub patience: Duration,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            poll: Duration::from_secs(10),
            compare: Duration::from_secs(24 * 3600),
            retry_after: Duration::from_secs(3600),
            watchdog: Duration::from_secs(60),
            parallel: 8,
            patience: Duration::from_secs(180),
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
            Fail::Provider(e) => e.fmt(f),
            Fail::Store(e) => e.fmt(f),
        }
    }
}

struct Shared<P> {
    store: Arc<Store>,
    account: i64,
    provider: P,
    cfg: Config,
    /// There may be something new to download or compare.
    work: Notify,
    poll_now: Notify,
    last_answer: std::sync::Mutex<Option<Instant>>,
    compare_now: AtomicBool,
}

impl<P: MailProvider> Shared<P> {
    fn answered(&self) {
        *self.last_answer.lock().unwrap() = Some(Instant::now());
    }
    /// Decides whether a failure is about one item or about the whole connection.
    fn is_item_problem(&self, e: &Error, start: Instant) -> bool {
        let answer = *self.last_answer.lock().unwrap();
        match e {
            Error::BadAnswer(_) => true,
            // Others were answered while this one waited.
            Error::NoAnswer => answer.is_some_and(|a| a >= start),
            // A refusal comes back at once, so look a little further back.
            _ => !e.affects_account() && answer.is_some_and(|a| a.elapsed() < self.cfg.poll * 2),
        }
    }
    async fn wait_for_work(&self, most: Duration) {
        let _ = tokio::time::timeout(most, self.work.notified()).await;
    }
}

/// Lets the watchdog see that a job is alive.
#[derive(Clone)]
struct Pulse(Arc<std::sync::Mutex<Instant>>);
impl Pulse {
    fn beat(&self) {
        *self.0.lock().unwrap() = Instant::now();
    }
    fn age(&self) -> Duration {
        self.0.lock().unwrap().elapsed()
    }
}

pub(crate) struct StopOnDrop(pub(crate) JoinHandle<()>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Sync for one account. Dropping it stops all its work.
pub struct Engine<P> {
    shared: Arc<Shared<P>>,
    _jobs: Vec<StopOnDrop>,
}

impl<P: MailProvider> Engine<P> {
    pub fn start(store: Arc<Store>, account: i64, provider: P, cfg: Config) -> Self {
        let shared = Arc::new(Shared {
            store,
            account,
            provider,
            cfg,
            work: Notify::new(),
            poll_now: Notify::new(),
            last_answer: Default::default(),
            compare_now: AtomicBool::new(false),
        });
        let _jobs = vec![
            supervise(&shared, "Checking for mail", poll),
            supervise(&shared, "Comparing with the server", compare),
            supervise(&shared, "Downloading new mail", |s, p| fetch(s, p, 2)),
            supervise(&shared, "Downloading recent mail", |s, p| fetch(s, p, 1)),
            supervise(&shared, "Downloading older mail", |s, p| fetch(s, p, 0)),
            supervise(&shared, "Reading attachments for searches", read_files),
        ];
        Engine { shared, _jobs }
    }
    /// Check right away, for example when the network returns or the computer wakes.
    pub fn check_now(&self) {
        self.shared.poll_now.notify_one();
    }
    /// The person waits for a message. This also finds out soon whether the service can be reached.
    pub fn look(&self) {
        self.shared.work.notify_waiters();
        self.shared.poll_now.notify_one();
    }
    /// Compare everything with the server soon, without discarding anything.
    pub fn compare_now(&self) {
        self.shared.compare_now.store(true, Ordering::Relaxed);
        self.shared.work.notify_waiters();
    }
    pub fn provider(&self) -> &P {
        &self.shared.provider
    }

    /// Downloads an attachment completely, or says why it could not (SYNC-11).
    pub async fn download_attachment(&self, id: i64) -> std::result::Result<(), String> {
        let s = &self.shared;
        let r = self.try_attachment(id).await.map_err(|e| e.to_string());
        if let Err(e) = &r {
            let _ = s.store.save_attachment(id, Err(e));
        }
        r
    }
    async fn try_attachment(&self, id: i64) -> std::result::Result<(), Fail> {
        let s = &self.shared;
        let a = s.store.attachment(id)?.ok_or(Error::NotFound)?;
        if a.ready {
            return Ok(());
        }
        let data = s.file(&a, Priority::Urgent).await?;
        s.store.save_attachment(id, Ok(&data))?;
        Ok(())
    }

    /// Searches at the service, for mail that is not complete here yet. Returns the messages it found that
    /// fit, newest first, or nothing if the service cannot search. Each has at least its header here
    /// afterwards, and its text is on the way.
    pub async fn search_server(&self, q: &Search, most: usize) -> std::result::Result<Option<Vec<i64>>, String> {
        self.try_search(q, most).await.map_err(|e| e.to_string())
    }
    async fn try_search(&self, q: &Search, most: usize) -> std::result::Result<Option<Vec<i64>>, Fail> {
        let s = &self.shared;
        let Some(ids) = s.provider.search(q, most).await? else { return Ok(None) };
        s.answered();
        let mut waiting = s.store.expect(s.account, &ids)?;
        waiting.reverse();
        let mut running = JoinSet::new();
        let mut problem = None;
        loop {
            while running.len() < 3
                && problem.is_none()
                && let Some(t) = waiting.pop()
            {
                let s = s.clone();
                running.spawn(async move {
                    let r = s.provider.header(&t.remote_id, Priority::Urgent).await;
                    (t, r)
                });
            }
            let Some(done) = running.join_next().await else { break };
            let Ok((t, r)) = done else { continue };
            let f = match r {
                Ok(h) => Fetched::Header(h),
                Err(Error::NotFound) => Fetched::Gone,
                Err(e) if e.affects_account() => {
                    problem = Some(e);
                    continue;
                }
                Err(e) => Fetched::Failed(e.to_string()),
            };
            s.store.save(s.account, &[(t, f)], s.cfg.retry_after)?;
        }
        s.work.notify_waiters();
        match problem {
            Some(e) => Err(e.into()),
            None => Ok(Some(s.store.fitting(s.account, &ids, q)?)),
        }
    }
}

impl<P: MailProvider> Shared<P> {
    /// Downloads a file completely. It is never cut short without an error (SYNC-11).
    async fn file(&self, a: &AttachmentInfo, p: Priority) -> std::result::Result<Vec<u8>, Fail> {
        let s = self;
        let first = match &a.remote_id {
            Some(r) => s.provider.attachment(&a.message, r, p).await,
            None => Err(Error::NotFound),
        };
        let data = match first {
            // The download ID may have expired. Ask for a new one, once.
            Err(Error::NotFound | Error::Server(400)) => {
                let c = s.provider.content(&a.message, p).await?;
                s.store.refresh_attachments(&a.message, s.account, &c)?;
                let fresh = c.attachments.into_iter().find(|x| x.part == a.part).ok_or(Error::NotFound)?;
                match (fresh.data, fresh.remote_id) {
                    (Some(d), _) => d,
                    (None, Some(r)) => s.provider.attachment(&a.message, &r, p).await?,
                    _ => return Err(Error::NotFound.into()),
                }
            }
            r => r?,
        };
        if s.provider.exact_sizes() && data.len() as i64 != a.size {
            return Err(Error::BadAnswer(format!("expected {} bytes and got {}", a.size, data.len())).into());
        }
        Ok(data)
    }
}

/// Runs a job for as long as the account is open. Restarts it if it stops, crashes or hangs.
fn supervise<P: MailProvider, F: Future<Output = ()> + Send + 'static>(
    shared: &Arc<Shared<P>>,
    name: &'static str,
    job: impl Fn(Arc<Shared<P>>, Pulse) -> F + Send + 'static,
) -> StopOnDrop {
    let s = shared.clone();
    StopOnDrop(tokio::spawn(async move {
        loop {
            let pulse = Pulse(Arc::new(std::sync::Mutex::new(Instant::now())));
            let mut h = StopOnDrop(tokio::spawn(job(s.clone(), pulse.clone())));
            let why = loop {
                tokio::select! {
                    r = &mut h.0 => break if r.is_err() { "crashed" } else { "stopped" },
                    () = tokio::time::sleep(s.cfg.watchdog / 10) => {
                        if s.provider.waiting_for_quota() {
                            pulse.beat();
                        } else if pulse.age() > s.cfg.watchdog {
                            break "made no progress";
                        }
                    }
                }
            };
            drop(h);
            let _ = s.store.record_error(s.account, &format!("{name} {why} and was restarted"), false);
            tokio::time::sleep(s.cfg.poll.min(Duration::from_secs(1))).await;
        }
    }))
}

// ---- Checking for changes ----

async fn poll<P: MailProvider>(s: Arc<Shared<P>>, pulse: Pulse) {
    let mut failures = 0u32;
    let mut worked = Instant::now();
    // The service asked for a pause, and nothing has worked since.
    let mut asked: Option<String> = None;
    loop {
        pulse.beat();
        let result = {
            let look = check(&s, &pulse);
            tokio::pin!(look);
            let mut told = false;
            loop {
                tokio::select! {
                    r = &mut look => break r,
                    () = tokio::time::sleep((s.cfg.watchdog / 4).min(s.cfg.patience)), if s.provider.resting().is_some() => {
                        // It is waiting, not stuck.
                        if s.provider.resting() == Some(true) {
                            pulse.beat();
                            // Another request may have been the one that was refused.
                            asked.get_or_insert_with(|| Error::RateLimited.to_string());
                        }
                        if let Some(e) = asked.as_ref().filter(|_| !told && worked.elapsed() > s.cfg.patience) {
                            told = s.store.record_error(s.account, e, true).is_ok();
                        }
                    }
                }
            }
        };
        let wait = match result {
            Ok(()) => {
                (failures, worked, asked) = (0, Instant::now(), None);
                s.cfg.poll
            }
            Err(e) => {
                failures += 1;
                let slow = matches!(e, Fail::Provider(Error::RateLimited));
                let e = e.to_string();
                let _ = s.store.record_error(s.account, &e, !slow || worked.elapsed() > s.cfg.patience);
                asked = slow.then_some(e);
                if slow && s.provider.resting().is_some() {
                    // The limit decides when the service is really asked again.
                    s.cfg.poll.min(Duration::from_secs(1 << failures.min(6)))
                } else {
                    (s.cfg.poll * (1 << failures.min(3))).min(s.cfg.watchdog / 2)
                }
            }
        };
        let _ = tokio::time::timeout(wait, s.poll_now.notified()).await;
    }
}

async fn check<P: MailProvider>(s: &Shared<P>, pulse: &Pulse) -> Result<(), Fail> {
    let mut at = s.store.position(s.account)?;
    loop {
        let asked = std::time::Instant::now();
        let c = match &at {
            None => None,
            Some(p) => match s.provider.changes(p).await {
                Ok(c) => Some(c),
                Err(Error::PositionRejected) => None,
                Err(e) => return Err(e.into()),
            },
        };
        pulse.beat();
        s.answered();
        let Some(Changes { items, next, more }) = c else {
            // No usable position. Take a fresh one and compare everything, just once (SYNC-2).
            let p = s.provider.position().await?;
            s.store.restart_from(s.account, &p)?;
            s.store.set_labels(s.account, &s.provider.labels().await?)?;
            s.store.record_ok(s.account)?;
            s.work.notify_waiters();
            return Ok(());
        };
        let from = at.as_ref().expect("changes were asked for from here");
        if !s.store.apply(s.account, from, asked, &items, &next)? {
            s.poll_now.notify_one(); // The mailbox was reset meanwhile. Start over.
            return Ok(());
        }
        if !items.is_empty() {
            s.work.notify_waiters();
        }
        if !more {
            break;
        }
        at = Some(next);
    }
    if s.store.has_unnamed_label(s.account)? {
        s.store.set_labels(s.account, &s.provider.labels().await?)?;
    }
    s.store.record_ok(s.account)?;
    Ok(())
}

// ---- Comparing with the server ----

async fn compare<P: MailProvider>(s: Arc<Shared<P>>, pulse: Pulse) {
    let mut failures = 0u32;
    loop {
        pulse.beat();
        match compare_step(&s, &pulse).await {
            Ok(true) => failures = 0,
            Ok(false) => s.wait_for_work((s.cfg.watchdog / 4).min(s.cfg.compare)).await,
            Err(e) => {
                failures += 1;
                let _ = s.store.record_error(s.account, &e.to_string(), false);
                tokio::time::sleep((s.cfg.poll * (1 << failures.min(3))).min(s.cfg.watchdog / 2)).await;
            }
        }
    }
}

/// Does one piece of the comparison. Returns false when there is nothing to do.
async fn compare_step<P: MailProvider>(s: &Shared<P>, pulse: &Pulse) -> Result<bool, Fail> {
    let Some(at) = s.store.scan(s.account)? else {
        let Some(last) = s.store.last_scan(s.account)? else { return Ok(false) };
        let due = now_ms() - last >= s.cfg.compare.as_millis() as i64;
        if !(s.compare_now.swap(false, Ordering::Relaxed) || due) {
            return Ok(false);
        }
        s.store.set_labels(s.account, &s.provider.labels().await?)?;
        s.store.begin_scan(s.account)?;
        return Ok(true);
    };
    if at.listed {
        s.store.scan_repair(s.account, &at, || pulse.beat())?;
        s.store.scan_next(s.account, &at)?;
        s.work.notify_waiters();
        return Ok(true);
    }
    match s.provider.list(at.label.as_deref(), at.token.as_deref()).await {
        Ok(page) => {
            s.answered();
            s.store.scan_page(s.account, &at, &page.ids, page.next.as_deref())?;
            s.provider.not_needed(&s.store.not_waiting(s.account, &page.ids)?);
            s.work.notify_waiters();
        }
        Err(Error::PositionRejected) => s.store.scan_retry(s.account, &at)?,
        Err(e) => return Err(e.into()),
    }
    Ok(true)
}

// ---- Downloading ----

/// Downloads that finish close together are saved together. Saving each one by itself would keep the
/// database busy all the time, and what the person does would have to wait for it.
const GATHER: Duration = Duration::from_millis(100);
const TOGETHER: usize = 100;

async fn fetch<P: MailProvider>(s: Arc<Shared<P>>, pulse: Pulse, group: i64) {
    let (parallel, priority) = match group {
        2 => (s.cfg.parallel.div_ceil(2), Priority::Urgent),
        1 => (s.cfg.parallel.div_ceil(2), Priority::Recent),
        _ => (s.cfg.parallel, Priority::Background),
    };
    let mut running: JoinSet<Result<Fetched, Error>> = JoinSet::new();
    let mut taken: HashMap<task::Id, (Todo, Instant)> = HashMap::new();
    let mut failures = 0u32;
    let mut ready: Vec<Todo> = vec![];
    // Finished, but not saved yet, and since when.
    let mut done: Vec<(Todo, Fetched)> = vec![];
    let mut since = Instant::now();
    // What the person waits for is saved at once.
    let gather = if group == 2 { Duration::ZERO } else { GATHER };
    let mut wanted = s.store.headers_wanted.subscribe();
    loop {
        wanted.mark_unchanged();
        if ready.is_empty() && running.len() < parallel {
            // Ask for more than fits, so that the database is not queried for every message.
            match s.store.todo(s.account, group, taken.len() + done.len() + parallel * 4) {
                Ok(t) => {
                    let known: HashSet<i64> = taken.values().map(|(x, _)| x.id).chain(done.iter().map(|(x, _)| x.id)).collect();
                    ready = t.into_iter().filter(|t| !known.contains(&t.id)).rev().collect();
                }
                Err(e) => {
                    let _ = s.store.record_error(s.account, &e.to_string(), true);
                }
            }
        }
        while running.len() < parallel {
            let Some(t) = ready.pop() else { break };
            let (s, id, stage) = (s.clone(), t.remote_id.clone(), t.stage);
            let h = running.spawn(async move {
                if stage == 0 {
                    s.provider.header(&id, priority).await.map(Fetched::Header)
                } else {
                    let mut c = s.provider.content(&id, priority).await?;
                    read_proposal(&s.provider, &id, &mut c, priority).await?;
                    Ok(Fetched::Content(c))
                }
            });
            taken.insert(h.id(), (t, Instant::now()));
        }
        if running.is_empty() && done.is_empty() {
            pulse.beat();
            if group == 0 {
                let _ = s.store.release_set_aside(s.account);
            }
            tokio::select! {
                () = s.wait_for_work(s.cfg.poll.min(s.cfg.watchdog / 4)) => {}
                _ = wanted.changed(), if group == 2 => {}
            }
            continue;
        }

        // Take everything that has finished.
        let mut account_problem = None;
        let wait = if done.is_empty() { s.cfg.poll } else { gather.saturating_sub(since.elapsed()) };
        let mut next = match tokio::time::timeout(wait, running.join_next_with_id()).await {
            Ok(r) => r,
            Err(_) if done.is_empty() => {
                ready.clear();
                continue;
            }
            Err(_) => None,
        };
        while let Some(r) = next {
            let (id, r) = match r {
                Ok((id, r)) => (id, r),
                // Reading this answer crashed. That is a problem with this message only.
                Err(e) => (e.id(), Err(Error::BadAnswer("InWatch could not read it".into()))),
            };
            if let Some((t, start)) = taken.remove(&id) {
                if done.is_empty() {
                    since = Instant::now();
                }
                match r {
                    Ok(f) => {
                        s.answered();
                        done.push((t, f));
                    }
                    Err(Error::NotFound) => done.push((t, Fetched::Gone)),
                    Err(e) if s.is_item_problem(&e, start) => done.push((t, Fetched::Failed(e.to_string()))),
                    Err(e) => account_problem = Some(e),
                }
            }
            next = running.try_join_next_with_id();
        }
        let enough = done.len() >= TOGETHER || since.elapsed() >= gather || account_problem.is_some();
        if !done.is_empty() && (enough || running.is_empty() && ready.is_empty()) {
            pulse.beat();
            failures = 0;
            if let Err(e) = s.store.save(s.account, &done, s.cfg.retry_after) {
                let _ = s.store.record_error(s.account, &e.to_string(), true);
                tokio::time::sleep(s.cfg.poll).await;
            }
            done.clear();
        }
        if let Some(e) = account_problem {
            // Nothing is counted against a message for a problem that affects them all.
            pulse.beat();
            failures += 1;
            let _ = s.store.record_error(s.account, &e.to_string(), false);
            if e != Error::RateLimited {
                tokio::time::sleep((s.cfg.poll * (1 << failures.min(3)) / 4).min(s.cfg.watchdog / 2)).await;
            }
        }
    }
}

/// Looks in the calendar file of a message for another time that somebody proposes. The file stays with the
/// message, so that it is not downloaded again for searches.
async fn read_proposal<P: MailProvider>(provider: &P, id: &str, c: &mut Content, p: Priority) -> provider::Result<()> {
    if c.proposal.is_some() {
        return Ok(());
    }
    let first = c.attachments.iter_mut().find(|a| proposal::may_tell(a));
    if let Some(a) = first.filter(|a| a.data.is_none())
        && let Some(file) = &a.remote_id
    {
        match provider.attachment(id, file, p).await {
            Ok(d) => a.data = Some(d),
            Err(e) if e.affects_account() => return Err(e),
            Err(_) => {} // The message itself is fine, and shows without this.
        }
    }
    c.proposal = proposal::find(c);
    Ok(())
}

// ---- Reading attachments ----

/// Reads the text of attachments, newest first and one at a time. Only the text is kept: the file itself
/// is downloaded again if the person opens it.
async fn read_files<P: MailProvider>(s: Arc<Shared<P>>, pulse: Pulse) {
    let mut failures = 0u32;
    loop {
        pulse.beat();
        match read_file(&s, &pulse).await {
            Ok(true) => failures = 0,
            Ok(false) => s.wait_for_work((s.cfg.poll * 3).min(s.cfg.watchdog / 4)).await,
            Err(e) => {
                failures += 1;
                // Mail is what matters. Checking for it reports the same trouble if it lasts.
                let _ = s.store.record_error(s.account, &e.to_string(), false);
                tokio::time::sleep((s.cfg.poll * (1 << failures.min(3))).min(s.cfg.watchdog / 2)).await;
            }
        }
    }
}

/// Returns false when there is nothing to do.
async fn read_file<P: MailProvider>(s: &Shared<P>, pulse: &Pulse) -> Result<bool, Fail> {
    let Some(f) = s.store.next_file(s.account)? else { return Ok(false) };
    let (Some(kind), start) = (f.kind, Instant::now()) else { return Ok(true) };
    let data = match (f.data, s.store.attachment(f.id)?) {
        (Some(d), _) => d,
        (None, None) => return Ok(true),
        (None, Some(a)) => {
            let mut download = std::pin::pin!(s.file(&a, Priority::Background));
            // A large file takes long, but it has a deadline of its own.
            let r = loop {
                tokio::select! {
                    r = &mut download => break r,
                    () = tokio::time::sleep(s.cfg.watchdog / 10) => pulse.beat(),
                }
            };
            match r {
                Ok(d) => d,
                Err(Fail::Provider(Error::NotFound)) => {
                    let gone = files::Text { problem: Some("The file is no longer on the server".into()), ..Default::default() };
                    s.store.save_file_text(f.id, &gone)?;
                    return Ok(true);
                }
                // It gets another turn later, and other files go first.
                Err(Fail::Provider(e)) if s.is_item_problem(&e, start) => return Ok(true),
                Err(e) => {
                    s.store.file_not_tried(f.id)?;
                    return Err(e);
                }
            }
        }
    };
    s.answered();
    pulse.beat();
    s.store.file_reading(f.id)?;
    let text = task::spawn_blocking(move || files::read(kind, data));
    if let Ok(t) = text.await {
        s.store.save_file_text(f.id, &t)?;
    }
    Ok(true)
}
