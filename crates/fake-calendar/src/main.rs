//! Serves invented calendars for looking at the app: `fake-calendar <google|microsoft|caldav> <port> [more events]`
//!
//! The account's address is me@example.com for Google and me@example.net for Microsoft.
use fake_calendar::{Server, Service, caldav, google, microsoft, start_at};
use jiff::{Timestamp, ToSpan, civil::Weekday, tz::TimeZone};
use serde_json::{Value, json};

const ZONE: &str = "America/New_York";

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let port = a.get(1).and_then(|p| p.parse().ok());
    match (a.first().map(String::as_str), port) {
        (Some("google"), Some(p)) => {
            stay(show_google(start_at(google::Google::new(), p).await, a.get(2).and_then(|n| n.parse().ok()).unwrap_or(0))).await
        }
        (Some("microsoft"), Some(p)) => stay(show_microsoft(start_at(microsoft::Microsoft::new(), p).await)).await,
        (Some("caldav"), Some(p)) => stay(show_caldav(start_at(caldav::Caldav::new(caldav::Offers::ICLOUD), p).await)).await,
        _ => {
            eprintln!("fake-calendar <google|microsoft|caldav> <port>");
            std::process::exit(2);
        }
    }
}
async fn stay<S: Service>(s: Server<S>) {
    println!("the calendars are at {}", s.url);
    std::future::pending::<()>().await;
}
fn monday() -> jiff::civil::Date {
    let today = TimeZone::get(ZONE).unwrap().to_datetime(Timestamp::now()).date();
    today - i64::from(today.weekday().since(Weekday::Monday)).days()
}

/// Meetings that `fake-gmail` has proposals for: the name, how many days from now, the hour and the minutes.
const PROPOSED: [(&str, i64, i8, i64); 3] = [("Roadmap review", 22, 15, 30), ("Supplier call", 24, 11, 45), ("Office tour", -10, 9, 60)];
const PROPOSED_BY_ME: [(&str, i64, i8, i64); 3] = [("Vendor review", 22, 10, 60), ("Budget check", 24, 11, 30), ("Hiring sync", 25, 9, 30)];
/// The name that all calendars know a meeting by, and its times in UTC.
fn planned((title, day, hour, minutes): (&str, i64, i8, i64)) -> (String, Timestamp, Timestamp) {
    let zone = TimeZone::get(ZONE).unwrap();
    let t = zone.to_timestamp((zone.to_datetime(Timestamp::now()).date() + day.days()).at(hour, 0, 0, 0)).unwrap();
    (format!("{}@meetings.example", title.to_lowercase().replace(' ', "-")), t, t + minutes.minutes())
}

/// `more` fills the year around today, to see how a very full calendar behaves.
fn show_google(s: Server<google::Google>, more: i64) -> Server<google::Google> {
    let time = |day: i64, h: i8, m: i8| {
        let t = TimeZone::get(ZONE).unwrap().to_timestamp((monday() + day.days()).at(h, m, 0, 0)).unwrap();
        json!({"dateTime": t.to_string(), "timeZone": ZONE})
    };
    let one = |title: &str, day, from: (i8, i8), to: (i8, i8), more: Value| {
        let mut v = json!({"summary": title, "start": time(day, from.0, from.1), "end": time(day, to.0, to.1)});
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        v
    };
    let path = format!("calendars/{}/events", google::ME);
    for i in 0..more {
        let (hour, minute) = (7 + (i * 7 % 13) as i8, if i % 2 == 0 { 0 } else { 30 });
        s.elsewhere("POST", &path, &[], one(&format!("Meeting {i}"), i % 365 - 180, (hour, minute), (hour + 1, minute), json!({})));
    }
    let guests = json!([{"email": google::ME, "self": true, "responseStatus": "accepted"}, {"email": "pat@example.org", "displayName": "Pat Example"}]);
    for v in [
        one("Team check-in", 0, (9, 30), (9, 45), json!({"recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"]})),
        one("Design review", 1, (11, 0), (12, 0), json!({"attendees": guests, "location": "https://meet.google.com/abc-defg-hij"})),
        one("Lunch with Sam", 2, (12, 0), (13, 0), json!({"location": "Corner Cafe"})),
        one("Focus time", 3, (14, 0), (16, 0), json!({"transparency": "transparent"})),
        json!({"summary": "Company offsite", "start": {"date": (monday() + 8.days()).to_string()}, "end": {"date": (monday() + 10.days()).to_string()}}),
    ] {
        s.elsewhere("POST", &path, &[], v);
    }
    for p in PROPOSED {
        let (uid, a, b) = planned(p);
        let t = |t: Timestamp| json!({"dateTime": t.to_string(), "timeZone": ZONE});
        s.elsewhere("POST", &path, &[], json!({"summary": p.0, "iCalUID": uid, "start": t(a), "end": t(b), "attendees": guests}));
    }
    s.lock().invite(
        google::ME,
        "invitation1",
        one("Quarterly planning", 3, (10, 0), (11, 0), json!({"description": "Join: https://us02web.zoom.us/j/123456789"})),
    );
    s
}

fn show_microsoft(s: Server<microsoft::Microsoft>) -> Server<microsoft::Microsoft> {
    let time =
        |day: i64, h: i8| json!({"dateTime": (monday() + day.days()).at(h, 0, 0, 0).to_string(), "timeZone": "Eastern Standard Time"});
    let one = |title: &str, day, from, to, more: Value| {
        let mut v = json!({"subject": title, "start": time(day, from), "end": time(day, to)});
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        v
    };
    let path = "me/calendars/cal=main/events";
    let weekly = json!({"pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["tuesday"], "firstDayOfWeek": "sunday"},
        "range": {"type": "noEnd", "startDate": (monday() + 1.days()).to_string()}});
    for v in [
        one(
            "Customer call",
            1,
            11,
            12,
            json!({"isOnlineMeeting": true, "attendees": [{"type": "required", "emailAddress": {"address": "kim@example.org"}}]}),
        ),
        one("Project update", 1, 15, 16, json!({"recurrence": weekly})),
        one("Travel", 4, 13, 17, json!({"showAs": "oof"})),
    ] {
        s.elsewhere("POST", path, &[], v);
    }
    for p in PROPOSED_BY_ME {
        let (uid, a, b) = planned(p);
        let t = |t: Timestamp| json!({"dateTime": t.strftime("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"});
        let answered = json!({"response": "tentativelyAccepted"});
        let v = json!({"subject": p.0, "iCalUId": uid, "start": t(a), "end": t(b), "responseStatus": answered, "showAs": "tentative"});
        s.lock().invite("cal=main", &p.0.replace(' ', ""), v);
    }
    s.lock().invite("cal=main", "invitation1", one("Budget meeting", 2, 14, 15, json!({"showAs": "tentative", "isOnlineMeeting": true})));
    s
}

/// A calendar as at iCloud. Its account signs in with any name, and "app-password".
fn show_caldav(s: Server<caldav::Caldav>) -> Server<caldav::Caldav> {
    let time = |day: i64, h: i8| {
        let t = TimeZone::get(ZONE).unwrap().to_timestamp((monday() + day.days()).at(h, 0, 0, 0)).unwrap();
        t.strftime("%Y%m%dT%H%M%SZ").to_string()
    };
    for (i, (title, day, from, to)) in
        [("Dentist", 1, 8, 9), ("Piano lesson", 3, 17, 18), ("Family dinner", 5, 18, 20)].into_iter().enumerate()
    {
        let body = format!("DTSTART:{}\nDTEND:{}\nSUMMARY:{title}", time(day, from), time(day, to));
        s.lock().add("main", &format!("shown{i}"), &body);
    }
    s
}
