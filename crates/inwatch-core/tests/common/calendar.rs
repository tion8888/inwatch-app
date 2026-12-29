//! What the calendar tests of every service share.
#![allow(dead_code)]
use super::common::*;
use inwatch_core::{
    calendar::{
        CalendarProvider, Fields, Guest, Item, When,
        check::{self, Listed, Report},
        sync::{CalendarEngine, Config},
        trial::Patience,
    },
    store::Store,
};
use jiff::{ToSpan, civil::Date, tz::TimeZone};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

pub const NY: &str = "America/New_York";
pub const DAY: i64 = 24 * 3_600_000;

pub fn quick() -> Config {
    Config {
        poll: Duration::from_millis(50),
        relist: Duration::from_secs(3600),
        calendars: Duration::from_millis(300),
        watchdog: Duration::from_secs(3 * SLOW as u64),
        retry: Duration::from_millis(20),
        retry_most: Duration::from_millis(200),
        ..Config::default()
    }
}
pub fn today() -> Date {
    TimeZone::get(NY).unwrap().to_datetime(jiff::Timestamp::now()).date()
}
/// 9:30 becomes `at(day, 9, 30)`.
pub fn at(d: Date, h: i8, m: i8) -> When {
    When::local(d.at(h, m, 0, 0), NY)
}
pub fn meeting(title: &str, d: Date, h: i8, minutes: i8) -> Fields {
    let end = d.at(h, 0, 0, 0).checked_add(i64::from(minutes).minutes()).unwrap();
    Fields::new(title, at(d, h, 0), When::local(end, NY))
}
pub fn guest(email: &str) -> Guest {
    Guest { email: email.into(), ..Guest::default() }
}
pub fn main_calendar(st: &Store, account: i64) -> i64 {
    st.calendars().unwrap().iter().find(|c| c.account == account && c.main).unwrap().id
}
pub fn agenda(st: &Store, from: Date, days: i64) -> Vec<Item> {
    st.agenda(from, from + days.days(), NY).unwrap()
}
pub fn near(st: &Store) -> Vec<Item> {
    agenda(st, today() - 40.days(), 200)
}
pub fn find(st: &Store, title: &str) -> Item {
    near(st).into_iter().find(|i| i.fields.title == title).unwrap_or_else(|| panic!("{title} is not on the calendar"))
}
/// What a person would see, without the numbers that differ between two copies.
pub fn seen(l: &[Item]) -> BTreeSet<String> {
    let f = |i: &Item| {
        let guests: BTreeSet<_> = i.fields.guests.iter().map(|g| (&g.email, g.optional)).collect();
        format!(
            "{} {} {} {:?} {:?} {:?} {} {guests:?} {:?}",
            i.fields.title, i.starts, i.ends, i.days, i.fields.busy, i.my_answer, i.fields.place, i.join
        )
    };
    l.iter().map(f).collect()
}
pub async fn ready(st: &Store, account: i64) {
    until("the first complete check", SOON, || {
        let s = st.calendar_status(account).unwrap();
        !s.incomplete && s.problem.is_none()
    })
    .await;
}
pub async fn saved(st: &Store) {
    let what = || {
        let l = st.accounts().unwrap().into_iter().flat_map(|a| st.unsaved_events(a.0).unwrap());
        l.map(|u| format!("{} {:?} {:?}", u.what, u.fields.title, u.notice)).collect::<Vec<_>>()
    };
    let t = Instant::now();
    while !what().is_empty() {
        assert!(t.elapsed() < SOON * SLOW, "not saved: {:?}", what());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
/// A second computer that reads everything from the start must show exactly the same (SYNC-6).
pub async fn same_as_fresh<P: CalendarProvider>(name: &str, st: &Store, provider: &str, p: impl Fn() -> P) {
    let d = Dir::new(&format!("fresh-{name}"));
    let fresh = d.store();
    let a = fresh.add_account(provider, "me@example.com").unwrap();
    let _e = CalendarEngine::start(fresh.clone(), a, p(), quick());
    ready(&fresh, a).await;
    let t = Instant::now();
    loop {
        let (x, y) = (seen(&near(st)), seen(&near(&fresh)));
        if x == y {
            return;
        }
        if t.elapsed() > SOON * SLOW {
            panic!(
                "{name}: only here: {:#?}\nonly there: {:#?}",
                x.difference(&y).collect::<Vec<_>>(),
                y.difference(&x).collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub async fn compared<P: Listed>(st: &Store, account: i64, p: &P) -> Report {
    // The comparison asks once, and on a busy computer an answer can come too late.
    for _ in 0..5 {
        match check::differences(st, account, p, today() - 365.days(), today() + 730.days()).await {
            Err(e) if e.to_string() == inwatch_core::provider::Error::NoAnswer.to_string() => {}
            r => return r.unwrap(),
        }
    }
    panic!("no answer five times");
}
/// The service, asked for every single time, shows what is here.
pub async fn agrees<P: Listed>(st: &Store, account: i64, p: &P) -> Report {
    let t = Instant::now();
    loop {
        let r = compared(st, account, p).await;
        if r.differences.is_empty() {
            return r;
        }
        assert!(t.elapsed() < SOON * SLOW, "{r:#?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub fn hurry() -> Patience {
    Patience { look_again: Duration::from_millis(60), settle: Duration::from_millis(60), most: SOON * SLOW, cleaning: SOON * SLOW }
}
/// A view of one account, to compare it with a fresh copy.
pub fn only(st: &Arc<Store>, account: i64) -> Arc<Store> {
    for c in st.calendars().unwrap() {
        st.show_calendar(c.id, c.account == account).unwrap();
    }
    st.clone()
}
