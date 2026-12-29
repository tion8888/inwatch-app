//! What the app sees of the calendar when someone offers times.
use fake_calendar::{google::Google, start};
use inwatch_bridge::*;
use inwatch_core::{
    auth::{App, Tokens},
    calendar::{google::GoogleCalendar, sync},
    store::{Key, Store},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

struct Quiet;
impl Listener for Quiet {
    fn changed(&self) {}
}

const HOUR: i64 = 3_600_000;

#[tokio::test(flavor = "multi_thread")]
async fn shows_what_takes_time_and_says_what_is_missing() {
    // A Monday next year at midnight in New York, so that nothing depends on today.
    let monday = "2027-01-11T05:00:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond();
    let time = |ms: i64| json!({"dateTime": jiff::Timestamp::from_millisecond(ms).unwrap().to_string(), "timeZone": "America/New_York"});
    let hours = |from: i64, to: i64| (time(monday + from * HOUR), time(monday + to * HOUR));
    let server = start(Google::new()).await;
    {
        let mut g = server.lock();
        let mut put = |id: &str, (start, end): (Value, Value), more: Value| {
            let mut v = json!({"summary": id, "start": start, "end": end});
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            g.put_on(fake_calendar::google::ME, id, v);
        };
        put("busy", hours(9, 10), json!({}));
        put("free", hours(11, 12), json!({"transparency": "transparent"}));
        put("daily", hours(-24 * 7 + 15, -24 * 7 + 16), json!({"recurrence": ["RRULE:FREQ=DAILY"]}));
        put("trip", (json!({"date": "2027-01-12"}), json!({"date": "2027-01-13"})), json!({}));
        let me = json!([{"email": fake_calendar::google::ME, "self": true, "responseStatus": "declined"}]);
        put("declined", hours(13, 14), json!({"attendees": me, "organizer": {"email": "boss@example.org"}}));
        put("last week", hours(-100, -99), json!({}));
    }

    let dir = std::env::temp_dir().join(format!("inwatch-agenda-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mail.db");
    let core = Core::open(path.to_str().unwrap().into(), vec![1; 32], HashMap::new(), Box::new(Quiet)).unwrap();
    let a = core.add_account("google".into(), fake_calendar::google::ME.into()).unwrap();
    let day = Block { start: monday, end: monday + 24 * HOUR };
    let see = |b: Block| core.agenda(b, "America/New_York".into()).unwrap();
    // An empty calendar and an unknown one must not look alike.
    assert_eq!((see(day).events.len(), see(day).missing), (0, vec![a]));

    let app = App {
        client_id: "app".into(),
        client_secret: Some("public".into()),
        auth_url: format!("{}/auth", server.url),
        token_url: format!("{}/token", server.url),
    };
    let wait = Duration::from_secs(5);
    let calendar = GoogleCalendar::at(&server.url, Tokens::new(app, "refresh-1".into(), wait), wait, 1_000_000_000);
    let store = Arc::new(Store::open(&path, &Key([1; 32])).unwrap());
    let engine = sync::CalendarEngine::start(store.clone(), a, calendar, sync::Config::default());
    let t = Instant::now();
    while store.calendar_status(a).unwrap().incomplete || store.calendars().unwrap().is_empty() {
        assert!(t.elapsed() < Duration::from_secs(20), "the calendar never arrived");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let got = see(day);
    assert!(got.complete && got.missing.is_empty() && got.stale.is_empty());
    let mut l: Vec<_> = got.events.iter().map(|e| (e.title.as_str(), (e.time.start - monday) / HOUR, e.takes_time, e.off)).collect();
    l.sort_by_key(|e| e.1);
    assert_eq!(l, [("busy", 9, true, false), ("free", 11, false, false), ("declined", 13, false, true), ("daily", 15, true, false)]);

    // The next day, which the trip fills from midnight to midnight.
    let next = see(Block { start: day.end, end: day.end + 24 * HOUR });
    let trip = next.events.iter().find(|e| e.title == "trip").unwrap();
    assert!(trip.all_day && trip.time.start == day.end && trip.time.end == day.end + 24 * HOUR);
    // A minute that touches nothing. One event ends as it starts.
    assert!(see(Block { start: monday + 10 * HOUR, end: monday + 10 * HOUR + 60_000 }).events.is_empty());
    assert!(core.agenda(day, "Nowhere/Land".into()).is_err());
    drop(engine);
    // It owns a runtime, which may not end inside another.
    tokio::task::spawn_blocking(move || drop(core)).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
