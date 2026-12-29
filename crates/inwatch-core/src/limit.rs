//! Keeps one account inside its request quota, and lets urgent work go first.
use crate::{provider::Priority, store::now_ms};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;

pub struct Limiter {
    rate: f64,
    burst: f64,
    reserve: f64,
    state: Mutex<State>,
    waiting: AtomicUsize,
    sending: AtomicUsize,
}
struct State {
    tokens: f64,
    at: Instant,
    /// Until then, nothing is asked at all.
    blocked: Pause,
    /// Until then, only what cannot wait is asked, and only one request at a time.
    calm: Pause,
    /// Until then, nothing is sent. Looking whether something was sent goes on.
    unsent: Pause,
    /// The one request that is trying whether the service answers again.
    trying: Option<Instant>,
    refusals: u32,
    /// How much of the rate is ours. The service counts all devices of a person together, so each of them
    /// takes less after a refusal, and slowly more again.
    share: f64,
    lowered: Option<Instant>,
}

/// The end of a pause. The first clock stands still while the computer sleeps, and the second one can be set,
/// so the pause is over when either says so.
#[derive(Clone, Copy)]
struct Pause {
    at: Instant,
    clock: i64,
}
impl Pause {
    fn of(d: Duration) -> Self {
        Pause { at: Instant::now() + d, clock: now_ms() + d.as_millis() as i64 }
    }
    fn left(self) -> Duration {
        let clock = Duration::from_millis(u64::try_from(self.clock - now_ms()).unwrap_or(0));
        self.at.saturating_duration_since(Instant::now()).min(clock)
    }
    fn is_on(self) -> bool {
        self.left() > Duration::ZERO
    }
    /// Whichever ends later.
    fn or(self, other: Self) -> Self {
        if other.left() > self.left() { other } else { self }
    }
}

/// Why the service turned a request down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Refusal {
    /// It said how long to wait, and that holds for everything.
    For(Duration),
    /// It said how long to wait before sending more.
    SendingFor(Duration),
    /// The share of this minute is used up, maybe by another device. The next minute has more.
    Quota,
    Unknown,
}

/// The rate never falls below this part of itself.
const LEAST: f64 = 0.1;
/// From nothing to the whole rate again, in seconds.
const RECOVERY: f64 = 1200.0;
/// A request that gets no answer holds up the next one for this long at most.
const NO_ANSWER: Duration = Duration::from_secs(10);
/// A message that has to wait longer goes back to the Outbox, where the person can still take it back.
const SEND_WAIT: Duration = Duration::from_secs(10);
/// The longest time to believe.
const LONGEST: Duration = Duration::from_secs(3600);
const LONGEST_SENDING: Duration = Duration::from_secs(86_400);

impl Limiter {
    /// Never spends more than `per_minute` units in any 60 seconds.
    pub fn new(per_minute: u32) -> Self {
        let m = f64::from(per_minute);
        let now = Instant::now();
        Limiter {
            rate: m * 0.9 / 60.0,
            burst: m * 0.1,
            reserve: m * 0.04,
            state: Mutex::new(State {
                tokens: m * 0.1,
                at: now,
                blocked: Pause::of(Duration::ZERO),
                calm: Pause::of(Duration::ZERO),
                unsent: Pause::of(Duration::ZERO),
                trying: None,
                refusals: 0,
                share: 1.0,
                lowered: None,
            }),
            waiting: AtomicUsize::new(0),
            sending: AtomicUsize::new(0),
        }
    }

    /// Waits for its turn. False only for sending, when the service wants a longer pause than a message should
    /// wait here.
    #[must_use]
    pub async fn acquire(&self, units: u32, p: Priority) -> bool {
        self.turn(units, p, false).await
    }
    /// The same for the request that sends a message. Only this one waits when the service wants a pause in sending.
    #[must_use]
    pub async fn acquire_to_send(&self, units: u32) -> bool {
        self.turn(units, Priority::Send, true).await
    }
    async fn turn(&self, units: u32, p: Priority, sends: bool) -> bool {
        let units = f64::from(units);
        // Lower priorities must leave some quota unspent, so that new mail never waits behind them.
        let need = units
            + match p {
                Priority::Send | Priority::Urgent => 0.0,
                Priority::Recent => self.reserve / 2.0,
                Priority::Background => self.reserve,
            };
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let _w = Waiting(&self.waiting);
        // A send costs more than a download. Without this, small requests would keep using up what it needs.
        let _s = (p == Priority::Send).then(|| {
            self.sending.fetch_add(1, Ordering::Relaxed);
            Waiting(&self.sending)
        });
        loop {
            let wait = {
                let mut s = self.state.lock().unwrap();
                let now = Instant::now();
                let passed = (now - s.at).as_secs_f64();
                s.share = (s.share + passed / RECOVERY).min(1.0);
                let rate = self.rate * s.share;
                s.tokens = (s.tokens + passed * rate).min(self.burst);
                s.at = now;
                let pressing = matches!(p, Priority::Send | Priority::Urgent);
                let pause = if sends { s.blocked.or(s.unsent) } else { s.blocked }.left();
                let calm = s.calm.left();
                if p == Priority::Send && pause > SEND_WAIT {
                    return false;
                }
                if pause > Duration::ZERO {
                    pause
                } else if calm > Duration::ZERO && !pressing {
                    calm
                } else if calm > Duration::ZERO && s.trying.is_some_and(|t| now - t < NO_ANSWER) {
                    Duration::from_millis(50)
                } else if p != Priority::Send && self.sending.load(Ordering::Relaxed) > 0 {
                    Duration::from_millis(20)
                } else if s.tokens >= need {
                    s.tokens -= units;
                    if calm > Duration::ZERO {
                        s.trying = Some(now);
                    }
                    return true;
                } else {
                    Duration::from_secs_f64((need - s.tokens) / rate)
                }
            };
            // Not longer at once, because the computer may sleep meanwhile.
            tokio::time::sleep(wait.clamp(Duration::from_millis(1), Duration::from_secs(5))).await;
        }
    }

    /// The service refused a request: pause, longer each time in a row.
    pub fn refused(&self, why: Refusal) {
        let mut s = self.state.lock().unwrap();
        let now = Instant::now();
        match why {
            Refusal::SendingFor(d) => {
                s.unsent = s.unsent.or(Pause::of(d.min(LONGEST_SENDING)));
                s.trying = None;
                return;
            }
            // It holds, whatever else was refused at the same time.
            Refusal::For(d) => {
                s.blocked = s.blocked.or(Pause::of(d.min(LONGEST)));
                s.calm = s.calm.or(s.blocked);
            }
            // Several requests were refused at once. Count that as one.
            _ if s.blocked.is_on() => return,
            _ => {
                s.refusals = (s.refusals + 1).min(5);
                let wait = Duration::from_secs(1 << s.refusals);
                s.calm = s.calm.or(Pause::of(wait));
                // New mail asks for very little, so it tries again soon.
                s.blocked = Pause::of(if why == Refusal::Quota { wait.min(Duration::from_secs(2)) } else { wait });
            }
        }
        // Only the rate gets lower. With a smaller store, an expensive request could never be made.
        if s.lowered.is_none_or(|l| now - l > Duration::from_secs(60)) {
            s.share = (s.share * 0.6).max(LEAST);
            s.lowered = Some(now);
        }
        s.trying = None;
        s.tokens = 0.0;
    }
    pub fn accepted(&self) {
        let mut s = self.state.lock().unwrap();
        s.trying = None;
        // One small request that went through does not end the pause for the rest.
        if !s.calm.is_on() && s.calm.at.elapsed() > Duration::from_secs(10) {
            s.refusals = 0;
        }
    }
    /// True while nothing at all is asked.
    pub fn is_resting(&self) -> bool {
        self.state.lock().unwrap().blocked.is_on()
    }
    pub fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn stays_inside_the_quota_and_lets_urgent_work_first() {
        let l = std::sync::Arc::new(Limiter::new(6000));
        let start = Instant::now();
        let mut spent = 0;
        while start.elapsed() < Duration::from_secs(60) {
            assert!(l.acquire(20, Priority::Background).await);
            spent += 20;
        }
        assert!((5300..=6000).contains(&spent), "{spent}");
        let l2 = l.clone();
        let busy = tokio::spawn(async move {
            loop {
                assert!(l2.acquire(60, Priority::Background).await);
            }
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        let t = Instant::now();
        assert!(l.acquire(60, Priority::Urgent).await);
        assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
        // A send gets its turn even among urgent requests that never stop.
        let l3 = l.clone();
        let urgent = tokio::spawn(async move {
            loop {
                assert!(l3.acquire(20, Priority::Urgent).await);
            }
        });
        tokio::time::sleep(Duration::from_secs(10)).await;
        let t = Instant::now();
        assert!(l.acquire(100, Priority::Send).await);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        urgent.abort();
        busy.abort();
        l.refused(Refusal::For(Duration::from_secs(7)));
        let t = Instant::now();
        assert!(l.acquire(5, Priority::Urgent).await);
        assert!(t.elapsed() >= Duration::from_secs(7));
    }

    /// Counts what several devices of one person spend together, a minute at a time.
    #[tokio::test(start_paused = true)]
    async fn devices_that_share_a_quota_leave_room_for_each_other() {
        use std::sync::Arc;
        let used = Arc::new(Mutex::new((Instant::now(), 0u32)));
        let ask = move |units: u32| {
            let mut u = used.lock().unwrap();
            if u.0.elapsed() >= Duration::from_secs(60) {
                *u = (Instant::now(), 0);
            }
            let fits = u.1 + units <= 6000;
            u.1 += if fits { units } else { 0 };
            fits
        };
        let old = Arc::new([const { AtomicUsize::new(0) }; 3]);
        let refused = Arc::new(AtomicUsize::new(0));
        let slowest = Arc::new(Mutex::new([Duration::ZERO; 3]));
        let mut all = tokio::task::JoinSet::new();
        for i in 0..3 {
            let l = Arc::new(Limiter::new(6000));
            for _ in 0..8 {
                let (l, ask, old, refused) = (l.clone(), ask.clone(), old.clone(), refused.clone());
                all.spawn(async move {
                    loop {
                        assert!(l.acquire(20, Priority::Background).await);
                        if ask(20) {
                            l.accepted();
                            old[i].fetch_add(1, Ordering::Relaxed);
                        } else {
                            refused.fetch_add(1, Ordering::Relaxed);
                            l.refused(Refusal::Quota);
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                });
            }
            let (ask, slowest) = (ask.clone(), slowest.clone());
            all.spawn(async move {
                // The first minutes are for finding out how much there is.
                tokio::time::sleep(Duration::from_secs(300)).await;
                loop {
                    let t = Instant::now();
                    loop {
                        assert!(l.acquire(2, Priority::Urgent).await);
                        if ask(2) {
                            break l.accepted();
                        }
                        l.refused(Refusal::Quota);
                    }
                    {
                        let s = &mut slowest.lock().unwrap()[i];
                        *s = (*s).max(t.elapsed());
                    }
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            });
        }
        tokio::time::sleep(Duration::from_secs(1800)).await;
        all.abort_all();
        let old: Vec<usize> = old.iter().map(|o| o.load(Ordering::Relaxed)).collect();
        let (refused, slowest) = (refused.load(Ordering::Relaxed), *slowest.lock().unwrap());
        let what = format!("{old:?} old messages, {refused} refused, new mail waited at most {slowest:?}");
        assert!(slowest.iter().all(|s| *s < Duration::from_secs(20)), "{what}");
        // Half of what Google allows, fairly divided.
        assert!(old.iter().all(|o| *o > 30 * 6000 / 20 / 2 / 3), "{what}");
        assert!(refused < 200, "{what}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_lets_one_urgent_request_try_at_a_time() {
        use std::sync::Arc;
        let l = Arc::new(Limiter::new(6000));
        let begun = Instant::now();
        let asked = Arc::new(Mutex::new(vec![]));
        // One refusal after the other, so that the pause for old mail is long.
        for _ in 0..5 {
            l.refused(Refusal::Quota);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let paused = Instant::now();
        let mut all = tokio::task::JoinSet::new();
        for _ in 0..50 {
            let (l, asked) = (l.clone(), asked.clone());
            all.spawn(async move {
                assert!(l.acquire(20, Priority::Urgent).await);
                asked.lock().unwrap().push(Instant::now());
                tokio::time::sleep(Duration::from_millis(200)).await;
                l.refused(Refusal::Quota);
            });
        }
        tokio::time::sleep(Duration::from_secs(20)).await;
        let n = asked.lock().unwrap().len();
        assert!((5..=10).contains(&n), "{n} requests in 20 seconds of refusals");
        let close = asked.lock().unwrap().windows(2).map(|w| w[1] - w[0]).min().unwrap();
        assert!(close >= Duration::from_secs(2), "{close:?}");
        all.abort_all();
        while all.join_next().await.is_some() {}

        // What was asked last gets no answer. The next one that works does not end the pause for old mail.
        let t = Instant::now();
        assert!(l.acquire(2, Priority::Urgent).await);
        assert!(t.elapsed() <= NO_ANSWER + Duration::from_secs(1), "{:?}", t.elapsed());
        l.accepted();
        assert!(l.acquire(2, Priority::Background).await);
        assert!(t.elapsed() > Duration::from_secs(8), "old mail went on after {:?} of {:?}", t.elapsed(), paused - begun);
    }

    #[tokio::test(start_paused = true)]
    async fn a_named_time_holds_for_everything_and_others_grow() {
        let l = Limiter::new(6000);
        l.refused(Refusal::Quota);
        // It came with the same bunch of refusals.
        l.refused(Refusal::For(Duration::from_secs(40)));
        l.accepted();
        assert!(!l.acquire(1, Priority::Send).await, "a message waits in the Outbox");
        let t = Instant::now();
        assert!(l.acquire(1, Priority::Urgent).await);
        assert!(t.elapsed() >= Duration::from_secs(40), "{:?}", t.elapsed());

        let l = Limiter::new(6000);
        for want in [2, 4, 8, 16, 32, 32] {
            l.refused(Refusal::Unknown);
            let t = Instant::now();
            assert!(l.acquire(1, Priority::Urgent).await);
            assert!(t.elapsed() >= Duration::from_secs(want), "{:?} instead of {want} s", t.elapsed());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sending_works_at_the_lowest_rate_and_has_its_own_pause() {
        let l = Limiter::new(6000);
        for _ in 0..10 {
            l.refused(Refusal::Quota);
            tokio::time::sleep(Duration::from_secs(61)).await;
        }
        let share = l.state.lock().unwrap().share;
        assert!(share < 0.25, "{share}");
        l.state.lock().unwrap().share = LEAST;
        l.refused(Refusal::Quota);
        let t = Instant::now();
        assert!(l.acquire(100, Priority::Send).await);
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
        l.accepted();

        l.refused(Refusal::SendingFor(Duration::from_secs(7200)));
        assert!(!l.acquire_to_send(100).await);
        let t = Instant::now();
        assert!(l.acquire(20, Priority::Urgent).await);
        assert!(t.elapsed() < Duration::from_secs(5), "reading goes on");
        l.accepted();
        assert!(l.acquire(20, Priority::Send).await, "it can look for what was sent before");
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
        tokio::time::sleep(Duration::from_secs(7200)).await;
        assert!(l.acquire_to_send(100).await);
    }

    /// A computer that slept through the pause does not wait for the rest of it.
    #[tokio::test(start_paused = true)]
    async fn a_pause_ends_while_the_computer_sleeps() {
        let l = Limiter::new(6000);
        l.refused(Refusal::SendingFor(Duration::from_secs(7200)));
        l.refused(Refusal::For(Duration::from_secs(3600)));
        assert!(!l.acquire_to_send(100).await && l.is_resting());
        {
            let mut s = l.state.lock().unwrap();
            let past = now_ms() - 1;
            (s.unsent.clock, s.blocked.clock, s.calm.clock) = (past, past, past);
        }
        let t = Instant::now();
        assert!(!l.is_resting());
        assert!(l.acquire_to_send(100).await && l.acquire(20, Priority::Background).await);
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    }
}
