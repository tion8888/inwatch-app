//! The calendar failures in docs/reliability.md, against fake CalDAV servers that behave like
//! iCloud, like Fastmail, and like a small server that knows only the basics.
#[path = "common/calendar.rs"]
mod calendar;
mod common;
use calendar::*;
use common::*;
use fake_calendar::{
    Server,
    caldav::{Caldav, ME, Offers, PASSWORD},
    start,
};
use inwatch_core::{
    calendar::{
        Answer, Busy, Fields, Guest, Item, Notify, SaveError, Saved, Scope, When,
        caldav::CaldavCalendar,
        sync::CalendarEngine,
        time::wall,
        trial::{self, OwnOnly},
    },
    store::Store,
};
use jiff::{ToSpan, civil::Date, tz::TimeZone};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

const KINDS: [(&str, Offers); 3] = [("icloud", Offers::ICLOUD), ("fastmail", Offers::FASTMAIL), ("plain", Offers::PLAIN)];

fn provider(url: &str) -> CaldavCalendar {
    CaldavCalendar::at(url, ME, PASSWORD, ME, DEADLINE)
}
fn sync(s: &Server<Caldav>, st: &Arc<Store>) -> (i64, CalendarEngine<CaldavCalendar>) {
    let a = st.add_account("imap", ME).unwrap();
    (a, CalendarEngine::start(st.clone(), a, provider(&s.url), quick()))
}
/// One account on a new server, read for the first time.
struct Here {
    kind: &'static str,
    s: Server<Caldav>,
    st: Arc<Store>,
    a: i64,
    c: i64,
    e: Option<CalendarEngine<CaldavCalendar>>,
    d: Dir,
}
impl Here {
    async fn new(test: &str, (kind, offers): (&'static str, Offers), fill: impl FnOnce(&mut Caldav)) -> Self {
        let s = start(Caldav::new(offers)).await;
        fill(&mut s.lock());
        let d = Dir::new(&format!("dav-{test}-{kind}"));
        let st = d.store();
        let (a, e) = sync(&s, &st);
        ready(&st, a).await;
        Here { kind, a, c: main_calendar(&st, a), s, st, e: Some(e), d }
    }
    async fn same_as_fresh(&self) {
        same_as_fresh(&format!("dav-{}-{}", self.d.0.file_name().unwrap().to_string_lossy(), self.kind), &self.st, "imap", || {
            provider(&self.s.url)
        })
        .await;
        agrees(&self.st, self.a, &provider(&self.s.url)).await;
    }
    fn titles(&self) -> Vec<String> {
        let mut l = self.s.lock().values("main", "SUMMARY");
        l.sort();
        l
    }
    fn told(&self) -> Vec<String> {
        self.s.lock().told.iter().map(|(w, x)| format!("{w} {x}")).collect()
    }
}

fn line(name: &str, d: Date, h: i8) -> String {
    format!("{name};TZID=America/New_York:{}", d.at(h, 0, 0, 0).strftime("%Y%m%dT%H%M%S"))
}
/// The lines of an hour that starts at `h`.
fn hour(title: &str, d: Date, h: i8) -> String {
    format!("SUMMARY:{title}\n{}\n{}", line("DTSTART", d, h), line("DTEND", d, h + 1))
}
/// Changes the lines of a file that start with these names.
fn replace(text: &str, new: &[(&str, String)]) -> String {
    let one = |l: &str| new.iter().find(|(n, _)| l.starts_with(n)).map_or(l.to_string(), |(_, v)| v.clone());
    text.split("\r\n").map(one).collect::<Vec<_>>().join("\r\n")
}

// ---- Signing in ----

/// The password is not sent to a server of someone else, whether a redirect or an answer leads there.
#[tokio::test(flavor = "multi_thread")]
async fn the_password_does_not_follow_to_another_owner() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    /// Answers everything in the same way and keeps what it was asked.
    async fn serve(answer: String) -> (u16, Arc<std::sync::Mutex<String>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, seen) = (l.local_addr().unwrap().port(), Arc::new(std::sync::Mutex::new(String::new())));
        let heard = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut b = [0; 4096];
                let n = c.read(&mut b).await.unwrap_or(0);
                heard.lock().unwrap().push_str(&String::from_utf8_lossy(&b[..n]));
                let _ = c.write_all(answer.as_bytes()).await;
            }
        });
        (port, seen)
    }
    let (other, seen) = serve("HTTP/1.1 401 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()).await;
    let there = format!("http://localhost:{other}/");
    let xml = format!(
        "<D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>/</D:href><D:propstat><D:prop><D:current-user-principal><D:href>{there}</D:href></D:current-user-principal></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"
    );
    for answer in [
        format!("HTTP/1.1 302 Found\r\nLocation: {there}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}", xml.len()),
    ] {
        let (port, asked) = serve(answer).await;
        let e = provider(&format!("http://127.0.0.1:{port}/")).check().await.unwrap_err().to_string();
        assert!(e.contains("127.0.0.1") && e.contains("localhost"), "{e}");
        assert!(asked.lock().unwrap().to_lowercase().contains("authorization: basic"));
    }
    assert_eq!(*seen.lock().unwrap(), "");
}

// ---- Reading ----

/// CAL-1: changes made elsewhere appear.
#[tokio::test(flavor = "multi_thread")]
async fn changes_elsewhere_appear_after_the_next_check() {
    for k in KINDS {
        let day = today();
        let h = Here::new("cal1", k, |s| {
            for i in 0..250i64 {
                s.add("main", &format!("e{i}"), &hour(&format!("E{i}"), day + (i % 20).days(), 9));
            }
        })
        .await;
        assert_eq!(near(&h.st).len(), 250);
        h.s.faults(|f| f.page = 7);
        for i in 0..250 {
            let name = format!("e{i}.ics");
            if i % 5 == 0 {
                h.s.lock().remove("main", &name);
            } else {
                h.s.lock().edit("main", &name, |t| replace(t, &[("DTSTART", line("DTSTART", day, 14)), ("DTEND", line("DTEND", day, 15))]));
            }
        }
        let t = Instant::now();
        until("all changes", SOON, || {
            let l = near(&h.st);
            l.len() == 200 && l.iter().all(|i| i.fields.start == at(day, 14, 0))
        })
        .await;
        println!("{}: 250 changes appeared after {:?}", h.kind, t.elapsed());
        h.same_as_fresh().await;
    }
}

/// A quiet server is asked one small question at a time, however many calendars there are.
#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_check_costs_one_request() {
    for k in &KINDS[..2] {
        let h = Here::new("quiet", *k, |s| {
            for i in 0..12 {
                s.add_calendar(&format!("c{i}"), false, true);
                s.add(&format!("c{i}"), "x", &hour("X", today(), 9));
            }
        })
        .await;
        until("every calendar", SOON, || near(&h.st).len() == 12).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        use fake_calendar::Service;
        let n = h.s.lock().common().requests;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let n = h.s.lock().common().requests - n;
        // Sixty checks of 13 calendars. The list of calendars itself is read every 300 ms here.
        assert!(n < 20, "{}: {n}", h.kind);
    }
}

/// Over two years with four clock changes, InWatch and the server give the same times.
#[tokio::test(flavor = "multi_thread")]
async fn repeating_events_agree_with_the_server() {
    let first = today() - 60.days();
    let monday = first + i64::from((8 - first.weekday().to_monday_one_offset()) % 7).days();
    for k in KINDS {
        let h = Here::new("agree", k, |s| {
            for (i, rule) in [
                "RRULE:FREQ=DAILY;INTERVAL=2;COUNT=200",
                "RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH;WKST=SU",
                "RRULE:FREQ=MONTHLY;BYDAY=2TU",
                "RRULE:FREQ=MONTHLY;BYDAY=-1FR",
                "RRULE:FREQ=MONTHLY;BYMONTHDAY=15",
            ]
            .iter()
            .enumerate()
            {
                // The first time has to match the rule.
                let s0 = When::local(first.at(0, 30, 0, 0), NY);
                let l = inwatch_core::calendar::repeat::between(
                    &s0,
                    &s0,
                    &[rule.to_string()],
                    0,
                    jiff::Timestamp::now().as_millisecond() + 1000 * 86_400_000,
                )
                .unwrap();
                let day = l.iter().map(|t| t.start.wall().date()).find(|d| *d > first && (i != 1 || *d >= monday)).unwrap();
                s.add("main", &format!("r{i}"), &format!("{}\n{rule}", hour(&format!("R{i}"), day, 1)));
            }
            // Single times that were removed, changed or added, and days.
            let (a, b, c) = (first + 1.days(), first + 2.days(), first + 40.days());
            let ex = format!("RRULE:FREQ=DAILY;COUNT=30\n{}\n{}", line("EXDATE", a, 1), line("RDATE", c, 1));
            s.add("main", "changed", &format!("{}\n{ex}", hour("Changed", first, 1)));
            let other = format!(
                "BEGIN:VEVENT\r\nUID:changed\r\nDTSTAMP:20260101T000000Z\r\n{}\r\n{}\r\nEND:VEVENT\r\n",
                line("RECURRENCE-ID", b, 1),
                hour("Changed once", b, 1).replace('\n', "\r\n")
            );
            s.edit("main", "changed.ics", |t| t.replace("END:VCALENDAR", &format!("{other}END:VCALENDAR")));
            let day = |d: Date| d.strftime("%Y%m%d").to_string();
            s.add(
                "main",
                "days",
                &format!(
                    "SUMMARY:Days\nDTSTART;VALUE=DATE:{}\nDTEND;VALUE=DATE:{}\nRRULE:FREQ=WEEKLY;COUNT=50\nEXDATE;VALUE=DATE:{}",
                    day(monday),
                    day(monday + 2.days()),
                    day(monday + 14.days())
                ),
            );
        })
        .await;
        let all = agenda(&h.st, first - 5.days(), 730);
        assert!(all.len() > 420, "{}", all.len());
        assert_eq!(all.iter().filter(|i| i.fields.title.starts_with("Changed")).count(), 30);
        assert_eq!(all.iter().filter(|i| i.fields.title == "Days").count(), 49);
        let zone = TimeZone::get(NY).unwrap();
        assert!(all.iter().filter(|i| i.days.is_none()).all(|i| wall(i.starts, &zone).hour() == 1), "the clock time moved");
        let r = agrees(&h.st, h.a, &provider(&h.s.url)).await;
        assert!(r.shown > 420 && r.repeating == r.shown, "{r:?}");
        h.same_as_fresh().await;
    }
}

const BOSS: &str = "ORGANIZER;CN=\"Boss, The\":mailto:boss@example.org\nATTENDEE;PARTSTAT=ACCEPTED:mailto:boss@example.org\nATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:Me@Example.com";

/// CAL-5: an unanswered invitation stays on the calendar with its link until the person answers.
#[tokio::test(flavor = "multi_thread")]
async fn invitations_stay_until_answered() {
    for k in KINDS {
        let day = today() + 3.days();
        let h = Here::new("cal5", k, |s| {
            s.add(
                "main",
                "one",
                &format!(
                    "{}\nLOCATION:https://zoom.example/j/1\nDESCRIPTION:Join:\\nhttps://us02web.zoom.us/j/123?pwd=x\n{BOSS}",
                    hour("One", day, 9)
                ),
            );
            s.add("main", "daily", &format!("{}\nRRULE:FREQ=DAILY\n{BOSS}", hour("Daily", day - 30.days(), 15)));
            // Invited to two single times of somebody's series.
            let part = |d: Date, t: &str| format!("{}\n{}\n{BOSS}", hour(t, d, 17), line("RECURRENCE-ID", d, 16));
            s.add("main", "parts", &part(day, "Part 1"));
            let second = format!(
                "BEGIN:VEVENT\r\nUID:parts\r\nDTSTAMP:20260101T000000Z\r\n{}\r\nEND:VEVENT\r\n",
                part(day + 1.days(), "Part 2").replace('\n', "\r\n")
            );
            s.edit("main", "parts.ics", |t| t.replace("END:VCALENDAR", &format!("{second}END:VCALENDAR")));
        })
        .await;
        let st = &h.st;
        let waiting = || {
            let mut l: Vec<_> = st.invitations(NY).unwrap().into_iter().map(|i| i.fields.title).collect();
            l.sort();
            l
        };
        assert_eq!(waiting(), ["Daily", "One", "Part 1", "Part 2"]);
        let i = find(st, "One");
        assert_eq!((i.my_answer, i.join.as_ref().unwrap().service.as_str(), i.can_edit), (Some(Answer::Waiting), "Zoom", false));
        assert_eq!((i.organizer.as_str(), i.fields.guests.len()), ("boss@example.org", 2));
        st.answer_invitation(&i.at, Scope::One, Answer::Accepted, "See you, there", true).unwrap();
        assert_eq!(find(st, "One").my_answer, Some(Answer::Accepted), "it shows at once");
        st.answer_invitation(&find(st, "Daily").at, Scope::All, Answer::Tentative, "", true).unwrap();
        st.answer_invitation(&find(st, "Part 2").at, Scope::One, Answer::Declined, "", true).unwrap();
        saved(st).await;
        assert_eq!(waiting(), ["Part 1"]);
        let file = h.s.lock().live("main").into_iter().find(|(n, _)| n == "one.ics").unwrap().1;
        assert!(file.contains("COMMENT:See you\\, there") && file.contains("CN=\"Boss, The\"") && !file.contains("NEEDS-ACTION"), "{file}");
        if k.1.schedule {
            let mut told = h.told();
            told.sort();
            assert_eq!(told, ["boss@example.org ACCEPTED", "boss@example.org DECLINED", "boss@example.org TENTATIVE"]);
        }
        // One time of the series gets its own answer.
        let day3 = near(st).into_iter().find(|i| i.fields.title == "Daily" && i.starts > jiff::Timestamp::now().as_millisecond()).unwrap();
        st.answer_invitation(&day3.at, Scope::One, Answer::Declined, "", true).unwrap();
        saved(st).await;
        let l: Vec<_> = near(st).into_iter().filter(|i| i.fields.title == "Daily").collect();
        assert_eq!(l.iter().filter(|i| i.my_answer == Some(Answer::Declined)).count(), 1);
        assert!(l.iter().all(|i| i.my_answer.is_some_and(|a| a != Answer::Waiting)));
        h.same_as_fresh().await;

        // This service cannot keep an answer quiet, and says so.
        let i = find(st, "Part 1");
        st.answer_invitation(&i.at, Scope::One, Answer::Accepted, "", false).unwrap();
        until("the refusal", SOON, || st.unsaved_events(h.a).unwrap().iter().any(|u| u.notice.is_some())).await;
        let u = st.unsaved_events(h.a).unwrap().remove(0);
        assert!(u.notice.unwrap().reason.contains("always tells the organizer"));
        assert!(st.discard_change(u.id).unwrap());
        // Taking an invitation off the calendar without a word is possible.
        h.s.lock().clear_writes();
        st.delete_event(&find(st, "One").at, Scope::One, Some(Notify::Nobody)).unwrap();
        saved(st).await;
        assert_eq!(h.told(), Vec::<String>::new());
        assert_eq!(h.titles(), ["Daily", "Part 1"]);
    }
}

// ---- Failures while reading ----

/// SYNC-2, SYNC-3 and SYNC-5: an expired position, an unreadable event and a calendar that never answers.
#[tokio::test(flavor = "multi_thread")]
async fn trouble_with_one_thing_does_not_stop_the_rest() {
    for k in KINDS {
        let s = start(Caldav::new(k.1)).await;
        let day = today();
        s.lock().add_calendar("stuck", false, true);
        s.faults(|f| {
            f.hang_calendars.insert("stuck".into());
            f.garbage_ids.insert("bad.ics".into());
        });
        s.lock().add("main", "bad", &hour("Unreadable", day, 9));
        s.lock().add("main", "fine", &hour("Fine \u{1}\u{1F600} & <more>", day, 9));
        s.lock().put_file("main", "junk.ics", "<html>\u{0}not a calendar");
        let d = Dir::new(&format!("dav-trouble-{}", k.0));
        let st = d.store();
        let (a, _e) = sync(&s, &st);
        until("the other event", SOON, || near(&st).len() == 1).await;
        until("the unreadable ones are counted", SOON, || st.calendar_status(a).unwrap().set_aside == 2).await;
        until("the stuck calendar is named as a problem", SOON, || st.calendar_status(a).unwrap().problem.is_some()).await;
        s.lock().expire_positions();
        s.lock().add("main", "after", &hour("After", day, 12));
        // Nothing may disappear while everything is listed again.
        until("the new event", SOON, || {
            let l = near(&st);
            assert!(!l.is_empty());
            l.len() == 2
        })
        .await;
        s.faults(|f| f.garbage_ids.clear());
        s.lock().remove("main", "junk.ics");
        s.lock().edit("main", "bad.ics", |t| t.replace("Unreadable", "Repaired"));
        until("the repaired event", SOON, || near(&st).len() == 3 && st.calendar_status(a).unwrap().set_aside == 0).await;
    }
}

/// SYNC-9: throwing away the local copy never loses what the person did.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuild_and_a_restart_keep_unsaved_changes() {
    for k in KINDS {
        let day = today();
        let mut h = Here::new("rebuild", k, |s| s.add("main", "old", &hour("Old", day, 9))).await;
        h.s.faults(|f| f.outage = Some(503));
        h.st.new_event(h.c, &meeting("New", day, 13, 30), None).unwrap();
        let old = find(&h.st, "Old");
        h.st.change_event(&old.at, Scope::One, &Fields { title: "Old, renamed".into(), ..old.fields }, None).unwrap();
        h.e = None;
        let other = Dir::new("dav-nothing").store();
        drop(std::mem::replace(&mut h.st, other));
        h.st = h.d.store();
        assert_eq!(near(&h.st).len(), 2);
        h.st.rebuild_calendars(h.a).unwrap();
        assert_eq!(h.st.unsaved_events(h.a).unwrap().len(), 2);
        h.s.lock().add("main", "meanwhile", &hour("Meanwhile", day, 17));
        h.e = Some(sync(&h.s, &h.st).1);
        h.s.faults(|f| f.outage = None);
        saved(&h.st).await;
        until("all three", SOON, || near(&h.st).len() == 3).await;
        assert_eq!(h.titles(), ["Meanwhile", "New", "Old\\, renamed"]);
        h.same_as_fresh().await;
    }
}

// ---- Saving ----

/// CAL-2: every way a save can fail leaves the event visible, marked, complete and possible to save again.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_save_keeps_everything_and_says_why() {
    for k in &KINDS[..2] {
        let h = Here::new("cal2", *k, |_| {}).await;
        let (st, a) = (&h.st, h.a);
        let all = [
            (400, "bad", false),
            (403, "max-attendees-per-instance", false),
            (413, "max-resource-size", false),
            (507, "quota", false),
            (423, "locked", true),
            (429, "slow-down", true),
            (500, "oops", true),
            (503, "busy", true),
        ];
        for (n, (code, why, passes)) in all.into_iter().enumerate() {
            h.s.faults(|f| f.refuse_saves = Some((code, why)));
            let mut f = meeting(&format!("Event {n}"), today() + 1.days(), 8, 45);
            f.place = "Room 1; upstairs, left".into();
            f.guests = vec![Guest { optional: true, name: "Pat \"P\" O'Neil, Jr.".into(), ..guest("pat@example.org") }];
            f.reminders = Some(vec![0, 5, 1440]);
            f.notes = "First line<br>Second &amp; last".into();
            let id = st.new_event(h.c, &f, Some(Notify::Everyone)).unwrap();
            assert_ne!(find(st, &f.title).saved, Saved::Yes, "it shows at once, marked");
            let now = || st.unsaved_events(a).unwrap().into_iter().find(|u| u.id == id).unwrap();
            if passes {
                tokio::time::sleep(Duration::from_millis(150)).await;
                assert_eq!(now().notice, None, "it may still pass by itself");
            } else {
                until("the notice", SOON, || now().notice.is_some()).await;
                let Saved::NotSaved(n) = find(st, &f.title).saved else { panic!("not marked") };
                assert!(n.reason.contains(&why.replace('-', " ")) || code == 507 && n.reason.contains("space"), "{n:?}");
            }
            assert_eq!(now().fields, f, "nothing that was entered is lost");
            h.s.faults(|f| f.refuse_saves = None);
            st.try_change_again(id).unwrap();
            h.e.as_ref().unwrap().check_now();
            saved(st).await;
            let i = find(st, &f.title);
            assert_eq!((&i.saved, &i.fields.place, &i.fields.reminders, &i.fields.notes), (&Saved::Yes, &f.place, &f.reminders, &f.notes));
            assert_eq!((&i.fields.guests[0].name, i.fields.guests[0].optional), (&f.guests[0].name, true));
        }
        h.s.faults(|f| f.revoked = true);
        until("the sign-in problem", SOON, || st.calendar_status(a).unwrap().problem.is_some_and(|p| p.contains("password"))).await;
        st.new_event(h.c, &meeting("Offline", today(), 8, 15), None).unwrap();
        assert!(matches!(find(st, "Offline").saved, Saved::NotSaved(_)));
        h.s.faults(|f| f.revoked = false);
        h.e.as_ref().unwrap().check_now();
        saved(st).await;
        assert_eq!(h.titles().len(), 9);
    }
}

/// CAL-3: when answers or requests get lost, exactly one event exists and guests are told once.
#[tokio::test(flavor = "multi_thread")]
async fn lost_answers_never_make_a_second_event() {
    for k in &KINDS[..2] {
        let h = Here::new("cal3", *k, |_| {}).await;
        let st = &h.st;
        for lost in [true, false] {
            let lose = || h.s.faults(|f| if lost { f.lose_answers = 1 } else { f.lose_requests = 1 });
            h.s.lock().clear_writes();
            let mut f = meeting("Meeting", today() + 1.days(), 9, 30);
            f.guests = vec![guest("pat@example.org")];
            lose();
            st.new_event(h.c, &f, Some(Notify::Everyone)).unwrap();
            assert_eq!(st.unsaved_events(h.a).unwrap().len(), 1);
            saved(st).await;
            lose();
            let i = find(st, "Meeting");
            st.change_event(&i.at, Scope::One, &Fields { place: "Room 2".into(), ..i.fields }, Some(Notify::Everyone)).unwrap();
            saved(st).await;
            lose();
            let i = find(st, "Meeting");
            assert_eq!(i.fields.place, "Room 2");
            st.delete_event(&i.at, Scope::One, Some(Notify::Everyone)).unwrap();
            assert!(near(st).is_empty(), "it disappears at once");
            saved(st).await;
            assert_eq!(h.told(), ["pat@example.org invite", "pat@example.org update", "pat@example.org cancel"]);
            assert_eq!(h.s.writes().iter().filter(|w| w.status < 300).count(), 3, "each change reached the server once");
        }
        assert!(h.titles().is_empty());
        // The person goes on editing while it is unknown whether the first version arrived.
        h.s.lock().clear_writes();
        h.s.faults(|f| f.lose_answers = 1);
        st.new_event(h.c, &meeting("Edited", today(), 9, 30), None).unwrap();
        until("the server to have it", SOON, || !h.s.writes().is_empty()).await;
        let i = find(st, "Edited");
        st.change_event(&i.at, Scope::One, &Fields { place: "Later".into(), ..i.fields }, None).unwrap();
        saved(st).await;
        assert_eq!((h.titles().len(), h.s.lock().values("main", "LOCATION")), (1, vec!["Later".to_string()]));
    }
}

/// CAL-3 with everything going wrong at random.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_connection_loses_and_repeats_nothing() {
    for k in KINDS {
        let h = Here::new("chaos", k, |_| {}).await;
        h.s.faults(|f| f.chaos = 50);
        for i in 0..40i64 {
            h.st.new_event(h.c, &meeting(&format!("E{i:02}"), today() + (i % 9).days(), 9, 30), None).unwrap();
        }
        for i in near(&h.st).into_iter().filter(|i| i.fields.title.ends_with('3')) {
            h.st.change_event(&i.at, Scope::One, &Fields { place: "Moved".into(), ..i.fields }, None).unwrap();
        }
        saved(&h.st).await;
        assert_eq!(h.titles(), (0..40).map(|i| format!("E{i:02}")).collect::<Vec<_>>());
        until("a calm view", SOON, || near(&h.st).iter().filter(|i| i.fields.place == "Moved" && i.saved == Saved::Yes).count() == 4).await;
        h.same_as_fresh().await;
    }
}

/// CAL-4: these servers always tell the guests, or never can. InWatch says so instead of pretending.
#[tokio::test(flavor = "multi_thread")]
async fn guests_are_told_as_the_person_was_warned() {
    for k in &KINDS[..2] {
        let h = Here::new("cal4", *k, |_| {}).await;
        let (st, day) = (&h.st, today() + 1.days());
        let mut f = meeting("Meeting", day, 9, 30);
        f.guests = vec![guest("pat@example.org")];
        f.repeat = vec!["RRULE:FREQ=DAILY;COUNT=5".into()];
        assert!(matches!(st.new_event(h.c, &f, None), Err(SaveError::AskAboutGuests)));
        assert!(matches!(st.new_event(h.c, &f, Some(Notify::Nobody)), Err(SaveError::Correct(t)) if t.contains("always")));
        assert!(st.calendars().unwrap()[0].always_tells);
        let told = async |r: Result<(), SaveError>, want: &[&str]| {
            r.unwrap();
            saved(st).await;
            assert_eq!(h.told(), want);
            h.s.lock().clear_writes();
        };
        told(st.new_event(h.c, &f, Some(Notify::Everyone)).map(drop), &["pat@example.org invite"]).await;
        let first = || near(st).remove(0);
        let i = first();
        // The organizer is not a guest, and the server's own notes about the guests stay.
        assert_eq!((i.fields.guests.len(), i.mine, i.my_answer), (1, true, None));
        let mut g = i.fields.clone();
        g.guests.push(guest("kim@example.org"));
        told(st.change_event(&i.at, Scope::All, &g, Some(Notify::Everyone)), &["kim@example.org invite"]).await;
        let i = first();
        let mut g = i.fields.clone();
        g.guests.retain(|g| g.email.starts_with("kim"));
        told(st.change_event(&i.at, Scope::All, &g, Some(Notify::Everyone)), &["pat@example.org cancel"]).await;
        let i = first();
        let g = Fields { start: at(day, 11, 0), end: at(day, 12, 0), ..i.fields.clone() };
        told(st.change_event(&i.at, Scope::One, &g, Some(Notify::Everyone)), &["kim@example.org update"]).await;
        // Only this person's own settings change, so nobody is asked about.
        let i = first();
        told(st.change_event(&i.at, Scope::One, &Fields { busy: Busy::Free, ..i.fields.clone() }, None), &[]).await;
        // Without guests it is an ordinary event again.
        let i = near(st).into_iter().nth(1).unwrap();
        let g = Fields { guests: vec![], ..i.fields.clone() };
        st.change_event(&i.at, Scope::All, &g, Some(Notify::Everyone)).unwrap();
        saved(st).await;
        h.same_as_fresh().await;
    }
    let h = Here::new("cal4", KINDS[2], |_| {}).await;
    let mut f = meeting("Meeting", today(), 9, 30);
    f.guests = vec![guest("pat@example.org")];
    h.st.new_event(h.c, &f, Some(Notify::Everyone)).unwrap();
    until("the refusal", SOON, || {
        h.st.unsaved_events(h.a).unwrap()[0].notice.as_ref().is_some_and(|n| n.reason.contains("cannot send invitations"))
    })
    .await;
}

/// Changing one time of a series, this and all later ones, or all: the screen is right at once, stays
/// right while the change is saved, and agrees with the server and a fresh copy afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn series_can_be_changed_in_every_way() {
    for k in KINDS {
        let h = Here::new("series", k, |_| {}).await;
        let (st, first) = (&h.st, today() - 30.days());
        let mut f = meeting("S", first, 9, 30);
        f.repeat = vec!["RRULE:FREQ=DAILY;INTERVAL=7;COUNT=20".into()];
        f.reminders = Some(vec![10]);
        st.new_event(h.c, &f, None).unwrap();
        let hours = |l: &[Item]| {
            let z = TimeZone::get(NY).unwrap();
            l.iter().map(|i| wall(i.starts, &z).hour()).collect::<Vec<_>>()
        };
        let check = async |want: Vec<i8>, what: &str| {
            assert_eq!(hours(&near(st)), want, "{what}, at once");
            let t = Instant::now();
            while !st.unsaved_events(h.a).unwrap().is_empty() || t.elapsed() < Duration::from_millis(300) {
                assert_eq!(hours(&near(st)), want, "{what}, while saving: {:?}", st.unsaved_events(h.a).unwrap());
                assert!(t.elapsed() < SOON * SLOW, "{what}: {:?}", st.unsaved_events(h.a).unwrap());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            agrees(st, h.a, &provider(&h.s.url)).await;
        };
        let to = |i: &Item, h: i8| {
            let d = i.fields.start.wall().date();
            Fields { start: at(d, h, 0), end: at(d, h, 30), ..i.fields.clone() }
        };
        let nth = |n: usize| near(st).remove(n);
        let mut want = vec![9; 20];
        check(want.clone(), "new").await;
        st.change_event(&nth(4).at, Scope::One, &to(&nth(4), 13), None).unwrap();
        want[4] = 13;
        check(want.clone(), "one moved").await;
        st.delete_event(&nth(6).at, Scope::One, None).unwrap();
        want.remove(6);
        check(want.clone(), "one removed").await;
        let i = nth(4);
        st.change_event(&i.at, Scope::One, &Fields { place: "There".into(), ..i.fields }, None).unwrap();
        check(want.clone(), "one changed again").await;
        assert_eq!((nth(4).fields.place.as_str(), nth(4).fields.reminders), ("There", Some(vec![10])));
        let i = nth(12);
        st.change_event(&i.at, Scope::Following, &to(&i, 15), None).unwrap();
        want[12..].fill(15);
        check(want.clone(), "later ones moved").await;
        let i = nth(15);
        st.change_event(&i.at, Scope::All, &Fields { title: "S later".into(), ..i.fields }, None).unwrap();
        check(want.clone(), "all renamed").await;
        assert_eq!(near(st).iter().filter(|i| i.fields.title == "S later").count(), 7);
        st.delete_event(&nth(17).at, Scope::Following, None).unwrap();
        want.truncate(17);
        check(want.clone(), "the end removed").await;
        let i = nth(1);
        st.change_event(&i.at, Scope::All, &to(&i, 7), None).unwrap();
        // Everything in the first series moves, exceptions included, and removed times come back.
        let mut want = vec![7; 13];
        want.extend([15; 5]);
        check(want.clone(), "all moved").await;
        st.delete_event(&nth(0).at, Scope::All, None).unwrap();
        check(vec![15; 5], "all of the first removed").await;
        h.same_as_fresh().await;
    }
}

/// Two people changing one event: different parts are joined, the same part is the person's choice.
#[tokio::test(flavor = "multi_thread")]
async fn changes_on_both_sides_are_joined_or_asked_about() {
    for k in KINDS {
        let day = today() + 1.days();
        let mut h = Here::new("both", k, |_| {}).await;
        for title in ["Join", "Mine", "Theirs", "Gone"] {
            h.st.new_event(h.c, &Fields { place: "Old room".into(), ..meeting(title, day, 9, 30) }, None).unwrap();
        }
        saved(&h.st).await;
        h.e = None; // The person is offline while the other change happens.
        for i in near(&h.st) {
            h.st.change_event(&i.at, Scope::One, &Fields { place: "My room".into(), ..i.fields }, None).unwrap();
        }
        let live = h.s.lock().live("main");
        for (name, text) in live {
            let mut s = h.s.lock();
            if text.contains("SUMMARY:Join") {
                s.edit("main", &name, |t| replace(t, &[("DTSTART;TZ", line("DTSTART", day, 16)), ("DTEND;TZ", line("DTEND", day, 17))]));
            } else if text.contains("SUMMARY:Gone") {
                s.remove("main", &name);
            } else {
                s.edit("main", &name, |t| t.replace("Old room", "Their room"));
            }
        }
        h.e = Some(sync(&h.s, &h.st).1);
        let st = &h.st;
        until("three questions", SOON, || {
            let l = st.unsaved_events(h.a).unwrap();
            l.len() == 3 && l.iter().all(|u| u.notice.is_some())
        })
        .await;
        let i = find(st, "Join");
        assert_eq!((i.fields.place.as_str(), &i.fields.start), ("My room", &at(day, 16, 0)));
        for u in st.unsaved_events(h.a).unwrap() {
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
        saved(st).await;
        let want = ["Gone My room", "Join My room", "Mine My room", "Theirs Their room"].map(String::from).into();
        until("the end", SOON, || {
            near(st).into_iter().map(|i| format!("{} {}", i.fields.title, i.fields.place)).collect::<BTreeSet<_>>() == want
        })
        .await;
        h.same_as_fresh().await;
    }
}

/// Whole days keep their date in every zone, and other zones see times at their own clock.
#[tokio::test(flavor = "multi_thread")]
async fn whole_days_and_other_zones() {
    for k in KINDS {
        let h = Here::new("zones", k, |s| {
            s.add_calendar("theirs", true, false);
            s.add("theirs", "x", &hour("Colleague", today(), 9));
        })
        .await;
        let (st, day) = (&h.st, today() + 2.days());
        let mut f = Fields::new("Trip", When::Day(day), When::Day(day + 2.days()));
        f.busy = Busy::Away;
        f.private = true;
        f.repeat = vec!["RRULE:FREQ=WEEKLY;COUNT=2".into()];
        st.new_event(h.c, &f, None).unwrap();
        let when = |h, z: &str| When::local(day.at(h, 0, 0, 0), z);
        st.new_event(h.c, &Fields::new("Berlin", when(15, "Europe/Berlin"), when(16, "Europe/Berlin")), None).unwrap();
        st.new_event(h.c, &Fields::new("Flight", when(9, NY), when(23, "Europe/Berlin")), None).unwrap();
        saved(st).await;
        for zone in [NY, "Asia/Kolkata", "Pacific/Auckland", "America/Los_Angeles"] {
            let l = st.agenda(day, day + 1.days(), zone).unwrap();
            let trips: Vec<_> = l.iter().filter(|i| i.fields.title == "Trip").collect();
            assert_eq!(trips.len(), 1, "{zone}: {l:#?}");
            assert_eq!((trips[0].days, trips[0].fields.busy, trips[0].fields.private), (Some((day, day + 2.days())), Busy::Away, true));
            assert!(st.agenda(day - 1.days(), day, zone).unwrap().iter().all(|i| i.fields.title != "Trip"), "{zone}");
        }
        assert_eq!(find(st, "Berlin").fields.start, when(15, "Europe/Berlin"));
        let f = find(st, "Flight").fields;
        assert_eq!((f.start, f.end), (when(9, NY), when(23, "Europe/Berlin")));
        until("the other calendar", SOON, || near(st).iter().any(|i| i.fields.title == "Colleague")).await;
        let i = find(st, "Colleague");
        assert!(!i.can_edit && st.change_event(&i.at, Scope::One, &meeting("X", day, 9, 30), None).is_err());
        let c = st.calendars().unwrap();
        let c = c.iter().find(|c| c.main).unwrap();
        assert_eq!((c.name.as_str(), c.color.as_str(), c.zone.as_str()), ("The main & more", "#336699", NY));
        h.same_as_fresh().await;
    }
}

/// What other programs keep in an event is still there after InWatch changed something else.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_that_others_wrote_is_lost() {
    let day = today() + 1.days();
    let zone = "BEGIN:VTIMEZONE\r\nTZID:Office\r\nBEGIN:STANDARD\r\nDTSTART:20071104T020000\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:20070311T020000\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";
    let special = [
        "ATTACH;FMTTYPE=application/pdf;FILENAME=\"a;b.pdf\":https://example.com/a.pdf",
        "X-APPLE-TRAVEL-DURATION;VALUE=DURATION:PT30M",
        "CATEGORIES:Work,Plan",
        "ATTENDEE;CN=Team:urn:uuid:1234",
        "TRIGGER;VALUE=DATE-TIME:19760401T005545Z",
        "ACTION:EMAIL",
    ];
    let h = Here::new("others", KINDS[0], |s| {
        let more = format!("ORGANIZER:/123/principal/\n{}\nATTENDEE;ROLE=CHAIR;PARTSTAT=ACCEPTED:mailto:me@example.com\nATTENDEE;PARTSTAT=TENTATIVE;X-NOTE=1:mailto:pat@example.org", special[..4].join("\n"));
        let alarms = "BEGIN:VALARM\nACTION:NONE\nTRIGGER;VALUE=DATE-TIME:19760401T005545Z\nEND:VALARM\nBEGIN:VALARM\nACTION:EMAIL\nTRIGGER:-PT1H\nEND:VALARM\nBEGIN:VALARM\nACTION:AUDIO\nTRIGGER:-PT15M\nX-SOUND:Bell\nEND:VALARM";
        s.add("main", "x", &format!("{}\n{more}\n{alarms}", hour("Old", day, 9)));
        s.edit("main", "x.ics", |t| t.replace("America/New_York", "Office").replace("BEGIN:VEVENT", &format!("{zone}BEGIN:VEVENT")));
    })
    .await;
    let i = find(&h.st, "Old");
    assert!(i.fields.start.same(&at(day, 9, 0)) && i.mine && i.can_edit, "{i:?}");
    assert_eq!((i.fields.reminders.clone(), i.fields.guests.len(), i.fields.guests[0].answer), (Some(vec![15]), 1, Answer::Tentative));
    let mut f = Fields { title: "New".into(), reminders: Some(vec![5, 15]), place: "Room".into(), ..i.fields };
    f.guests.push(guest("kim@example.org"));
    h.st.change_event(&i.at, Scope::One, &f, Some(Notify::Everyone)).unwrap();
    saved(&h.st).await;
    let text = h.s.lock().live("main")[0].1.replace("\r\n ", "").replace("SCHEDULE-STATUS=1.1;", "");
    for l in special.iter().chain(&[
        "X-NOTE=1",
        "X-SOUND:Bell",
        "TRIGGER:-PT15M",
        "TRIGGER:-PT5M",
        "SUMMARY:New",
        "TZID:Office",
        "kim@example.org",
    ]) {
        assert!(text.contains(l), "{l} is gone: {text}");
    }
    assert_eq!(h.told(), ["kim@example.org invite", "pat@example.org update", "urn:uuid:1234 update"]);
    let i = find(&h.st, "New");
    assert_eq!((i.fields.reminders, i.fields.guests.len()), (Some(vec![5, 15]), 2));
}

/// Random changes by the person and by others, on a bad connection. In the end this computer, the
/// server and a fresh copy agree, and nothing was lost.
#[tokio::test(flavor = "multi_thread")]
async fn random_changes_end_in_agreement() {
    // More can be tried with SEEDS=<first>-<last>.
    let seeds = std::env::var("SEEDS").ok();
    let (first, last) = seeds.as_ref().and_then(|s| s.split_once('-')).map_or((1, 9), |(a, b)| (a.parse().unwrap(), b.parse().unwrap()));
    for seed in first..=last {
        let h = Here::new(&format!("random{seed}"), KINDS[seed as usize % 3], |_| {}).await;
        h.s.faults(|f| (f.chaos, f.page) = (20, 5));
        let st = &h.st;
        let mut r: u64 = seed;
        let mut next = |n: u64| {
            r = r.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (r >> 33) % n
        };
        for step in 0..60 {
            let items = near(st);
            let scope = [Scope::One, Scope::Following, Scope::All][next(3) as usize];
            let pick = (!items.is_empty()).then(|| items[next(items.len() as u64) as usize].clone());
            let day = today() + (next(30) as i64).days();
            let done = match (next(6), pick) {
                (0 | 1, _) | (_, None) => {
                    let mut f = meeting(&format!("R{step}"), day, 8 + next(8) as i8, 30);
                    if next(2) == 0 {
                        let rule =
                            ["RRULE:FREQ=DAILY;COUNT=6", "RRULE:FREQ=WEEKLY", "RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=5"][next(3) as usize];
                        f.repeat = vec![rule.into()];
                    }
                    st.new_event(h.c, &f, None).map(drop)
                }
                (2, Some(i)) => {
                    let to = i.fields.start.wall().date() + (next(3) as i64).days();
                    let h = 8 + next(8) as i8;
                    st.change_event(&i.at, scope, &Fields { start: at(to, h, 0), end: at(to, h, 45), ..i.fields }, None)
                }
                (3, Some(i)) => st.change_event(&i.at, scope, &Fields { place: format!("P{step}"), ..i.fields }, None),
                (4, Some(i)) => st.delete_event(&i.at, scope, None),
                (_, Some(_)) => {
                    let l = h.s.lock().live("main");
                    if !l.is_empty() {
                        let name = &l[next(l.len() as u64) as usize].0;
                        h.s.lock().edit("main", name, |t| replace(t, &[("SUMMARY", format!("SUMMARY:Else{step}"))]));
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
            let l = st.unsaved_events(h.a).unwrap();
            if l.is_empty() {
                break;
            }
            assert!(t.elapsed() < SOON * SLOW, "seed {seed}: {l:#?}");
            for u in l.iter().filter(|u| u.notice.is_some()) {
                if u.theirs.is_some() {
                    st.keep_mine(u.id).unwrap();
                } else {
                    // The server never has a reason to refuse, so a refusal is a mistake in InWatch.
                    assert!(u.only_as_new, "seed {seed}: {u:?}");
                    st.discard_change(u.id).unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        h.same_as_fresh().await;
    }
}

/// The test that saves to real calendars works here too, and touches only its own events.
#[tokio::test(flavor = "multi_thread")]
async fn the_saving_test_touches_only_its_own_events() {
    let run = |k: (&'static str, Offers)| async move {
        let s = start(Caldav::new(k.1)).await;
        s.lock().add("main", "own", &hour("Own", today() + 1.days(), 9));
        let before = s.lock().live("main");
        let d = Dir::new(&format!("dav-trial-{}", k.0));
        let st = d.store();
        let a = st.add_account("imap", ME).unwrap();
        let e = CalendarEngine::start(st.clone(), a, OwnOnly::new(provider(&s.url)).await.unwrap(), quick());
        ready(&st, a).await;
        let _ = tokio::time::timeout(Duration::from_millis(1500), trial::run(&st, &e, a, hurry())).await;
        let r = trial::run(&st, &e, a, hurry()).await.unwrap();
        for s in &r.steps {
            println!("{}: {} in {:?} {:#?}", k.0, s.what, s.saved, s.surprises);
        }
        assert_eq!((r.stopped.as_deref(), r.left_over, r.steps.len()), (None, Some(0), 21));
        assert!(r.steps.iter().all(|s| s.surprises.is_empty()));
        assert_eq!(s.lock().live("main"), before);
    };
    tokio::join!(run(KINDS[0]), run(KINDS[1]), run(KINDS[2]));
}

/// A first check of a large calendar that is interrupted goes on, and a restart with nothing new is quick.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_calendar_is_read_in_pages() {
    for k in KINDS {
        let mut h = Here::new("large", k, |s| {
            for i in 0..6_000i64 {
                s.add("main", &format!("e{i}"), &hour(&format!("E{i}"), today() - 60.days() + (i % 300).days(), 9));
            }
        })
        .await;
        assert_eq!(h.st.calendar_status(h.a).unwrap().events, 6000);
        for name in ["e1.ics", "e5999.ics"] {
            h.s.lock().remove("main", name);
        }
        h.e = None;
        h.st.rebuild_calendars(h.a).unwrap();
        for _ in 0..3 {
            let _e = sync(&h.s, &h.st);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let t = Instant::now();
        h.e = Some(sync(&h.s, &h.st).1);
        until("everything", SOON, || {
            let s = h.st.calendar_status(h.a).unwrap();
            !s.incomplete && s.events == 5998
        })
        .await;
        println!("{}: 5,998 events read after interruptions in {:?}", h.kind, t.elapsed());
    }
}

/// The name, the password and the address are checked, and each problem is named.
#[tokio::test(flavor = "multi_thread")]
async fn problems_with_signing_in_are_named() {
    let s = start(Caldav::new(Offers::FASTMAIL)).await;
    let check = |url: &str, password: &str| {
        let p = CaldavCalendar::at(url, ME, password, ME, DEADLINE);
        async move { p.check().await.map_err(|e| e.to_string()) }
    };
    assert_eq!(check(&s.url, PASSWORD).await, Ok(1));
    assert!(check(&s.url, "wrong").await.unwrap_err().contains("name or password"));
    assert!(check("http://dav.example.com", PASSWORD).await.unwrap_err().contains("encrypted"));
    assert!(check("nonsense", PASSWORD).await.unwrap_err().contains("makes no sense"));
    assert!(check(&format!("{}/nothing/", s.url), PASSWORD).await.is_ok(), "the well-known address is found anyway");
    let g = start(fake_calendar::google::Google::new()).await;
    assert!(check(&g.url, PASSWORD).await.is_err());
}
