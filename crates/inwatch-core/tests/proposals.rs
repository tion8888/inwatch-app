//! Messages that suggest another time for a meeting, from every service, next to the calendar that tells
//! what came of them.
#[path = "common/calendar.rs"]
mod calendar;
mod common;
use calendar::*;
use common::*;
use fake_calendar::{google::Google, microsoft::Microsoft, start};
use fake_gmail::proposals::NewTime;
use inwatch_core::{
    auth::Tokens,
    calendar::{Notify, Outcome, Scope, Standing, When, google::GoogleCalendar, microsoft::MicrosoftCalendar, sync::CalendarEngine},
    graph::Graph,
    store::Store,
    sync::{Config, Engine},
};
use jiff::{ToSpan, civil::Date, tz::TimeZone};
use serde_json::{Value, json};
use std::time::Duration;

const PAT: &str = "Pat Example <pat@example.org>";
const G: &str = "calendars/me@example.com/events";
const M: &str = "me/calendars/cal=main/events";

fn quick_mail() -> Config {
    Config { poll: Duration::from_millis(50), watchdog: Duration::from_secs(3 * SLOW as u64), ..Config::default() }
}
fn google(url: &str) -> GoogleCalendar {
    GoogleCalendar::at(url, Tokens::new(app(url), "refresh-1".into(), DEADLINE), DEADLINE, 1_000_000_000)
}
fn microsoft(url: &str) -> MicrosoftCalendar {
    MicrosoftCalendar::new(Graph::at(url, Tokens::new(app(url), "refresh-1".into(), DEADLINE), DEADLINE, 1_000_000_000))
}
fn ms(d: Date, h: i8) -> i64 {
    at(d, h, 0).at(&TimeZone::UTC)
}
fn moment(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).unwrap().to_string()
}
fn g_time(d: Date, h: i8) -> Value {
    json!({"dateTime": moment(ms(d, h)), "timeZone": NY})
}
fn m_time(d: Date, h: i8) -> Value {
    json!({"dateTime": format!("{d}T{h:02}:00:00"), "timeZone": "Eastern Standard Time"})
}
/// One hour long, before and after.
fn new_time(uid: &str, from: &str, (a, h): (Date, i8), (b, k): (Date, i8)) -> NewTime {
    let hour = |d, h| (ms(d, h), ms(d, h) + 3_600_000);
    NewTime {
        uid: uid.into(),
        title: "Plan".into(),
        from: from.into(),
        original: hour(a, h),
        proposed: hour(b, k),
        note: "Does this work?".into(),
    }
}
/// The local number of a message, once its text is here.
async fn arrived(st: &Store, a: i64, i: u64) -> i64 {
    let id = || {
        let q = "SELECT id FROM message WHERE account = ? AND remote_id LIKE '%' || ? || '%' AND stage = 2";
        st.with_reader(|db| db.prepare(q)?.query_map((a, fake_gmail::id_of(i)), |r| r.get(0))?.collect::<Result<Vec<i64>, _>>()).unwrap()
    };
    until("the message", SOON, || id().len() == 1).await;
    id()[0]
}
fn standing(st: &Store, m: i64) -> Standing {
    st.proposal(m).unwrap().expect("a proposal")
}
async fn until_it_is(st: &Store, m: i64, o: Outcome) -> Standing {
    let t = std::time::Instant::now();
    while standing(st, m).outcome != o {
        assert!(t.elapsed() < SOON * SLOW, "not {o:?}: {:?}", standing(st, m));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    standing(st, m)
}
/// Start and end. The zones that they are written in differ between services.
fn in_ms(t: &(When, When)) -> (i64, i64) {
    (t.0.at(&TimeZone::UTC), t.1.at(&TimeZone::UTC))
}
fn times(s: &Standing) -> (Option<(i64, i64)>, (i64, i64)) {
    (s.original.as_ref().map(in_ms), in_ms(&s.proposed))
}
fn now(s: &Standing) -> Option<(i64, i64)> {
    s.now.as_ref().map(in_ms)
}

/// Someone proposes a new time for the person's own meeting, and the person moves it there in InWatch.
#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_at_google_until_it_is_accepted() {
    let (mail, cal, d) = (Kind::Gmail.start(300).await, start(Google::new()).await, Dir::new("propose-g"));
    let st = d.store();
    let day = today() + 7.days();
    cal.elsewhere("POST", G, &[], json!({"summary": "Plan", "iCalUID": "plan@x", "start": g_time(day, 9), "end": g_time(day, 10)}));
    let a = st.add_account("google", fake_calendar::google::ME).unwrap();
    let _mail = Engine::start(st.clone(), a, Kind::Gmail.reader(&mail.url, 1_000_000), quick_mail());
    let p = new_time("plan@x", PAT, (day, 9), (day + 1.day(), 14));
    mail.lock().on_time = true;
    let n = mail.lock().propose(&p);
    let m = arrived(&st, a, n).await;
    // Without a calendar nothing is claimed.
    let s = standing(&st, m);
    assert_eq!((s.outcome.clone(), s.own, s.now.clone(), s.by.address.as_str()), (Outcome::NoCalendar, false, None, "pat@example.org"));
    assert_eq!((times(&s), s.by.name.as_str()), ((Some(p.original), p.proposed), "Pat Example"));
    let body = st.body(m).unwrap().unwrap();
    assert!(body.text.unwrap().contains("proposed a new time"));

    let _cal = CalendarEngine::start(st.clone(), a, google(&cal.url), quick());
    ready(&st, a).await;
    let s = standing(&st, m);
    assert_eq!((s.outcome.clone(), s.mine, now(&s)), (Outcome::Waiting, true, Some(p.original)), "{s:?}");
    // An ordinary message proposes nothing.
    let other = arrived(&st, a, 5).await;
    assert_eq!(st.proposal(other).unwrap(), None);

    let mut later = new_time("plan@x", PAT, (day, 9), (day + 2.days(), 14));
    later.title = "Plan @ the office".into();
    let n = mail.lock().propose(&later);
    let second = arrived(&st, a, n).await;
    assert_eq!((standing(&st, m).outcome, standing(&st, second).outcome), (Outcome::Replaced, Outcome::Waiting));
    // Somebody else's proposal for the same meeting takes nobody's place.
    let n = mail.lock().propose(&new_time("plan@x", "Kim <kim@example.org>", (day, 9), (day + 3.days(), 14)));
    arrived(&st, a, n).await;
    assert_eq!(standing(&st, second).outcome, Outcome::Waiting);

    let i = find(&st, "Plan");
    let mut f = i.fields.clone();
    (f.start, f.end) = (at(day + 1.day(), 14, 0), at(day + 1.day(), 15, 0));
    st.change_event(&i.at, Scope::All, &f, Some(Notify::Nobody)).unwrap();
    // At once, before the service has it, and after.
    assert_eq!(standing(&st, m).outcome, Outcome::Accepted);
    saved(&st).await;
    let s = until_it_is(&st, m, Outcome::Accepted).await;
    assert_eq!(times(&s).0, Some(p.original), "the original time stays known");
    let s = standing(&st, second);
    assert_eq!((s.outcome.clone(), now(&s)), (Outcome::Moved, Some(p.proposed)));

    let id = cal.lock().live(fake_calendar::google::ME)[0]["id"].as_str().unwrap().to_string();
    cal.elsewhere("DELETE", &format!("{G}/{id}"), &[], Value::Null);
    until_it_is(&st, m, Outcome::NotOnCalendar).await;
}

/// The person proposed a new time to an organizer who uses Exchange. Nothing in the message says it in words.
#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_at_microsoft_and_the_organizers_answer() {
    let (mail, cal, d) = (Kind::Microsoft.start(300).await, start(Microsoft::new()).await, Dir::new("propose-m"));
    let st = d.store();
    let me = fake_calendar::microsoft::ME;
    mail.lock().address = me.into();
    let day = today() + 7.days();
    let event = |id: &str, uid: &str, d: Date| {
        let v = json!({"subject": "Plan", "iCalUId": uid, "start": m_time(d, 9), "end": m_time(d, 10)});
        cal.lock().invite("cal=main", id, v);
    };
    event("one", "plan@x", day);
    event("past", "past@x", today() - 3.days());
    let a = st.add_account("microsoft", me).unwrap();
    let _mail = Engine::start(st.clone(), a, Kind::Microsoft.reader(&mail.url, 1_000_000), quick_mail());
    let _cal = CalendarEngine::start(st.clone(), a, microsoft(&cal.url), quick());
    ready(&st, a).await;
    let own = format!("Me <{me}>");
    let p = new_time("plan@x", &own, (day, 9), (day, 15));
    let n = mail.lock().propose(&p);
    let m = arrived(&st, a, n).await;
    let s = standing(&st, m);
    assert_eq!((s.outcome.clone(), s.own, s.mine, times(&s)), (Outcome::Waiting, true, false, (Some(p.original), p.proposed)));
    let n = mail.lock().propose(&new_time("past@x", &own, (today() - 3.days(), 9), (day, 15)));
    let past = arrived(&st, a, n).await;
    assert_eq!(standing(&st, past).outcome, Outcome::NotAccepted);

    cal.lock().organizer_moves("one", m_time(day, 11), m_time(day, 12));
    let s = until_it_is(&st, m, Outcome::Moved).await;
    assert_eq!(s.now.unwrap().0.at(&TimeZone::UTC), ms(day, 11));
    cal.lock().organizer_moves("one", m_time(day, 15), m_time(day, 16));
    until_it_is(&st, m, Outcome::Accepted).await;
    // The calendar cannot be reached. What was known is still shown, with its age.
    assert_eq!(standing(&st, m).as_of, None);
    cal.faults(|f| f.outage = Some(503));
    until("a note about the outage", SOON, || standing(&st, m).as_of.is_some()).await;
    assert_eq!(standing(&st, m).outcome, Outcome::Accepted);
}

/// Only the time that the proposal is about counts, not the rest of the series.
#[tokio::test(flavor = "multi_thread")]
async fn one_time_of_a_series() {
    let (g, m, d) = (start(Google::new()).await, start(Microsoft::new()).await, Dir::new("propose-s"));
    let (gm, mm) = (Kind::Gmail.start(300).await, Kind::Microsoft.start(300).await);
    let st = d.store();
    let day = today() + 7.days();
    g.elsewhere("POST", G, &[], json!({"summary": "Plan", "iCalUID": "plan@g", "start": g_time(day, 9), "end": g_time(day, 10), "recurrence": ["RRULE:FREQ=DAILY;COUNT=5"]}));
    let rule = json!({"pattern": {"type": "daily", "interval": 1}, "range": {"type": "numbered", "numberOfOccurrences": 5, "startDate": day.to_string()}});
    m.elsewhere(
        "POST",
        M,
        &[],
        json!({"subject": "Plan", "iCalUId": "plan@m", "start": m_time(day, 9), "end": m_time(day, 10), "recurrence": rule}),
    );
    let a = st.add_account("google", fake_calendar::google::ME).unwrap();
    let b = st.add_account("microsoft", fake_calendar::microsoft::ME).unwrap();
    let _x = (
        Engine::start(st.clone(), a, Kind::Gmail.reader(&gm.url, 1_000_000), quick_mail()),
        Engine::start(st.clone(), b, Kind::Microsoft.reader(&mm.url, 1_000_000), quick_mail()),
        CalendarEngine::start(st.clone(), a, google(&g.url), quick()),
        CalendarEngine::start(st.clone(), b, microsoft(&m.url), quick()),
    );
    ready(&st, a).await;
    ready(&st, b).await;
    for (account, mail, uid) in [(a, &gm, "plan@g"), (b, &mm, "plan@m")] {
        let mut l = vec![];
        for n in 1..=2 {
            let i = mail.lock().propose(&new_time(uid, PAT, (day + n.days(), 9), (day + n.days(), 13)));
            l.push(arrived(&st, account, i).await);
        }
        assert_eq!([standing(&st, l[0]).outcome, standing(&st, l[1]).outcome], [Outcome::Waiting, Outcome::Waiting], "{uid}");
        let second = agenda(&st, day + 2.days(), 1).into_iter().find(|i| i.account == account).unwrap();
        let mut f = second.fields.clone();
        (f.start, f.end) = (at(day + 2.days(), 13, 0), at(day + 2.days(), 14, 0));
        st.change_event(&second.at, Scope::One, &f, None).unwrap();
        assert_eq!([standing(&st, l[0]).outcome, standing(&st, l[1]).outcome], [Outcome::Waiting, Outcome::Accepted], "{uid}");
        saved(&st).await;
        let s = until_it_is(&st, l[1], Outcome::Accepted).await;
        assert_eq!(standing(&st, l[0]).outcome, Outcome::Waiting, "{uid}");
        assert_eq!(now(&s), Some(times(&s).1), "{uid}");
        let first = agenda(&st, day + 1.day(), 1).into_iter().find(|i| i.account == account).unwrap();
        st.delete_event(&first.at, Scope::One, None).unwrap();
        saved(&st).await;
        let o = standing(&st, l[0]).outcome;
        assert!([Outcome::Cancelled, Outcome::NotOnCalendar].contains(&o), "{uid}: {o:?}");
    }
}

/// Outlook's own calendar file, at a service that InWatch reads over IMAP.
#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_from_outlook_at_another_service() {
    let (mail, d) = (Kind::Imap.start(60).await, Dir::new("propose-i"));
    let st = d.store();
    let a = st.add_account("imap", "me@example.com").unwrap();
    let _mail = Engine::start(st.clone(), a, Kind::Imap.reader(&mail.url, 1_000_000), quick_mail());
    let day = today() + 7.days();
    let p = new_time("plan@x", PAT, (day, 9), (day, 15));
    mail.lock().propose(&p);
    let q = "SELECT message FROM proposal";
    let found = || st.with_reader(|db| db.prepare(q)?.query_map([], |r| r.get(0))?.collect::<Result<Vec<i64>, _>>()).unwrap();
    until("the proposal", SOON, || found().len() == 1).await;
    let s = standing(&st, found()[0]);
    assert_eq!((s.outcome.clone(), times(&s)), (Outcome::NoCalendar, (Some(p.original), p.proposed)));
}
