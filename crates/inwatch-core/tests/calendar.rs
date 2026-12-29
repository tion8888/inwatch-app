//! Replays the calendar failures in docs/reliability.md against fake Google and Microsoft
//! calendars, and compares repeating events between both.
#[path = "common/calendar.rs"]
mod calendar;
mod common;
use calendar::*;
use common::*;
use fake_calendar::{Faults, Server, google::Google, microsoft::Microsoft, start};
use inwatch_core::{
    auth::Tokens,
    calendar::{
        Answer, Busy, CalendarProvider, EventRef, Fields, Guest, Item, Notify, SaveError, Saved, Scope, Target, When,
        check::{Listed, ReadOnly},
        google::GoogleCalendar,
        microsoft::MicrosoftCalendar,
        sync::CalendarEngine,
        trial::{self, OwnOnly, Patience},
    },
    graph::Graph,
    provider::{Error, Position},
    store::{Store, now_ms},
};
use jiff::{ToSpan, civil::Date, tz::TimeZone};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

fn google(url: &str) -> GoogleCalendar {
    GoogleCalendar::at(url, Tokens::new(app(url), "refresh-1".into(), DEADLINE), DEADLINE, 1_000_000_000)
}
fn microsoft(url: &str) -> MicrosoftCalendar {
    MicrosoftCalendar::new(Graph::at(url, Tokens::new(app(url), "refresh-1".into(), DEADLINE), DEADLINE, 1_000_000_000))
}
fn sync_google(s: &Server<Google>, st: &Arc<Store>) -> (i64, CalendarEngine<GoogleCalendar>) {
    let a = st.add_account("google", fake_calendar::google::ME).unwrap();
    (a, CalendarEngine::start(st.clone(), a, google(&s.url), quick()))
}
fn sync_microsoft(s: &Server<Microsoft>, st: &Arc<Store>) -> (i64, CalendarEngine<MicrosoftCalendar>) {
    let a = st.add_account("microsoft", fake_calendar::microsoft::ME).unwrap();
    (a, CalendarEngine::start(st.clone(), a, microsoft(&s.url), quick()))
}

const G: &str = "calendars/me@example.com/events";
const M: &str = "me/calendars/cal=main/events";
fn g_time(d: Date, h: i8) -> Value {
    json!({"dateTime": jiff::Timestamp::from_millisecond(at(d, h, 0).at(&TimeZone::UTC)).unwrap().to_string(), "timeZone": NY})
}
fn m_time(d: Date, h: i8) -> Value {
    json!({"dateTime": format!("{d}T{h:02}:00:00"), "timeZone": "Eastern Standard Time"})
}

// ---- Reading ----

/// CAL-1: changes made elsewhere appear. The real app checks every 20 seconds, the tests every 50 ms.
#[tokio::test(flavor = "multi_thread")]
async fn changes_elsewhere_appear_after_the_next_check() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("cal1");
    let st = d.store();
    let day = today();
    for i in 0..100i64 {
        let on = day + (i % 20).days();
        g.elsewhere("POST", G, &[], json!({"summary": format!("G{i}"), "start": g_time(on, 9), "end": g_time(on, 10)}));
        m.elsewhere("POST", M, &[], json!({"subject": format!("M{i}"), "start": m_time(on, 9), "end": m_time(on, 10)}));
    }
    g.faults(|f| f.page = 7);
    m.faults(|f| f.page = 7);
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    assert_eq!(near(&st).len(), 200);
    let ids = |l: Vec<Value>| l.iter().map(|v| v["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let gl = ids(g.lock().live("me@example.com").into_iter().cloned().collect());
    let ml = ids(m.lock().live("cal=main"));
    let t = Instant::now();
    for (i, (x, y)) in gl.iter().zip(&ml).enumerate() {
        if i % 4 == 0 {
            g.elsewhere("DELETE", &format!("{G}/{x}"), &[], Value::Null);
            m.remove(y);
        } else {
            g.elsewhere("PATCH", &format!("{G}/{x}"), &[], json!({"start": g_time(day, 14), "end": g_time(day, 15)}));
            m.change(y, json!({"start": m_time(day, 14), "end": m_time(day, 15)}));
        }
    }
    until("all changes", SOON, || {
        let l = near(&st);
        l.len() == 150 && l.iter().all(|i| i.fields.start == at(day, 14, 0))
    })
    .await;
    println!("200 changes on two services appeared after {:?}, checking every 50 ms", t.elapsed());
    same_as_fresh("cal1g", &only(&st, a), "google", || google(&g.url)).await;
}

/// Both services describe the same series in their own way, and Microsoft's fake works out every time
/// itself. Over two years with four clock changes, both must give the same times.
#[tokio::test(flavor = "multi_thread")]
async fn repeating_events_agree_between_both_services() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let first = today() - 60.days();
    let rules = [
        (
            "Daily",
            "RRULE:FREQ=DAILY;INTERVAL=2;COUNT=200",
            json!({"type": "daily", "interval": 2}),
            json!({"type": "numbered", "numberOfOccurrences": 200}),
        ),
        (
            "Weekly",
            "RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH;WKST=SU",
            json!({"type": "weekly", "interval": 2, "daysOfWeek": ["monday", "thursday"], "firstDayOfWeek": "sunday"}),
            json!({"type": "noEnd"}),
        ),
        (
            "Monthly",
            "RRULE:FREQ=MONTHLY;BYDAY=2TU",
            json!({"type": "relativeMonthly", "interval": 1, "daysOfWeek": ["tuesday"], "index": "second"}),
            json!({"type": "noEnd"}),
        ),
        (
            "Last Friday",
            "RRULE:FREQ=MONTHLY;BYDAY=-1FR",
            json!({"type": "relativeMonthly", "interval": 1, "daysOfWeek": ["friday"], "index": "last"}),
            json!({"type": "noEnd"}),
        ),
        (
            "On the 15th",
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=15",
            json!({"type": "absoluteMonthly", "interval": 1, "dayOfMonth": 15}),
            json!({"type": "noEnd"}),
        ),
    ];
    for (name, rule, pattern, range) in rules {
        // The first time has to match the rule, as both services expect.
        let s = When::local(first.at(0, 30, 0, 0), NY);
        let l =
            inwatch_core::calendar::repeat::between(&s, &s, &[rule.into()], 0, jiff::Timestamp::now().as_millisecond() + 1000 * 86_400_000)
                .unwrap();
        let day = l.iter().map(|t| t.start.wall().date()).find(|d| fits(name, *d)).unwrap();
        let mut range = range;
        range["startDate"] = json!(day.to_string());
        g.elsewhere("POST", G, &[], json!({"summary": name, "recurrence": [rule], "start": g_time(day, 1), "end": g_time(day, 4)}));
        let r = json!({"pattern": pattern, "range": range});
        m.elsewhere("POST", M, &[], json!({"subject": name, "recurrence": r, "start": m_time(day, 1), "end": m_time(day, 4)}));
    }
    let d = Dir::new("agree");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let all = agenda(&st, first - 5.days(), 730);
    let of = |x: i64| all.iter().filter(|i| i.account == x).map(|i| (i.fields.title.clone(), i.starts, i.ends)).collect::<BTreeSet<_>>();
    let (x, y) = (of(a), of(b));
    assert!(x.len() > 350, "{}", x.len());
    assert_eq!(x.symmetric_difference(&y).collect::<Vec<_>>(), Vec::<&(String, i64, i64)>::new());
    let zone = TimeZone::get(NY).unwrap();
    agrees(&st, a, &google(&g.url)).await;
    let r = agrees(&st, b, &microsoft(&m.url)).await;
    assert_eq!(r.rules, 5);
    assert!(all.iter().all(|i| inwatch_core::calendar::time::wall(i.starts, &zone).hour() == 1), "the clock time moved");
}
fn fits(name: &str, d: Date) -> bool {
    use jiff::civil::Weekday::*;
    match name {
        "Weekly" => d.weekday() == Monday,
        "Monthly" => d.weekday() == Tuesday && (8..15).contains(&d.day()),
        "Last Friday" => d.weekday() == Friday && d.day() + 7 > d.days_in_month(),
        "On the 15th" => d.day() == 15,
        _ => true,
    }
}

/// CAL-5: an unanswered invitation stays on the calendar with its link. Nothing about mail can change that.
#[tokio::test(flavor = "multi_thread")]
async fn invitations_stay_until_answered() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let day = today() + 3.days();
    g.lock().invite(
        "me@example.com",
        "invite1",
        json!({"summary": "Google invitation", "start": g_time(day, 9), "end": g_time(day, 10),
        "location": "https://zoom.example/j/1", "description": "Join: https://us02web.zoom.us/j/123?pwd=x"}),
    );
    m.lock().invite(
        "cal=main",
        "invite2",
        json!({"subject": "Microsoft invitation", "start": m_time(day, 11), "end": m_time(day, 12),
        "isOnlineMeeting": true, "showAs": "tentative"}),
    );
    let weekly =
        json!({"pattern": {"type": "daily", "interval": 1}, "range": {"type": "noEnd", "startDate": (day - 30.days()).to_string()}});
    m.lock().invite(
        "cal=main",
        "invite3",
        json!({"subject": "Daily invitation", "start": m_time(day - 30.days(), 15), "end": m_time(day - 30.days(), 16),
        "recurrence": weekly}),
    );
    let d = Dir::new("cal5");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let waiting = |st: &Store| st.invitations(NY).unwrap().into_iter().map(|i| i.fields.title).collect::<Vec<_>>();
    let mut all = waiting(&st);
    all.sort();
    assert_eq!(all, ["Daily invitation", "Google invitation", "Microsoft invitation"]);
    let i = find(&st, "Google invitation");
    assert_eq!((i.my_answer, i.join.as_ref().unwrap().service.as_str(), i.can_edit), (Some(Answer::Waiting), "Zoom", false));
    assert!(i.web_link.contains("authuser=me@example.com"));
    assert_eq!(find(&st, "Microsoft invitation").join.unwrap().service, "Microsoft Teams");

    // The answer shows at once, and the organizer hears about it only if the person wants that.
    st.answer_invitation(&i.at, Scope::One, Answer::Accepted, "See you there", true).unwrap();
    assert_eq!(find(&st, "Google invitation").my_answer, Some(Answer::Accepted));
    let x = find(&st, "Microsoft invitation");
    st.answer_invitation(&x.at, Scope::One, Answer::Tentative, "", false).unwrap();
    let x = find(&st, "Daily invitation");
    st.answer_invitation(&x.at, Scope::All, Answer::Accepted, "", true).unwrap();
    saved(&st).await;
    assert_eq!(waiting(&st), Vec::<String>::new());
    let w = &g.writes()[0];
    assert_eq!((w.query["sendUpdates"].as_str(), w.body["attendees"][0]["comment"].as_str()), ("all", Some("See you there")));
    let people = g.lock().live("me@example.com")[0]["attendees"].clone();
    assert_eq!(
        (people.as_array().unwrap().len(), people[1]["responseStatus"].as_str()),
        (2, Some("accepted")),
        "the other guests are untouched"
    );
    let told: Vec<_> = m.writes().iter().map(|w| (w.path.last().unwrap().clone(), w.body["sendResponse"].clone())).collect();
    assert!(told.contains(&("tentativelyAccept".into(), json!(false))) && told.contains(&("accept".into(), json!(true))), "{told:?}");
    until("the answer on every time", SOON, || {
        near(&st).iter().filter(|i| i.fields.title == "Daily invitation").all(|i| i.my_answer == Some(Answer::Accepted))
    })
    .await;
    same_as_fresh("cal5", &only(&st, b), "microsoft", || microsoft(&m.url)).await;
}

// ---- Failures while reading ----

/// SYNC-2, SYNC-3 and SYNC-5: an expired position, an unreadable event and a calendar that never answers.
#[tokio::test(flavor = "multi_thread")]
async fn trouble_with_one_thing_does_not_stop_the_rest() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    g.lock().add_calendar("stuck", "owner", NY);
    m.lock().add_calendar("stuck", "me@example.net", true);
    g.faults(|f| {
        f.hang_calendars.insert("stuck".into());
    });
    m.faults(|f| {
        f.hang_calendars.insert("stuck".into());
    });
    let day = today();
    let one = |s: &str, k: &str| json!({k: s, "start": g_time(day, 9), "end": g_time(day, 10)});
    let bad = g.elsewhere("POST", G, &[], one("Unreadable", "summary"));
    g.faults(|f| {
        f.garbage_ids.insert(bad["id"].as_str().unwrap().into());
    });
    g.elsewhere("POST", G, &[], one("Fine", "summary"));
    m.elsewhere("POST", M, &[], json!({"subject": "Fine too", "start": m_time(day, 9), "end": m_time(day, 10)}));
    let d = Dir::new("trouble");
    let st = d.store();
    let ((a, _x), (_b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    until("the other events", SOON, || near(&st).len() == 2).await;
    until("the unreadable one is counted", SOON, || st.calendar_status(a).unwrap().set_aside == 1).await;
    until("the stuck calendar is named as a problem", SOON, || st.calendar_status(a).unwrap().problem.is_some()).await;
    g.lock().expire_positions();
    m.lock().expire_positions();
    g.elsewhere("POST", G, &[], one("After", "summary"));
    m.elsewhere("POST", M, &[], json!({"subject": "After too", "start": m_time(day, 12), "end": m_time(day, 13)}));
    // Nothing may disappear while everything is listed again.
    until("the new events", SOON, || {
        let l = near(&st);
        assert!(l.len() >= 2);
        l.len() == 4
    })
    .await;
    g.faults(|f| f.garbage_ids.clear());
    g.lock().expire_positions();
    until("the repaired event", SOON, || near(&st).len() == 5 && st.calendar_status(a).unwrap().set_aside == 0).await;
}

/// Microsoft refuses to list more than about 1000 entries at once, and a daily meeting alone gives most of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_calendar_too_full_for_one_list_is_read_in_parts() {
    let m = start(Microsoft::new()).await;
    let day = today();
    let daily = |s: &str| {
        let r =
            json!({"pattern": {"type": "daily", "interval": 1}, "range": {"type": "noEnd", "startDate": (day - 30.days()).to_string()}});
        json!({"subject": s, "recurrence": r, "start": m_time(day - 30.days(), 9), "end": m_time(day - 30.days(), 10)})
    };
    m.elsewhere("POST", M, &[], daily("Daily"));
    let far = day + 500.days();
    for (s, on) in [("Goes far", day), ("Comes near", far), ("Goes away", day), ("Goes away later", far)] {
        m.elsewhere("POST", M, &[], json!({"subject": s, "start": m_time(on, 12), "end": m_time(on, 13)}));
    }
    let d = Dir::new("full");
    let st = d.store();
    // All of it fits at first, so there is one saved link when it becomes too much.
    m.faults(|f| f.most = 1000);
    let (a, _e) = sync_microsoft(&m, &st);
    ready(&st, a).await;
    let titles = |on: Date| {
        let mut l: Vec<_> = agenda(&st, on, 1).into_iter().map(|i| i.fields.title).collect();
        l.sort();
        l
    };
    assert_eq!(titles(day), ["Daily", "Goes away", "Goes far"]);
    m.elsewhere("POST", M, &[], daily("Second"));
    until("the second series, near and far", SOON, || {
        assert!(titles(day).len() >= 3, "nothing may disappear meanwhile");
        titles(day).contains(&"Second".into()) && titles(far).contains(&"Second".into())
    })
    .await;
    until("no problem", SOON, || st.calendar_status(a).unwrap().problem.is_none()).await;
    let id = |t: &str| m.lock().live("cal=main").iter().find(|v| v["subject"] == t).unwrap()["id"].as_str().unwrap().to_string();
    m.change(&id("Goes far"), json!({"start": m_time(far, 14), "end": m_time(far, 15)}));
    m.change(&id("Comes near"), json!({"start": m_time(day, 14), "end": m_time(day, 15)}));
    m.remove(&id("Goes away"));
    m.remove(&id("Goes away later"));
    until("changes from one part to another", SOON, || {
        titles(day) == ["Comes near", "Daily", "Second"] && titles(far) == ["Daily", "Goes far", "Second"]
    })
    .await;
    // It stays so after more checks.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(titles(day), ["Comes near", "Daily", "Second"]);
    assert_eq!(titles(far), ["Daily", "Goes far", "Second"]);
    m.faults(|f| f.most = 0);
    same_as_fresh("full", &only(&st, a), "microsoft", || microsoft(&m.url)).await;
}

/// SYNC-2: a saved link that makes the server fail each time does not stop a calendar for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_that_always_fails_is_given_up() {
    let m = start(Microsoft::new()).await;
    let day = today();
    let one = |s: &str| json!({"subject": s, "start": m_time(day, 9), "end": m_time(day, 10)});
    m.elsewhere("POST", M, &[], one("Before"));
    let d = Dir::new("broken-link");
    let st = d.store();
    let (a, _e) = sync_microsoft(&m, &st);
    ready(&st, a).await;
    m.faults(|f| f.broken_links = Some(500));
    m.elsewhere("POST", M, &[], one("After"));
    until("the new event", SOON, || {
        assert!(!near(&st).is_empty());
        near(&st).len() == 2
    })
    .await;
}

/// The test server forgets its lists when it starts again, and says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_the_server_does_not_know_is_replaced() {
    let (one, two) = (start(Microsoft::new()).await, start(Microsoft::new()).await);
    let day = today();
    two.elsewhere("POST", M, &[], json!({"subject": "New", "start": m_time(day, 9), "end": m_time(day, 10)}));
    let c = Target { remote_id: "cal=main".into(), zone: NY.into() };
    let window = (at(day, 0, 0).at(&TimeZone::UTC), at(day + 7.days(), 0, 0).at(&TimeZone::UTC));
    let first = microsoft(&one.url).changes(&c, None, window).await.unwrap();
    let moved = Position::new(&first.next.as_str().replace(&one.url, &two.url)).unwrap();
    assert!(matches!(microsoft(&two.url).changes(&c, Some(&moved), window).await, Err(Error::PositionRejected)));
    assert_eq!(microsoft(&two.url).changes(&c, None, window).await.unwrap().items.len(), 1);
}

/// SYNC-9: throwing away the local copy never loses what the person did.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuild_and_a_restart_keep_unsaved_changes() {
    let g = start(Google::new()).await;
    let day = today();
    g.elsewhere("POST", G, &[], json!({"summary": "Old", "start": g_time(day, 9), "end": g_time(day, 10)}));
    let d = Dir::new("rebuild");
    let st = d.store();
    let (a, e) = sync_google(&g, &st);
    ready(&st, a).await;
    g.faults(|f| f.outage = Some(503));
    let c = main_calendar(&st, a);
    st.new_event(c, &meeting("New", day, 13, 30), None).unwrap();
    let old = find(&st, "Old");
    st.change_event(&old.at, Scope::One, &Fields { title: "Old, renamed".into(), ..old.fields }, None).unwrap();
    drop(e);
    drop(st);
    let st = d.store();
    assert_eq!(near(&st).len(), 2);
    st.rebuild_calendars(a).unwrap();
    assert_eq!(st.unsaved_events(a).unwrap().len(), 2);
    find(&st, "New");
    let (_, _e) = sync_google(&g, &st);
    g.faults(|f| f.outage = None);
    saved(&st).await;
    until("both", SOON, || near(&st).len() == 2).await;
    find(&st, "Old, renamed");
    same_as_fresh("rebuild", &st, "google", || google(&g.url)).await;
}

/// Microsoft lists times only inside a window. Going beyond it fetches more.
#[tokio::test(flavor = "multi_thread")]
async fn far_away_dates_arrive_when_wanted() {
    let m = start(Microsoft::new()).await;
    let far = today() + 1200.days();
    let r = json!({"pattern": {"type": "daily", "interval": 7}, "range": {"type": "noEnd", "startDate": today().to_string()}});
    m.elsewhere("POST", M, &[], json!({"subject": "Weekly", "recurrence": r, "start": m_time(today(), 9), "end": m_time(today(), 10)}));
    m.elsewhere("POST", M, &[], json!({"subject": "Far", "start": m_time(far, 9), "end": m_time(far, 10)}));
    let d = Dir::new("far");
    let st = d.store();
    let (a, _e) = sync_microsoft(&m, &st);
    ready(&st, a).await;
    assert_eq!(agenda(&st, far, 7).len(), 0);
    let ms = at(far, 0, 0).at(&TimeZone::UTC);
    assert!(!st.want_dates(ms, ms + 7 * DAY).unwrap());
    until("the far dates", SOON, || st.want_dates(ms, ms + 7 * DAY).unwrap()).await;
    assert_eq!(agenda(&st, far, 7).len(), 2);
}

// ---- Saving ----

/// CAL-2: every way a save can fail leaves the event visible, marked, complete and possible to save again.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_save_keeps_everything_and_says_why() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("cal2");
    let st = d.store();
    let ((a, x), (b, y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let mut n = 0;
    for (code, why, passes) in [
        (400, "invalid", false),
        (403, "forbidden", false),
        (413, "tooLarge", false),
        (429, "rateLimitExceeded", true),
        (500, "backendError", true),
        (503, "backendError", true),
    ] {
        for account in [a, b] {
            n += 1;
            g.faults(|f| f.refuse_saves = Some((code, why)));
            m.faults(|f| f.refuse_saves = Some((code, why)));
            let mut f = meeting(&format!("Event {n}"), today() + 1.days(), 8, 45);
            f.place = "Room 1".into();
            f.guests = vec![Guest { optional: true, ..guest("pat@example.org") }];
            f.reminders = Some(vec![5]);
            let id = st.new_event(main_calendar(&st, account), &f, Some(Notify::Everyone)).unwrap();
            assert_ne!(find(&st, &f.title).saved, Saved::Yes, "it shows at once, marked");
            let now = || st.unsaved_events(account).unwrap().into_iter().find(|u| u.id == id).unwrap();
            if passes {
                tokio::time::sleep(Duration::from_millis(150)).await;
                assert_eq!(now().notice, None, "it may still pass by itself");
            } else {
                until("the notice", SOON, || now().notice.is_some()).await;
                let Saved::NotSaved(n) = find(&st, &f.title).saved else { panic!("not marked") };
                assert!(!n.reason.is_empty() && !n.next_step.is_empty());
            }
            assert_eq!(now().fields, f, "nothing that was entered is lost");
            g.faults(|f| f.refuse_saves = None);
            m.faults(|f| f.refuse_saves = None);
            st.try_change_again(id).unwrap();
            x.check_now();
            y.check_now();
            saved(&st).await;
            let i = find(&st, &f.title);
            assert_eq!(
                (&i.saved, &i.fields.place, i.fields.guests[0].optional, &i.fields.reminders),
                (&Saved::Yes, &f.place, true, &f.reminders)
            );
        }
    }
    // An unreachable service and a withdrawn sign-in are named after a while, and then pass.
    g.faults(|f| f.revoked = true);
    until("the sign-in problem", SOON, || st.calendar_status(a).unwrap().problem.is_some()).await;
    st.new_event(main_calendar(&st, a), &meeting("Offline", today(), 8, 15), None).unwrap();
    assert!(matches!(find(&st, "Offline").saved, Saved::NotSaved(_)));
    g.faults(|f| f.revoked = false);
    x.check_now();
    saved(&st).await;
    assert_eq!(g.lock().live("me@example.com").len(), 7);
    assert_eq!(m.lock().live("cal=main").len(), 6);
}

/// CAL-3: when answers or requests get lost, exactly one event exists and guests are told once.
#[tokio::test(flavor = "multi_thread")]
async fn lost_answers_never_make_a_second_event() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("cal3");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    for lost in [true, false] {
        let lose = |f: &mut fake_calendar::Faults| if lost { f.lose_answers = 1 } else { f.lose_requests = 1 };
        for (account, title) in [(a, format!("Google {lost}")), (b, format!("Microsoft {lost}"))] {
            let step = |st: &Store| st.unsaved_events(account).unwrap().len();
            let mut f = meeting(&title, today() + 1.days(), 9, 30);
            f.guests = vec![guest("pat@example.org")];
            g.faults(lose);
            m.faults(lose);
            st.new_event(main_calendar(&st, account), &f, Some(Notify::Everyone)).unwrap();
            assert_eq!(step(&st), 1);
            saved(&st).await;
            g.faults(lose);
            m.faults(lose);
            let i = find(&st, &title);
            st.change_event(&i.at, Scope::One, &Fields { place: "Room 2".into(), ..i.fields }, Some(Notify::Everyone)).unwrap();
            saved(&st).await;
            g.faults(lose);
            m.faults(lose);
            let i = find(&st, &title);
            assert_eq!(i.fields.place, "Room 2");
            st.delete_event(&i.at, Scope::One, Some(Notify::Everyone)).unwrap();
            assert!(near(&st).is_empty(), "it disappears at once");
            saved(&st).await;
        }
    }
    for w in [g.writes(), m.writes()] {
        let good: Vec<_> = w.iter().filter(|w| w.status < 300).map(|w| w.method.clone()).collect();
        assert_eq!(good.len(), 6, "each of the six changes reached the service once: {w:#?}");
    }
    assert!(g.lock().live("me@example.com").is_empty() && m.lock().live("cal=main").is_empty());
}

/// A check for changes can list a new series before the answer to saving it arrives. Its times are
/// listed only once, so they have to stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_series_stays_when_it_is_listed_before_its_answer_arrives() {
    let m = start(Microsoft::new()).await;
    let d = Dir::new("series-first");
    let st = d.store();
    let (a, sync) = sync_microsoft(&m, &st);
    ready(&st, a).await;
    m.faults(|f| f.lose_answers = 1);
    let mut f = meeting("Weekly", today() + 1.days(), 9, 30);
    f.repeat = vec!["RRULE:FREQ=WEEKLY;COUNT=5".into()];
    st.new_event(main_calendar(&st, a), &f, None).unwrap();
    saved(&st).await;
    // Long enough for several checks, after which only the listed times count.
    tokio::time::sleep(Duration::from_millis(600)).await;
    agrees(&st, a, sync.provider()).await;
    let n = st.agenda(today(), today() + 40.days(), NY).unwrap().iter().filter(|i| i.fields.title == "Weekly").count();
    assert_eq!((n, m.lock().live("cal=main").len()), (5, 1));
}

/// A check that lists a new event before the answer to saving it arrives does not make it show twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_event_never_shows_twice() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("twice");
    let st = d.store();
    let ((a, x), (b, y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    for account in [a, b] {
        for (title, rule, times) in [("One", None, 1), ("Weekly", Some("RRULE:FREQ=WEEKLY;COUNT=5"), 5)] {
            g.faults(|f| f.lose_answers = 1);
            m.faults(|f| f.lose_answers = 1);
            let title = format!("{title} {account}");
            let mut f = meeting(&title, today() + 1.days(), 9, 30);
            f.repeat = rule.into_iter().map(str::to_string).collect();
            st.new_event(main_calendar(&st, account), &f, None).unwrap();
            let (t, mut listed) = (Instant::now(), false);
            loop {
                let waits = !st.unsaved_events(account).unwrap().is_empty();
                let n = st.agenda(today(), today() + 40.days(), NY).unwrap().iter().filter(|i| i.fields.title == title).count();
                assert_eq!(n, times, "{title}");
                listed |= waits && st.calendar_status(account).unwrap().events > 0;
                if !waits {
                    break;
                }
                assert!(t.elapsed() < SOON * SLOW);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(listed, "the check came first, or this tests nothing");
        }
    }
    drop((x, y));
}

/// The person goes on editing while it is unknown whether the first version arrived.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_after_a_lost_answer_is_saved_too() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("edit-lost");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    for account in [a, b] {
        g.faults(|f| f.lose_answers = 1);
        m.faults(|f| f.lose_answers = 1);
        let title = format!("Edited {account}");
        st.new_event(main_calendar(&st, account), &meeting(&title, today(), 9, 30), None).unwrap();
        until("the service to have it", SOON, || !g.writes().is_empty() && account == a || !m.writes().is_empty()).await;
        let i = find(&st, &title);
        st.change_event(&i.at, Scope::One, &Fields { place: "Later".into(), ..i.fields }, None).unwrap();
        saved(&st).await;
        assert_eq!(find(&st, &title).fields.place, "Later");
    }
    assert_eq!(g.lock().live("me@example.com")[0]["location"], "Later");
    let l = m.lock().live("cal=main");
    assert_eq!((l.len(), l[0]["location"]["displayName"].as_str()), (1, Some("Later")));
}

/// CAL-3 with everything going wrong at random.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_connection_loses_and_repeats_nothing() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("chaos");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    g.faults(|f| f.chaos = 50);
    m.faults(|f| f.chaos = 50);
    for i in 0..40i64 {
        for account in [a, b] {
            let f = meeting(&format!("E{account}-{i}"), today() + (i % 9).days(), 9, 30);
            st.new_event(main_calendar(&st, account), &f, None).unwrap();
        }
    }
    for i in near(&st).into_iter().filter(|i| i.fields.title.ends_with('3')) {
        st.change_event(&i.at, Scope::One, &Fields { place: "Moved".into(), ..i.fields }, None).unwrap();
    }
    saved(&st).await;
    let titles = |l: Vec<Value>, k: &str| {
        let mut l: Vec<_> = l.iter().map(|v| v[k].as_str().unwrap().to_string()).collect();
        l.sort();
        l
    };
    let want = |a: i64| {
        let mut l: Vec<_> = (0..40).map(|i| format!("E{a}-{i}")).collect();
        l.sort();
        l
    };
    assert_eq!(titles(g.lock().live("me@example.com").into_iter().cloned().collect(), "summary"), want(a));
    assert_eq!(titles(m.lock().live("cal=main"), "subject"), want(b));
    until("a calm view", SOON, || near(&st).iter().filter(|i| i.fields.place == "Moved" && i.saved == Saved::Yes).count() == 8).await;
    assert_eq!(near(&st).len(), 80);
}

/// CAL-4: the choice about guests is asked for every kind of change, and reaches the service as made.
#[tokio::test(flavor = "multi_thread")]
async fn guests_are_told_only_as_the_person_chose() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("cal4");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let (cg, cm) = (main_calendar(&st, a), main_calendar(&st, b));
    let day = today() + 1.days();
    let asks = |r: Result<(), SaveError>| assert!(matches!(r, Err(SaveError::AskAboutGuests)), "{r:?}");
    for (n, sent) in [(Notify::Everyone, "all"), (Notify::Nobody, "none")] {
        let mut f = meeting("Meeting", day, 9, 30);
        f.guests = vec![guest("pat@example.org")];
        f.repeat = vec!["RRULE:FREQ=DAILY;COUNT=5".into()];
        asks(st.new_event(cg, &f, None).map(drop));
        st.new_event(cg, &f, Some(n)).unwrap();
        saved(&st).await;
        let changes: [&dyn Fn(&mut Fields); 5] = [
            &|f| f.title = "Meeting!".into(),
            &|f| f.place = "Here".into(),
            &|f| f.guests.push(guest("kim@example.org")),
            &|f| f.guests.retain(|g| g.email.starts_with("kim")),
            &|f| f.end = at(f.start.wall().date(), 11, 0),
        ];
        for c in changes {
            for (n_th, scope) in [(0, Scope::One), (1, Scope::All)] {
                let i = near(&st).into_iter().nth(n_th).unwrap();
                let mut f = i.fields.clone();
                c(&mut f);
                if inwatch_core::calendar::Field::ALL.iter().all(|x| x.same(&f, &i.fields)) {
                    continue;
                }
                asks(st.change_event(&i.at, scope, &f, None));
                st.change_event(&i.at, scope, &f, Some(n)).unwrap();
                saved(&st).await;
            }
        }
        let i = near(&st).into_iter().nth(1).unwrap();
        asks(st.delete_event(&i.at, Scope::One, None));
        st.delete_event(&i.at, Scope::One, Some(n)).unwrap();
        st.delete_event(&near(&st)[0].at, Scope::All, Some(n)).unwrap();
        saved(&st).await;
        let w = g.writes();
        assert!(w.len() > 8 && w.iter().all(|w| w.query.get("sendUpdates").map(String::as_str) == Some(sent)), "{w:#?}");
        g.lock().clear_writes();
    }
    // Only this person's own settings change, so nobody else is concerned.
    let mut f = meeting("Mine", day, 9, 30);
    f.guests = vec![guest("pat@example.org")];
    st.new_event(cg, &f, Some(Notify::Everyone)).unwrap();
    saved(&st).await;
    let i = find(&st, "Mine");
    st.change_event(&i.at, Scope::One, &Fields { reminders: Some(vec![30]), ..i.fields.clone() }, None).unwrap();
    saved(&st).await;
    assert_eq!(g.writes().last().unwrap().query["sendUpdates"], "none");
    // Microsoft cannot keep quiet, so InWatch must not pretend.
    let e = st.new_event(cm, &f, Some(Notify::Nobody));
    assert!(matches!(&e, Err(SaveError::Correct(t)) if t.contains("always")), "{e:?}");
    assert!(st.calendars().unwrap().iter().find(|c| c.id == cm).unwrap().always_tells);
    st.new_event(cm, &f, Some(Notify::Everyone)).unwrap();
    saved(&st).await;
}

/// Changing one time of a series, this and all later ones, or all: the screen is right at once, stays
/// right while the change is saved, and agrees with a fresh copy afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn series_can_be_changed_in_every_way() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    m.faults(|f| f.leave_out_series = true);
    let d = Dir::new("series");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    // Starts before a clock change and goes on after it, wherever the test runs in the year.
    let first = today() - 30.days();
    for account in [a, b] {
        let c = main_calendar(&st, account);
        let title = format!("S{account}");
        let mut f = meeting(&title, first, 9, 30);
        f.repeat = vec!["RRULE:FREQ=DAILY;INTERVAL=7;COUNT=20".into()];
        st.new_event(c, &f, None).unwrap();
        let of = |st: &Store| near(st).into_iter().filter(|i| i.fields.title.starts_with(&title)).collect::<Vec<_>>();
        let hours = |l: &[Item]| {
            let z = TimeZone::get(NY).unwrap();
            l.iter().map(|i| inwatch_core::calendar::time::wall(i.starts, &z).hour()).collect::<Vec<_>>()
        };
        // Checks what shows right away, and that saving changes nothing about it.
        let check = async |want: Vec<i8>, what: &str| {
            assert_eq!(hours(&of(&st)), want, "{title}: {what}, at once");
            let t = Instant::now();
            while !st.unsaved_events(account).unwrap().is_empty() || t.elapsed() < Duration::from_millis(300) {
                assert_eq!(hours(&of(&st)), want, "{what}, while saving: {:?}", st.unsaved_events(account).unwrap());
                assert!(t.elapsed() < SOON * SLOW, "{what}: {:?}", st.unsaved_events(account).unwrap());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let to = |i: &Item, h: i8| {
            let d = i.fields.start.wall().date();
            Fields { start: at(d, h, 0), end: at(d, h, 30), ..i.fields.clone() }
        };
        let mut want = vec![9; 20];
        check(want.clone(), "new").await;
        let l = of(&st);
        st.change_event(&l[4].at, Scope::One, &to(&l[4], 13), None).unwrap();
        want[4] = 13;
        check(want.clone(), "one moved").await;
        let l = of(&st);
        st.delete_event(&l[6].at, Scope::One, None).unwrap();
        want.remove(6);
        check(want.clone(), "one removed").await;
        let l = of(&st);
        st.change_event(&l[4].at, Scope::One, &Fields { place: "There".into(), ..l[4].fields.clone() }, None).unwrap();
        check(want.clone(), "one changed again").await;
        assert_eq!(of(&st)[4].fields.place, "There");
        let l = of(&st);
        st.change_event(&l[12].at, Scope::Following, &to(&l[12], 15), None).unwrap();
        want[12..].fill(15);
        check(want.clone(), "later ones moved").await;
        let l = of(&st);
        st.change_event(&l[15].at, Scope::All, &Fields { title: format!("{title} later"), ..l[15].fields.clone() }, None).unwrap();
        check(want.clone(), "all renamed").await;
        assert_eq!(of(&st).iter().filter(|i| i.fields.title.ends_with("later")).count(), 7);
        let l = of(&st);
        st.delete_event(&l[17].at, Scope::Following, None).unwrap();
        want.truncate(17);
        check(want.clone(), "the end removed").await;
        let l = of(&st);
        st.change_event(&l[1].at, Scope::All, &to(&l[1], 7), None).unwrap();
        // Everything in the first series moves, exceptions included, and removed times come back.
        let mut want = vec![7; 13];
        want.extend([15; 5]);
        check(want.clone(), "all moved").await;
        let l = of(&st);
        st.delete_event(&l[0].at, Scope::All, None).unwrap();
        check(vec![15; 5], "all of the first removed").await;
    }
    same_as_fresh("series-g", &only(&st, a), "google", || google(&g.url)).await;
    same_as_fresh("series-m", &only(&st, b), "microsoft", || microsoft(&m.url)).await;
}

/// Two people changing one event: different parts are joined, the same part is the person's choice.
#[tokio::test(flavor = "multi_thread")]
async fn changes_on_both_sides_are_joined_or_asked_about() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let day = today() + 1.days();
    let d = Dir::new("both");
    let st = d.store();
    let ((a, mut x), (b, mut y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    for account in [a, b] {
        for title in ["Join", "Mine", "Theirs", "Gone"] {
            st.new_event(main_calendar(&st, account), &meeting(title, day, 9, 30), None).unwrap();
        }
    }
    saved(&st).await;
    drop((x, y)); // The person is offline while the other change happens.
    let list = |a: i64| near(&st).into_iter().filter(move |i| i.account == a).collect::<Vec<_>>();
    for i in near(&st) {
        let mut f = i.fields.clone();
        f.place = "My room".into();
        st.change_event(&i.at, Scope::One, &f, None).unwrap();
    }
    let ids = |l: Vec<Value>, k: &str| {
        l.iter().map(|v| (v[k].as_str().unwrap().to_string(), v["id"].as_str().unwrap().to_string())).collect::<Vec<_>>()
    };
    let l = ids(g.lock().live("me@example.com").into_iter().cloned().collect::<Vec<_>>(), "summary");
    for (title, id) in l {
        let path = format!("{G}/{id}");
        match title.as_str() {
            "Join" => g.elsewhere("PATCH", &path, &[], json!({"start": g_time(day, 16), "end": g_time(day, 17)})),
            "Gone" => g.elsewhere("DELETE", &path, &[], Value::Null),
            _ => g.elsewhere("PATCH", &path, &[], json!({"location": "Their room"})),
        };
    }
    let l = ids(m.lock().live("cal=main"), "subject");
    for (title, id) in l {
        match title.as_str() {
            "Join" => m.change(&id, json!({"start": m_time(day, 16), "end": m_time(day, 17)})),
            "Gone" => m.remove(&id),
            _ => m.change(&id, json!({"location": {"displayName": "Their room"}})),
        };
    }
    x = CalendarEngine::start(st.clone(), a, google(&g.url), quick());
    y = CalendarEngine::start(st.clone(), b, microsoft(&m.url), quick());
    for account in [a, b] {
        until("three questions", SOON, || {
            let l = st.unsaved_events(account).unwrap();
            l.len() == 3 && l.iter().all(|u| u.notice.is_some())
        })
        .await;
        let i = list(account).into_iter().find(|i| i.fields.title == "Join").unwrap();
        assert_eq!((i.fields.place.as_str(), &i.fields.start), ("My room", &at(day, 16, 0)));
        for u in st.unsaved_events(account).unwrap() {
            assert_eq!(u.fields.place, "My room", "the person's version stays visible until they choose");
            match u.fields.title.as_str() {
                "Mine" => {
                    assert_eq!(u.theirs.unwrap().place, "Their room");
                    st.keep_mine(u.id).unwrap();
                }
                "Theirs" => assert!(st.discard_change(u.id).unwrap()),
                _ => {
                    assert!(u.only_as_new);
                    st.save_as_new(u.id).unwrap();
                }
            }
        }
    }
    saved(&st).await;
    for account in [a, b] {
        let w = [("Join", "My room"), ("Mine", "My room"), ("Theirs", "Their room"), ("Gone", "My room")];
        let want: BTreeSet<_> = w.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let now = || list(account).into_iter().map(|i| (i.fields.title, i.fields.place)).collect::<BTreeSet<_>>();
        let t = Instant::now();
        while now() != want && t.elapsed() < SOON * SLOW {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(now(), want, "account {account}: {:?}", st.calendar_status(account).unwrap());
    }
    drop((x, y));
}

/// Conflicts look across every account. The same meeting on two calendars is not a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn conflicts_are_found_across_accounts() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    g.lock().add_calendar("colleague@example.com", "reader", NY);
    let day = today() + 1.days();
    let ev = |s: &str, h: i8, x: Value| {
        let mut v = json!({"summary": s, "subject": s, "start": g_time(day, h), "end": g_time(day, h + 1), "location": Value::Null});
        v.as_object_mut().unwrap().extend(x.as_object().unwrap().clone());
        v
    };
    g.elsewhere("POST", G, &[], ev("A", 9, json!({})));
    g.elsewhere("POST", G, &[], ev("Free", 9, json!({"transparency": "transparent"})));
    g.elsewhere("POST", G, &[], ev("Shared", 12, json!({"iCalUID": "same-meeting"})));
    g.elsewhere("POST", G, &[], ev("Next", 10, json!({})));
    m.elsewhere("POST", M, &[], json!({"subject": "B", "start": m_time(day, 9), "end": m_time(day, 10)}));
    m.elsewhere("POST", M, &[], json!({"subject": "Shared", "iCalUId": "same-meeting", "start": m_time(day, 12), "end": m_time(day, 13)}));
    g.lock().put_on("colleague@example.com", "theirs", ev("Colleague", 9, json!({})));
    let d = Dir::new("conflicts");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let l = near(&st);
    let titles = |f: &dyn Fn(&Item) -> bool| l.iter().filter(|i| f(i)).map(|i| i.fields.title.as_str()).collect::<BTreeSet<_>>();
    assert_eq!(titles(&|i| i.conflict), BTreeSet::from(["A", "B"]));
    assert_eq!(titles(&|i| i.also_elsewhere), BTreeSet::from(["Shared"]));
    let with = st.conflicts(&find(&st, "A"), NY).unwrap();
    assert_eq!((with.len(), with[0].fields.title.as_str(), with[0].account), (1, "B", b));
    let colleague = find(&st, "Colleague");
    assert!(!colleague.can_edit && st.change_event(&colleague.at, Scope::One, &meeting("X", day, 9, 30), None).is_err());
}

/// Whole days keep their date in every zone, and other zones see times at their own clock.
#[tokio::test(flavor = "multi_thread")]
async fn whole_days_and_other_zones() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("zones");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let day = today() + 2.days();
    for account in [a, b] {
        let c = main_calendar(&st, account);
        let mut f = Fields::new("Trip", When::Day(day), When::Day(day + 2.days()));
        f.busy = Busy::Away;
        f.repeat = vec!["RRULE:FREQ=WEEKLY;COUNT=2".into()];
        st.new_event(c, &f, None).unwrap();
        let berlin = |h| When::local(day.at(h, 0, 0, 0), "Europe/Berlin");
        st.new_event(c, &Fields::new("Berlin", berlin(15), berlin(16)), None).unwrap();
    }
    saved(&st).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    for zone in [NY, "Asia/Kolkata", "Pacific/Auckland", "America/Los_Angeles"] {
        let l = st.agenda(day, day + 1.days(), zone).unwrap();
        let trips: Vec<_> = l.iter().filter(|i| i.fields.title == "Trip").collect();
        assert_eq!(trips.len(), 2, "{zone}: {l:#?}");
        assert!(trips.iter().all(|i| i.days == Some((day, day + 2.days()))));
        assert!(st.agenda(day - 1.days(), day, zone).unwrap().iter().all(|i| i.fields.title != "Trip"), "{zone}");
    }
    for i in near(&st).iter().filter(|i| i.fields.title == "Berlin") {
        assert_eq!(i.fields.start.wall().hour(), 15);
        assert!(matches!(&i.fields.start, When::Time { zone, .. } if zone == "Europe/Berlin"));
    }
    same_as_fresh("zones", &only(&st, b), "microsoft", || microsoft(&m.url)).await;
    agrees(&st, b, &microsoft(&m.url)).await;
    agrees(&only(&st, a), a, &google(&g.url)).await;
}

/// Random changes by the person and by others, on a bad connection. In the end this computer, the
/// service and a fresh copy agree, and nothing was lost.
#[tokio::test(flavor = "multi_thread")]
async fn random_changes_end_in_agreement() {
    // More can be tried with SEEDS=<first>-<last>.
    let seeds = std::env::var("SEEDS").ok();
    let (first, last) = seeds.as_ref().and_then(|s| s.split_once('-')).map_or((1, 6), |(a, b)| (a.parse().unwrap(), b.parse().unwrap()));
    for seed in first..=last {
        let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
        g.faults(|f| (f.chaos, f.page) = (20, 5));
        m.faults(|f| (f.chaos, f.page, f.leave_out_series) = (20, 5, seed % 2 == 0));
        let d = Dir::new(&format!("random{seed}"));
        let st = d.store();
        let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
        until("calendars", SOON, || st.calendars().unwrap().len() == 2).await;
        let mut r: u64 = seed;
        let mut next = |n: u64| {
            r = r.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (r >> 33) % n
        };
        for step in 0..60 {
            let items = near(&st);
            let account = if next(2) == 0 { a } else { b };
            let scope = [Scope::One, Scope::Following, Scope::All][next(3) as usize];
            let pick = (!items.is_empty()).then(|| items[next(items.len() as u64) as usize].clone());
            let day = today() + (next(30) as i64).days();
            let done = match (next(6), pick) {
                (0 | 1, _) | (_, None) => {
                    let mut f = meeting(&format!("R{step}"), day, 8 + next(8) as i8, 30);
                    if next(2) == 0 {
                        f.repeat = vec![
                            ["RRULE:FREQ=DAILY;COUNT=6", "RRULE:FREQ=WEEKLY", "RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=5"][next(3) as usize]
                                .into(),
                        ];
                    }
                    st.new_event(main_calendar(&st, account), &f, None).map(drop)
                }
                (2, Some(i)) => {
                    let to = i.fields.start.wall().date() + (next(3) as i64).days();
                    let h = 8 + next(8) as i8;
                    st.change_event(&i.at, scope, &Fields { start: at(to, h, 0), end: at(to, h, 45), ..i.fields }, None)
                }
                (3, Some(i)) => st.change_event(&i.at, scope, &Fields { place: format!("P{step}"), ..i.fields }, None),
                (4, Some(i)) => st.delete_event(&i.at, scope, None),
                (_, Some(_)) => {
                    let l: Vec<String> = g.lock().live("me@example.com").iter().map(|v| v["id"].as_str().unwrap().to_string()).collect();
                    if !l.is_empty() {
                        let id = &l[next(l.len() as u64) as usize];
                        g.elsewhere("PATCH", &format!("{G}/{id}"), &[], json!({"summary": format!("Else{step}")}));
                    }
                    // A server that leaves series out says nothing about a new title, so nobody could know.
                    let mut l = m.lock().live("cal=main");
                    l.retain(|v| seed % 2 == 1 || v["type"] != "seriesMaster");
                    if !l.is_empty() {
                        let id = l[next(l.len() as u64) as usize]["id"].as_str().unwrap().to_string();
                        m.change(&id, json!({"subject": format!("Else{step}")}));
                    }
                    Ok(())
                }
            };
            // Asking for something impossible is fine, as long as it is said.
            assert!(matches!(done, Ok(()) | Err(SaveError::Correct(_))), "{done:?}");
            tokio::time::sleep(Duration::from_millis(next(40))).await;
        }
        // Answer every question in the person's favor.
        let t = Instant::now();
        loop {
            let l: Vec<_> = [a, b].iter().flat_map(|a| st.unsaved_events(*a).unwrap()).collect();
            if l.is_empty() {
                break;
            }
            assert!(t.elapsed() < SOON * SLOW, "seed {seed}: {l:#?}");
            for u in l.iter().filter(|u| u.notice.is_some()) {
                if u.theirs.is_some() {
                    st.keep_mine(u.id).unwrap();
                } else {
                    st.discard_change(u.id).unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        same_as_fresh(&format!("random-g{seed}"), &only(&st, a), "google", || google(&g.url)).await;
        same_as_fresh(&format!("random-m{seed}"), &only(&st, b), "microsoft", || microsoft(&m.url)).await;
        agrees(&only(&st, a), a, &google(&g.url)).await;
        agrees(&only(&st, b), b, &microsoft(&m.url)).await;
    }
}

/// The comparison that runs on real calendars finds every kind of difference, says nothing about the
/// events, and never writes.
#[tokio::test(flavor = "multi_thread")]
async fn the_comparison_finds_differences_and_only_reads() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let day = today() + 3.days();
    let rule = json!({"pattern": {"type": "daily", "interval": 1}, "range": {"type": "noEnd", "startDate": day.to_string()}});
    let make = |t: &str, h: i8| {
        let (s, e) = (g_time(day, h), g_time(day, h + 1));
        let a = g.elsewhere("POST", G, &[], json!({"summary": format!("Secret {t}"), "start": s, "end": e}));
        let (s, e) = (m_time(day, h), m_time(day, h + 1));
        let b = m.elsewhere("POST", M, &[], json!({"subject": format!("Secret {t}"), "start": s, "end": e}));
        (a["id"].as_str().unwrap().to_string(), b["id"].as_str().unwrap().to_string())
    };
    let ids = [make("moved", 9), make("renamed", 11), make("gone", 13)];
    g.elsewhere(
        "POST",
        G,
        &[],
        json!({"summary": "Secret days", "recurrence": ["RRULE:FREQ=DAILY"], "start": {"date": day.to_string()},
            "end": {"date": (day + 1.days()).to_string()}}),
    );
    m.elsewhere("POST", M, &[], json!({"subject": "Secret series", "recurrence": rule, "start": m_time(day, 16), "end": m_time(day, 17)}));
    let d = Dir::new("compare");
    let st = d.store();
    let a = st.add_account("google", fake_calendar::google::ME).unwrap();
    let b = st.add_account("microsoft", fake_calendar::microsoft::ME).unwrap();
    let engines = (
        CalendarEngine::start(st.clone(), a, ReadOnly(google(&g.url)), quick()),
        CalendarEngine::start(st.clone(), b, ReadOnly(microsoft(&m.url)), quick()),
    );
    ready(&st, a).await;
    ready(&st, b).await;
    let (x, y) = (agrees(&st, a, engines.0.provider()).await, agrees(&st, b, engines.1.provider()).await);
    assert!(x.shown > 700 && x.repeating == x.shown - 3, "{x:?}");
    assert!(y.shown > 700 && y.rules == 1 && y.rule_times == y.repeating, "{y:?}");

    // A change made here is refused before it reaches the service.
    let before = (g.writes().len(), m.writes().len());
    for account in [a, b] {
        st.new_event(main_calendar(&st, account), &meeting("Mine", day, 18, 30), None).unwrap();
    }
    until("the refusals", SOON, || [a, b].iter().all(|a| st.unsaved_events(*a).unwrap().iter().all(|u| u.notice.is_some()))).await;
    assert_eq!((g.writes().len(), m.writes().len()), before);
    for u in [a, b].iter().flat_map(|a| st.unsaved_events(*a).unwrap()).collect::<Vec<_>>() {
        st.discard_change(u.id).unwrap();
    }

    // From here on the copy no longer follows, so every change on the service is a difference.
    drop(engines);
    let [moved, renamed, gone] = &ids;
    g.elsewhere("PATCH", &format!("{G}/{}", moved.0), &[], json!({"start": g_time(day, 10), "end": g_time(day, 11)}));
    m.change(&moved.1, json!({"start": m_time(day, 10), "end": m_time(day, 11)}));
    g.elsewhere("PATCH", &format!("{G}/{}", renamed.0), &[], json!({"summary": "Secret new", "transparency": "transparent"}));
    m.change(&renamed.1, json!({"subject": "Secret new", "showAs": "free"}));
    g.elsewhere("DELETE", &format!("{G}/{}", gone.0), &[], Value::Null);
    m.remove(&gone.1);
    make("extra", 20);
    for r in [compared(&st, a, &google(&g.url)).await, compared(&st, b, &microsoft(&m.url)).await] {
        let what: BTreeSet<_> = r.differences.iter().map(|d| d.what.as_str()).collect();
        let all = ["missing here", "only here", "time, start off by -60 min and end by -60 min", "title, free or busy"];
        assert_eq!(what, all.into());
        assert!(!format!("{r:?}").contains("Secret"));
    }
}

/// Moved and removed times stay as they are when only the later times change, although Microsoft forgets
/// them. An answer that gets lost, or a restart, changes nothing about that.
#[tokio::test(flavor = "multi_thread")]
async fn single_changes_survive_a_change_to_later_times() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("survive");
    let st = d.store();
    let ((a, x), (b, y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let day = today() + 1.days();
    for account in [a, b] {
        let weekly = Fields { repeat: vec!["RRULE:FREQ=WEEKLY;COUNT=12".into()], ..meeting("Weekly", day, 9, 30) };
        st.new_event(main_calendar(&st, account), &weekly, None).unwrap();
    }
    saved(&st).await;
    let nth = |account: i64, n: i64| {
        let on = day + (7 * n).days();
        let l = agenda(&st, on, 1).into_iter().find(|i| i.account == account && i.repeats);
        l.unwrap_or_else(|| panic!("time {n} is missing"))
    };
    for account in [a, b] {
        for (n, h) in [(1, 14), (8, 15)] {
            let i = nth(account, n);
            let to = day + (7 * n).days();
            st.change_event(&i.at, Scope::One, &Fields { start: at(to, h, 0), end: at(to, h, 30), ..i.fields }, None).unwrap();
        }
        for n in [2, 7] {
            st.delete_event(&nth(account, n).at, Scope::One, None).unwrap();
        }
        let i = nth(account, 3);
        st.change_event(&i.at, Scope::One, &Fields { title: "Special".into(), ..i.fields }, None).unwrap();
    }
    saved(&st).await;
    // With and without the engines running, and with answers that get lost.
    drop((x, y));
    for account in [a, b] {
        let i = nth(account, 5);
        st.change_event(&i.at, Scope::Following, &Fields { place: "Room 9".into(), ..i.fields }, None).unwrap();
        st.delete_event(&nth(account, 10).at, Scope::Following, None).unwrap_err(); // The later series is not saved yet.
    }
    let expected = |account: i64| -> Vec<(String, i64, String)> {
        let all = near(&st).into_iter().chain(agenda(&st, today() + 160.days(), 60));
        all.filter(|i| i.account == account).map(|i| (i.fields.title, i.starts, i.fields.place)).collect()
    };
    let want: Vec<_> = (0..12)
        .filter(|n| ![2, 7].contains(n))
        .map(|n| {
            let h = [(1, 14), (8, 15)].iter().find(|x| x.0 == n).map_or(9, |x| x.1);
            let title = if n == 3 { "Special" } else { "Weekly" };
            (title.to_string(), at(day + (7 * n).days(), h, 0).at(&TimeZone::UTC), if n < 5 { "" } else { "Room 9" }.to_string())
        })
        .collect();
    assert_eq!(expected(a), want, "Google, before saving");
    assert_eq!(expected(b), want, "Microsoft, before saving");
    g.faults(|f| f.lose_answers = 2);
    m.faults(|f| (f.lose_answers, f.late_times) = (2, 2));
    let (x, y) =
        (CalendarEngine::start(st.clone(), a, google(&g.url), quick()), CalendarEngine::start(st.clone(), b, microsoft(&m.url), quick()));
    saved(&st).await;
    agrees(&only(&st, a), a, x.provider()).await;
    assert_eq!(expected(a), want, "Google");
    agrees(&only(&st, b), b, y.provider()).await;
    assert_eq!(expected(b), want, "Microsoft");

    // Ending the series sooner keeps them as well.
    st.delete_event(&nth(b, 4).at, Scope::Following, None).unwrap();
    saved(&st).await;
    agrees(&st, b, y.provider()).await;
    let first: Vec<_> = want.iter().filter(|w| w.1 < at(day + 28.days(), 0, 0).at(&TimeZone::UTC) || w.2 == "Room 9").cloned().collect();
    assert_eq!(expected(b), first);
}

/// Microsoft leaves out which time of a series a moved time is, unless asked for it by name.
#[tokio::test(flavor = "multi_thread")]
async fn a_time_moved_elsewhere_keeps_its_place_in_the_series() {
    let m = start(Microsoft::new()).await;
    let d = Dir::new("place");
    let st = d.store();
    let (b, x) = sync_microsoft(&m, &st);
    ready(&st, b).await;
    let day = today() + 1.days();
    let weekly = Fields { repeat: vec!["RRULE:FREQ=WEEKLY;COUNT=6".into()], ..meeting("Weekly", day, 9, 30) };
    st.new_event(main_calendar(&st, b), &weekly, None).unwrap();
    saved(&st).await;
    let one = |on: Date| agenda(&st, on, 1).into_iter().find(|i| i.repeats).unwrap();
    let third = one(day + 14.days());
    let id = m.lock().live("cal=main").iter().find(|v| v["subject"] == "Weekly").unwrap()["id"].as_str().unwrap().to_string();
    let to = day + 18.days();
    let moved = m.change(&format!("{id}.{}", day + 14.days()), json!({"start": m_time(to, 12), "end": m_time(to, 13)}));
    assert!(moved["originalStart"].is_null());
    until("the move", SOON, || agenda(&st, to, 1).iter().any(|i| i.repeats)).await;
    assert_eq!(one(to).at.original, third.at.original);

    // It is found by its first start, although it is in the list of another day.
    let t = Target { remote_id: "cal=main".into(), zone: "America/New_York".into() };
    let found = x.provider().instance(&t, &id, &at(day + 14.days(), 9, 0)).await.unwrap();
    assert_eq!(
        (found.fields.start.at(&TimeZone::UTC), found.original),
        (at(to, 12, 0).at(&TimeZone::UTC), Some(at(day + 14.days(), 9, 0)))
    );
    // "This and later times" begins where the time belongs, and leaves the earlier ones alone.
    let i = one(to);
    st.change_event(&i.at, Scope::Following, &Fields { place: "Room 9".into(), ..i.fields }, None).unwrap();
    saved(&st).await;
    agrees(&st, b, x.provider()).await;
    let places: Vec<_> = agenda(&st, day, 40).into_iter().filter(|i| i.repeats).map(|i| i.fields.place).collect();
    assert_eq!(places, ["", "", "Room 9", "Room 9", "Room 9", "Room 9"]);
}

/// The app shows a new event right after it was added. A repeating one is then its first time.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_series_stays_open_while_it_is_saved() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("open");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let day = today() + 1.days();
    let new = |account: i64, title: &str, repeat: Vec<String>| {
        let id = st.new_event(main_calendar(&st, account), &Fields { repeat, ..meeting(title, day, 9, 30) }, None).unwrap();
        EventRef { change: Some(id), ..EventRef::default() }
    };
    let daily = || vec!["RRULE:FREQ=DAILY;COUNT=5".to_string()];
    let made = [new(a, "Series", daily()), new(b, "Series", daily())];
    let once = [new(a, "Once", vec![]), new(b, "Once", vec![])];
    let first = |r: &EventRef| st.item(r, "UTC").unwrap().map(|i| i.fields.start);
    let nine = Some(at(day, 9, 0));
    for r in made.iter().chain(&once) {
        assert_eq!(first(r), nine, "before it is saved");
    }
    saved(&st).await;
    for r in made.iter().chain(&once) {
        assert_eq!(first(r), nine, "after it is saved");
    }
    // One that the person makes repeat later stays open too.
    for r in &once {
        let i = st.item(r, "UTC").unwrap().unwrap();
        st.change_event(&i.at, Scope::One, &Fields { repeat: daily(), ..i.fields }, None).unwrap();
        assert_eq!(first(r), nine, "while it becomes a series");
    }
    saved(&st).await;
    for r in &once {
        assert_eq!(first(r), nine, "as a series");
    }
}

/// Rules of the real services that are easy to miss. Each refusal says what is wrong, in words.
#[tokio::test(flavor = "multi_thread")]
async fn refusals_of_the_real_services_are_explained() {
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let d = Dir::new("rules");
    let st = d.store();
    let ((a, _x), (b, _y)) = (sync_google(&g, &st), sync_microsoft(&m, &st));
    ready(&st, a).await;
    ready(&st, b).await;
    let day = today() + 1.days();
    for account in [a, b] {
        let daily = Fields { repeat: vec!["RRULE:FREQ=DAILY;COUNT=5".into()], ..meeting("Daily", day, 9, 30) };
        st.new_event(main_calendar(&st, account), &daily, None).unwrap();
    }
    saved(&st).await;
    let second = |account: i64| agenda(&st, day + 1.days(), 1).into_iter().find(|i| i.account == account).unwrap();
    let why = |account: i64| {
        let l = st.unsaved_events(account).unwrap();
        l.iter().find_map(|u| Some((u.id, u.notice.as_ref()?.reason.clone())))
    };

    // Microsoft keeps the times of a series on days of their own.
    let i = second(b);
    let to = day + 2.days();
    st.change_event(&i.at, Scope::One, &Fields { start: at(to, 12, 0), end: at(to, 13, 0), ..i.fields }, None).unwrap();
    until("Microsoft's refusal", SOON, || why(b).is_some()).await;
    let (id, reason) = why(b).unwrap();
    assert!(reason.contains("the day of the time before or after it"), "{reason}");
    st.discard_change(id).unwrap();

    // Google may keep the old rule and still say that all is well.
    g.faults(|f| f.keep_rules = true);
    let i = second(a);
    st.change_event(&i.at, Scope::All, &Fields { repeat: vec!["RRULE:FREQ=DAILY;COUNT=9".into()], ..i.fields }, None).unwrap();
    until("the unchanged rule", SOON, || why(a).is_some()).await;
    let (id, reason) = why(a).unwrap();
    assert!(reason.contains("Google kept the old way of repeating"), "{reason}");
    st.discard_change(id).unwrap();

    // An organizer who wants no answers does not keep the person from answering.
    m.lock().invite(
        "cal=main",
        "quiet",
        json!({"subject": "Quiet", "start": m_time(day, 15), "end": m_time(day, 16), "responseRequested": false}),
    );
    until("the invitation", SOON, || near(&st).iter().any(|i| i.fields.title == "Quiet")).await;
    st.answer_invitation(&find(&st, "Quiet").at, Scope::One, Answer::Accepted, "", true).unwrap();
    saved(&st).await;
    assert_eq!(find(&st, "Quiet").my_answer, Some(Answer::Accepted));
}

/// The test that saves to real calendars goes through here, removes everything it made, even after an
/// interruption, and cannot touch anything else.
#[tokio::test(flavor = "multi_thread")]
async fn the_saving_test_touches_only_its_own_events() {
    async fn all<P: Listed>(name: &str, p: impl Fn() -> P, live: impl Fn() -> Vec<String>) {
        let before = live();
        let d = Dir::new(&format!("trial-{name}"));
        let st = d.store();
        let a = st.add_account(name, "me@example.com").unwrap();
        let e = CalendarEngine::start(st.clone(), a, OwnOnly::new(p()).await.unwrap(), quick());
        ready(&st, a).await;
        // Stopped in the middle, as if the computer had been switched off.
        let _ = tokio::time::timeout(Duration::from_millis(1500), trial::run(&st, &e, a, hurry())).await;
        let r = trial::run(&st, &e, a, hurry()).await.unwrap();
        for s in &r.steps {
            println!("{name}: {} in {:?} {:#?}", s.what, s.saved, s.surprises);
        }
        assert_eq!((r.stopped.as_deref(), r.left_over, r.steps.len()), (None, Some(0), 21));
        assert!(r.steps.iter().all(|s| s.surprises.is_empty()));
        assert_eq!(live(), before);

        // The person's own event is safe from this test, and so is everybody with guests or sooner.
        let i = find(&st, "Own");
        st.delete_event(&i.at, Scope::One, None).unwrap();
        st.new_event(main_calendar(&st, a), &meeting("InWatch test soon", today(), 9, 30), None).unwrap();
        let mut f = meeting("InWatch test guests", today() + 650.days(), 9, 30);
        f.guests = vec![guest("ann@example.com")];
        st.new_event(main_calendar(&st, a), &f, Some(Notify::Everyone)).unwrap();
        until("three refusals", SOON, || st.unsaved_events(a).unwrap().iter().filter(|u| u.notice.is_some()).count() == 3).await;
        assert_eq!(live(), before);
    }
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let day = today() + 1.days();
    g.elsewhere("POST", G, &[], json!({"summary": "Own", "start": g_time(day, 9), "end": g_time(day, 10)}));
    m.elsewhere("POST", M, &[], json!({"subject": "Own", "start": m_time(day, 9), "end": m_time(day, 10)}));
    let gl = || g.lock().live("me@example.com").iter().map(|v| v.to_string()).collect();
    let ml = || m.lock().live("cal=main").iter().map(|v| v.to_string()).collect();
    tokio::join!(all("google", || google(&g.url), gl), all("microsoft", || microsoft(&m.url), ml));
}

/// Broken connections do not end that test, and it never claims to have removed what it could not see.
#[tokio::test(flavor = "multi_thread")]
async fn the_saving_test_gets_through_broken_connections() {
    async fn all<P: Listed>(name: &str, p: impl Fn() -> P, live: impl Fn() -> usize, faults: impl Fn(&dyn Fn(&mut Faults))) {
        let d = Dir::new(&format!("trial-cut-{name}"));
        let st = d.store();
        let a = st.add_account(name, "me@example.com").unwrap();
        let e = CalendarEngine::start(st.clone(), a, OwnOnly::new(p()).await.unwrap(), quick());
        ready(&st, a).await;
        faults(&|f| (f.hang_up, f.chaos) = (15, 15));
        let r = trial::run(&st, &e, a, hurry()).await.unwrap();
        assert_eq!((r.stopped.as_deref(), r.left_over, r.steps.len(), live()), (None, Some(0), 21, 0), "{name}");

        // Gone for good while test events are there.
        let short = Duration::from_millis(500);
        let given_up = Patience { most: short, cleaning: short, ..hurry() };
        let cut_off = async {
            until("a test event", SOON, || live() > 0).await;
            faults(&|f| f.hang_up = 100);
        };
        faults(&|f| (f.hang_up, f.chaos) = (0, 0));
        let (r, ()) = tokio::join!(trial::run(&st, &e, a, given_up), cut_off);
        let r = r.unwrap();
        assert!(r.stopped.is_some() && r.left_over.is_none() && live() > 0, "{name}: {r:?}");
        let r = trial::run(&st, &e, a, given_up).await.unwrap();
        assert!(r.stopped.is_some_and(|s| s.contains("nothing new")) && r.left_over.is_none() && r.steps.is_empty());

        faults(&|f| f.hang_up = 0);
        let r = trial::run(&st, &e, a, hurry()).await.unwrap();
        assert_eq!((r.stopped.as_deref(), r.left_over, r.steps.len(), live()), (None, Some(0), 21, 0), "{name}");
    }
    let (g, m) = (start(Google::new()).await, start(Microsoft::new()).await);
    let gl = || g.lock().live("me@example.com").len();
    let ml = || m.lock().live("cal=main").len();
    let gf = |f: &dyn Fn(&mut Faults)| g.faults(f);
    let mf = |f: &dyn Fn(&mut Faults)| m.faults(f);
    tokio::join!(all("google", || google(&g.url), gl, gf), all("microsoft", || microsoft(&m.url), ml, mf));
}

/// A busy person's calendar opens without a wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_week_of_a_large_calendar_opens_at_once() {
    let g = start(Google::new()).await;
    for i in 0..12_000i64 {
        let on = today() - 2000.days() + (i % 2400).days();
        g.elsewhere("POST", G, &[], json!({"summary": format!("E{i}"), "start": g_time(on, 9), "end": g_time(on, 10)}));
    }
    for i in 0..300i64 {
        let on = today() - 1500.days() + i.days();
        let r = ["RRULE:FREQ=WEEKLY", "RRULE:FREQ=DAILY", "RRULE:FREQ=MONTHLY"][i as usize % 3];
        g.elsewhere("POST", G, &[], json!({"summary": format!("S{i}"), "recurrence": [r], "start": g_time(on, 11), "end": g_time(on, 12)}));
    }
    let d = Dir::new("large");
    let st = d.store();
    let t = Instant::now();
    let (a, e) = sync_google(&g, &st);
    until("the first check", SOON * 3, || !st.calendar_status(a).unwrap().incomplete).await;
    println!("first check of 12,300 entries: {:?}", t.elapsed());
    drop(e);
    let mut times: Vec<Duration> = (0..20)
        .map(|w| {
            let t = Instant::now();
            assert!(agenda(&st, today() + (w * 7 - 70).days(), 7).len() > 700);
            t.elapsed()
        })
        .collect();
    times.sort();
    println!("a week with more than 700 events: median {:?}, slowest {:?}", times[10], times[19]);
    // Other tests run at the same time, so the quicker half tells more.
    assert!(times[5] < Duration::from_millis(200) * SLOW);
    let t = Instant::now();
    let now = now_ms();
    st.reminders(now, now + 60_000, NY).unwrap();
    st.invitations(NY).unwrap();
    println!("reminders and invitations: {:?}", t.elapsed());
    let _ = EventRef::default();
}

/// Whoever makes the registration can forget to enable the calendar. The message has to say what to do.
#[tokio::test(flavor = "multi_thread")]
async fn a_calendar_that_is_not_switched_on_says_what_to_do() {
    let g = start(Google::new()).await;
    let d = Dir::new("switched-off");
    let st = d.store();
    let old = json!({"error": {"code": 403, "errors": [{"reason": "accessNotConfigured"}]}});
    g.faults(|f| f.switched_off = Some(old));
    let (a, _e) = sync_google(&g, &st);
    let problem = || st.calendar_status(a).unwrap().problem.unwrap_or_default();
    until("the message", SOON, || problem().starts_with("Google Calendar is not switched on") && problem().contains("Enable")).await;
    let new = json!({"error": {"code": 403, "status": "PERMISSION_DENIED", "details": [{"reason": "SERVICE_DISABLED"}]}});
    g.faults(|f| f.switched_off = Some(new));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(problem().starts_with("Google Calendar is not switched on"), "{}", problem());
    // Nothing has to be done in InWatch once it is on.
    g.faults(|f| f.switched_off = None);
    ready(&st, a).await;
    assert_eq!(problem(), "");
}
