//! Google Calendar. Series arrive as rules, and InWatch works out their times itself.
use super::{
    Answer, Busy, CalendarProvider, Change, Changes, Event, Field, Fields, Guest, Kind, Notify, RemoteCalendar, Target, Traits, When,
    links,
    time::{known, wall},
};
use crate::{
    auth::Tokens,
    google::{Api, SWITCHED_OFF},
    provider::{Error, Position, Priority, Result},
};
use jiff::{Timestamp, tz::TimeZone};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;

/// Lets InWatch read and change events.
pub const SCOPE_EVENTS: &str = "https://www.googleapis.com/auth/calendar.events";
/// Lets InWatch see which calendars there are.
pub const SCOPE_CALENDARS: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
/// Lets InWatch read calendars and nothing more. Only the comparison with real calendars asks for it.
pub const SCOPE_READ_ONLY: &str = "https://www.googleapis.com/auth/calendar.readonly";
const LIVE: &str = "https://www.googleapis.com";
/// Google's limit for one person, in requests a minute. It is separate from the one for mail.
const QUOTA: u32 = 600;

pub struct GoogleCalendar(Api);

impl GoogleCalendar {
    pub fn new(tokens: Tokens) -> Self {
        Self::at(LIVE, tokens, Duration::from_secs(30), QUOTA)
    }
    /// For tests against a local server.
    pub fn at(server: &str, tokens: Tokens, deadline: Duration, per_minute: u32) -> Self {
        GoogleCalendar(Api::new(server, tokens.needing(&[SCOPE_EVENTS, SCOPE_READ_ONLY]), deadline, per_minute))
    }

    /// `path` is made of pieces, because calendar IDs may contain any character.
    async fn call(&self, m: Method, path: &[&str], q: &[(&str, &str)], r: Request<'_>, p: Priority) -> Result<Value> {
        let mut url = reqwest::Url::parse(&format!("{}/calendar/v3", self.0.server)).map_err(|e| Error::BadAnswer(e.to_string()))?;
        url.path_segments_mut().expect("a web address").extend(path);
        let mut b = self.0.http.request(m, url).query(q).timeout(self.0.deadline);
        if let Some(v) = r.version {
            b = b.header("if-match", v);
        }
        b = match r.body {
            Some(v) => b.json(v),
            None => b.header("content-length", "0"),
        };
        match self.0.run(b, 1, p).await {
            // These say something about the event, not about the account.
            Err(Error::Denied(r)) if r == "forbiddenForNonOrganizer" => Err(Error::Refused("only the organizer can change this".into())),
            Err(Error::Denied(r)) if r == "insufficientPermissions" || r == "ACCESS_TOKEN_SCOPE_INSUFFICIENT" => {
                Err(Error::SignIn("InWatch does not have permission to use this account's calendars".into()))
            }
            Err(Error::Denied(r)) if p == Priority::Send && r != SWITCHED_OFF => Err(Error::Refused(r)),
            r => r,
        }
    }
    pub(super) async fn get(&self, path: &[&str], q: &[(&str, &str)], p: Priority) -> Result<Value> {
        self.call(Method::GET, path, q, Request::default(), p).await
    }
}

#[derive(Default)]
struct Request<'a> {
    body: Option<&'a Value>,
    version: Option<&'a str>,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn when(v: &Value, zone: &str) -> Option<When> {
    if let Some(d) = v["date"].as_str() {
        return Some(When::Day(d.parse().ok()?));
    }
    let at = v["dateTime"].as_str()?.parse::<Timestamp>().ok()?.as_millisecond();
    let own = v["timeZone"].as_str().filter(|z| known(z).is_some());
    Some(When::Time { at, zone: own.unwrap_or(zone).into() })
}
fn write_when(w: &When) -> Value {
    match w {
        // Each kind clears the other, or a change from one to the other would be refused.
        When::Day(d) => json!({"date": d.to_string(), "dateTime": null, "timeZone": null}),
        When::Time { at, zone } => json!({"date": null, "dateTime": stamp(*at), "timeZone": zone}),
    }
}
fn stamp(ms: i64) -> String {
    wall(ms, &TimeZone::UTC).strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn answer(s: &str) -> Answer {
    match s {
        "accepted" => Answer::Accepted,
        "tentative" => Answer::Tentative,
        "declined" => Answer::Declined,
        _ => Answer::Waiting,
    }
}
fn write_answer(a: Answer) -> &'static str {
    match a {
        Answer::Waiting => "needsAction",
        Answer::Accepted => "accepted",
        Answer::Tentative => "tentative",
        Answer::Declined => "declined",
    }
}

/// Reads one event. `Ok(None)` means that it was deleted.
fn event(v: &Value, zone: &str) -> std::result::Result<Option<Event>, String> {
    let id = v["id"].as_str().ok_or("an event without an ID")?;
    let series = v["recurringEventId"].as_str().map(str::to_string);
    let removed = v["status"] == "cancelled";
    if removed && series.is_none() {
        return Ok(None);
    }
    let original = when(&v["originalStartTime"], zone);
    if series.is_some() && original.is_none() {
        return Err("one time of a series that does not say which".into());
    }
    let start = when(&v["start"], zone).or_else(|| original.clone().filter(|_| removed)).ok_or("an event without a start")?;
    let end = when(&v["end"], zone).unwrap_or_else(|| start.clone());
    if start.is_day() != end.is_day() {
        return Err("an event that starts with a time and ends with a day".into());
    }
    let people = || v["attendees"].as_array().into_iter().flatten();
    let guests: Vec<Guest> = people()
        .map(|a| Guest {
            email: text(&a["email"]),
            name: text(&a["displayName"]),
            optional: a["optional"] == true,
            resource: a["resource"] == true,
            answer: answer(a["responseStatus"].as_str().unwrap_or("")),
        })
        .collect();
    let mine = v["organizer"]["self"] == true || v["organizer"].is_null();
    let kind = v["eventType"].as_str().unwrap_or("default");
    let repeat: Vec<String> = v["recurrence"].as_array().into_iter().flatten().map(text).collect();
    let busy = match kind {
        "outOfOffice" => Busy::Away,
        // Says where the person works, not that they are busy.
        "workingLocation" => Busy::Free,
        _ if v["transparency"] == "transparent" => Busy::Free,
        _ if v["status"] == "tentative" => Busy::Tentative,
        _ => Busy::Busy,
    };
    let conference = &v["conferenceData"];
    let video = conference["entryPoints"].as_array().into_iter().flatten().find(|e| e["entryPointType"] == "video");
    let join = video.and_then(|e| links::given(e["uri"].as_str()?)).or_else(|| links::given(v["hangoutLink"].as_str()?));
    let reminders = &v["reminders"];
    let own =
        reminders["overrides"].as_array().into_iter().flatten().filter(|r| r["method"] == "popup").filter_map(|r| r["minutes"].as_i64());
    Ok(Some(Event {
        remote_id: id.into(),
        kind: if series.is_some() {
            Kind::Exception
        } else if repeat.is_empty() {
            Kind::Single
        } else {
            Kind::Series
        },
        version: text(&v["etag"]),
        updated: v["updated"].as_str().and_then(|t| t.parse::<Timestamp>().ok()).map_or(0, |t| t.as_millisecond()),
        uid: text(&v["iCalUID"]),
        series,
        original,
        removed,
        called_off: false,
        organizer: text(&v["organizer"]["email"]),
        mine,
        // Organizers have nothing to answer, but they can stay away from their own meeting.
        my_answer: people()
            .find(|a| a["self"] == true)
            .map(|a| answer(a["responseStatus"].as_str().unwrap_or("")))
            .filter(|a| !mine || *a == Answer::Declined),
        can_edit: (mine || v["guestsCanModify"] == true) && v["locked"] != true && !matches!(kind, "birthday" | "fromGmail"),
        join,
        web_link: text(&v["htmlLink"]),
        made_by: String::new(),
        fields: Fields {
            // Someone else's calendar may show only that they are busy.
            title: v["summary"].as_str().unwrap_or(if v["visibility"] == "private" { "Busy" } else { "" }).into(),
            start,
            end,
            place: text(&v["location"]),
            notes: text(&v["description"]),
            guests,
            repeat,
            busy,
            private: matches!(v["visibility"].as_str(), Some("private" | "confidential")),
            reminders: if reminders["useDefault"] == true || reminders.is_null() { None } else { Some(own.collect()) },
            online: !conference.is_null() || v["hangoutLink"].is_string(),
        },
    }))
}
fn whole(v: &Value, zone: &str) -> Result<Event> {
    event(v, zone).map_err(Error::BadAnswer)?.ok_or(Error::NotFound)
}

/// Writes the chosen fields. `now` is what the server has, so that nothing it knows gets lost.
fn body(f: &Fields, changed: &[Field], now: Option<&Value>, key: &str) -> Value {
    let mut b = json!({});
    for c in changed {
        match c {
            Field::Title => b["summary"] = json!(f.title),
            Field::Time => {
                b["start"] = write_when(&f.start);
                b["end"] = write_when(&f.end);
            }
            Field::Place => b["location"] = json!(f.place),
            Field::Notes => b["description"] = json!(f.notes),
            Field::Guests => {
                let old = |e: &str| {
                    let mut l = now?["attendees"].as_array()?.iter();
                    l.find(|a| a["email"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(e))).cloned()
                };
                let l = f.guests.iter().map(|g| {
                    // Answers and everything else about people who stay are kept.
                    let mut a = old(&g.email).unwrap_or_else(|| json!({"email": g.email.trim()}));
                    if !g.name.is_empty() && a["displayName"].is_null() {
                        a["displayName"] = json!(g.name);
                    }
                    if g.resource && a["resource"].is_null() {
                        a["resource"] = json!(true);
                    }
                    a["optional"] = json!(g.optional);
                    a
                });
                b["attendees"] = l.collect();
            }
            Field::Repeat => b["recurrence"] = json!(f.repeat),
            Field::Busy => {
                b["transparency"] = json!(if f.busy == Busy::Free { "transparent" } else { "opaque" });
                b["status"] = json!(if f.busy == Busy::Tentative { "tentative" } else { "confirmed" });
            }
            Field::Private => b["visibility"] = json!(if f.private { "private" } else { "default" }),
            Field::Reminders => {
                b["reminders"] = match &f.reminders {
                    None => json!({"useDefault": true}),
                    Some(l) => {
                        // InWatch does not show reminders by mail, so it must not remove them either.
                        let mail = now.and_then(|n| n["reminders"]["overrides"].as_array()).into_iter().flatten();
                        let mail = mail.filter(|r| r["method"] == "email").cloned();
                        let l: Vec<Value> = l.iter().map(|m| json!({"method": "popup", "minutes": m})).chain(mail).take(5).collect();
                        json!({"useDefault": false, "overrides": l})
                    }
                };
            }
            Field::Online => {
                b["conferenceData"] = if f.online {
                    json!({"createRequest": {"requestId": key, "conferenceSolutionKey": {"type": "hangoutsMeet"}}})
                } else {
                    Value::Null
                };
            }
        }
    }
    b
}
fn updates(n: Notify) -> (&'static str, &'static str) {
    // Never left out: Google would then tell only some of the guests (CAL-4).
    ("sendUpdates", if n == Notify::Everyone { "all" } else { "none" })
}

/// A place in Google's list: where the changes start, and the page within them.
#[derive(Default)]
struct At {
    sync: String,
    page: String,
}
impl At {
    fn read(p: Option<&Position>) -> Self {
        let v: Value = p.and_then(|p| serde_json::from_str(p.as_str()).ok()).unwrap_or_default();
        At { sync: text(&v["sync"]), page: text(&v["page"]) }
    }
    fn write(&self) -> Option<Position> {
        // A place without either would start over without anyone noticing (SYNC-1).
        if self.sync.is_empty() && self.page.is_empty() {
            None
        } else {
            Position::new(&json!({"sync": self.sync, "page": self.page}).to_string())
        }
    }
}

impl CalendarProvider for GoogleCalendar {
    fn traits(&self) -> Traits {
        Traits::default()
    }

    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        let (mut out, mut page) = (vec![], String::new());
        loop {
            let mut q = vec![("maxResults", "250")];
            if !page.is_empty() {
                q.push(("pageToken", &page));
            }
            let v = self.get(&["users", "me", "calendarList"], &q, Priority::Urgent).await?;
            let l = v["items"].as_array().ok_or(Error::BadAnswer("no calendars".into()))?;
            for c in l.iter().filter(|c| c["deleted"] != true) {
                let role = c["accessRole"].as_str().unwrap_or("");
                let zone = c["timeZone"].as_str().filter(|z| known(z).is_some()).unwrap_or("UTC");
                out.push(RemoteCalendar {
                    remote_id: c["id"].as_str().ok_or(Error::BadAnswer("a calendar without an ID".into()))?.into(),
                    name: c["summaryOverride"].as_str().or(c["summary"].as_str()).unwrap_or("").into(),
                    color: text(&c["backgroundColor"]),
                    zone: zone.into(),
                    main: c["primary"] == true,
                    own: role == "owner",
                    can_edit: matches!(role, "owner" | "writer"),
                    reminders: c["defaultReminders"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|r| r["method"] == "popup")
                        .filter_map(|r| r["minutes"].as_i64())
                        .collect(),
                });
            }
            page = text(&v["nextPageToken"]);
            if page.is_empty() {
                return Ok(out);
            }
        }
    }

    async fn changes(&self, c: &Target, since: Option<&Position>, _window: (i64, i64)) -> Result<Changes> {
        let at = At::read(since);
        let mut q = vec![("maxResults", "250"), ("singleEvents", "false")];
        if !at.sync.is_empty() {
            q.push(("syncToken", &at.sync));
        }
        if !at.page.is_empty() {
            q.push(("pageToken", &at.page));
        }
        let v = match self.get(&["calendars", &c.remote_id, "events"], &q, Priority::Recent).await {
            Err(Error::Server(410 | 400)) if since.is_some() => return Err(Error::PositionRejected),
            r => r?,
        };
        let l = v["items"].as_array().ok_or(Error::BadAnswer("no events".into()))?;
        let items = l.iter().map(|e| {
            let id = text(&e["id"]);
            match event(e, &c.zone) {
                Ok(Some(e)) => Change::Changed(Box::new(e)),
                Ok(None) => Change::Gone(id),
                Err(why) => Change::Unreadable(id, why),
            }
        });
        let items = items.collect();
        let page = text(&v["nextPageToken"]);
        let more = !page.is_empty();
        let next = if more { At { page, ..at } } else { At { sync: text(&v["nextSyncToken"]), page: String::new() } };
        Ok(Changes { items, next: next.write().ok_or(Error::BadAnswer("no sync token".into()))?, more })
    }

    async fn event(&self, c: &Target, id: &str) -> Result<Event> {
        whole(&self.get(&["calendars", &c.remote_id, "events", id], &[], Priority::Send).await?, &c.zone)
    }

    async fn instance(&self, c: &Target, series: &str, original: &When) -> Result<Event> {
        let at = match original {
            When::Day(d) => d.to_string(),
            When::Time { at, .. } => stamp(*at),
        };
        let q = [("originalStart", at.as_str()), ("showDeleted", "true")];
        let v = self.get(&["calendars", &c.remote_id, "events", series, "instances"], &q, Priority::Send).await?;
        let mut e = whole(v["items"].as_array().and_then(|l| l.first()).ok_or(Error::NotFound)?, &c.zone)?;
        e.fields.repeat.clear();
        Ok(e)
    }

    async fn find_created(&self, c: &Target, key: &str) -> Result<Option<Event>> {
        match self.event(c, key).await {
            Ok(e) => Ok(Some(e)),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn create(&self, c: &Target, key: &str, f: &Fields, n: Notify) -> Result<Event> {
        let all: Vec<Field> = Field::ALL.into_iter().filter(|x| *x != Field::Online || f.online).collect();
        let mut b = body(f, &all, None, key);
        // The key is the event's ID, so Google itself refuses a second one.
        b["id"] = json!(key);
        for k in ["start", "end"] {
            b[k].as_object_mut().expect("just written").retain(|_, v| !v.is_null());
        }
        let q = [updates(n), ("conferenceDataVersion", "1")];
        let r = Request { body: Some(&b), version: None };
        match self.call(Method::POST, &["calendars", &c.remote_id, "events"], &q, r, Priority::Send).await {
            Err(Error::Server(409)) => self.event(c, key).await,
            r => whole(&r?, &c.zone),
        }
    }

    async fn update(&self, c: &Target, now: &Event, f: &Fields, changed: &[Field], n: Notify) -> Result<Event> {
        let path = ["calendars", &c.remote_id, "events", &now.remote_id];
        let full = if changed.iter().any(|c| matches!(c, Field::Guests | Field::Reminders)) {
            let v = self.get(&path, &[], Priority::Send).await?;
            if v["etag"] != now.version.as_str() {
                return Err(Error::Server(412));
            }
            Some(v)
        } else {
            None
        };
        let key = crate::compose::new_message_id("");
        let b = body(f, changed, full.as_ref(), key.split('@').next().unwrap_or(&key));
        let q = [updates(n), ("conferenceDataVersion", "1")];
        let r = Request { body: Some(&b), version: Some(&now.version) };
        let e = whole(&self.call(Method::PATCH, &path, &q, r, Priority::Send).await?, &c.zone)?;
        // Google says yes and keeps the old rule when the later part of a series was split off elsewhere.
        if changed.contains(&Field::Repeat) && !Field::Repeat.same(&e.fields, f) {
            return Err(Error::Refused(
                "Google kept the old way of repeating. Its later times may have become an event of their own".into(),
            ));
        }
        Ok(e)
    }

    async fn delete(&self, c: &Target, now: &Event, n: Notify) -> Result<()> {
        let path = ["calendars", &c.remote_id, "events", &now.remote_id];
        let r = Request { body: None, version: Some(&now.version) };
        match self.call(Method::DELETE, &path, &[updates(n)], r, Priority::Send).await {
            Err(Error::Server(410) | Error::NotFound) => Ok(()),
            r => r.map(drop),
        }
    }

    async fn answer(&self, c: &Target, now: &Event, a: Answer, comment: &str, tell: bool) -> Result<()> {
        let path = ["calendars", &c.remote_id, "events", &now.remote_id];
        let v = self.get(&path, &[], Priority::Send).await?;
        let me = v["attendees"].as_array().into_iter().flatten().find(|a| a["self"] == true);
        let mut me = me.cloned().ok_or(Error::Refused("this account is not invited".into()))?;
        me["responseStatus"] = json!(write_answer(a));
        me["comment"] = json!(comment);
        // Says that the other guests are left out on purpose, so they stay as they are.
        let b = json!({"attendeesOmitted": true, "attendees": [me]});
        let q = [updates(if tell { Notify::Everyone } else { Notify::Nobody })];
        self.call(Method::PATCH, &path, &q, Request { body: Some(&b), version: None }, Priority::Send).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_google_sends() {
        let v = json!({"id": "a1", "etag": "\"1\"", "status": "confirmed", "summary": "Plan", "updated": "2026-12-01T10:00:00.000Z",
            "start": {"dateTime": "2026-12-24T09:00:00-05:00", "timeZone": "America/New_York"}, "end": {"dateTime": "2026-12-24T10:00:00-05:00"},
            "organizer": {"email": "boss@example.com"}, "iCalUID": "a1@google.com",
            "attendees": [{"email": "me@example.com", "self": true, "responseStatus": "needsAction"}, {"email": "x@example.com", "optional": true}],
            "conferenceData": {"entryPoints": [{"entryPointType": "phone", "uri": "tel:1"}, {"entryPointType": "video", "uri": "https://meet.google.com/abc"}]},
            "reminders": {"useDefault": false, "overrides": [{"method": "popup", "minutes": 5}, {"method": "email", "minutes": 60}]}});
        let e = event(&v, "Europe/Paris").unwrap().unwrap();
        assert_eq!(e.my_answer, Some(Answer::Waiting));
        assert!(!e.mine && !e.can_edit);
        assert_eq!(e.join.unwrap().service, "Google Meet");
        assert_eq!(e.fields.reminders, Some(vec![5]));
        assert_eq!(e.fields.start, When::local("2026-12-24T09:00".parse().unwrap(), "America/New_York"));
        assert_eq!(e.fields.end, When::Time { at: e.fields.start.index() + 3_600_000, zone: "Europe/Paris".into() });
        // Removed: a whole event, and one time of a series.
        assert!(event(&json!({"id": "a", "status": "cancelled"}), "UTC").unwrap().is_none());
        let one = json!({"id": "a_1", "status": "cancelled", "recurringEventId": "a", "originalStartTime": {"date": "2026-12-24"}});
        assert!(event(&one, "UTC").unwrap().unwrap().removed);
        assert!(event(&json!({"id": "a", "status": "confirmed"}), "UTC").is_err());
    }

    #[test]
    fn an_organizer_who_declined_is_not_busy() {
        let read = |r: &str| {
            let v = json!({"id": "a", "organizer": {"self": true}, "attendees": [{"self": true, "email": "me@example.com", "responseStatus": r}],
                "start": {"dateTime": "2026-12-24T14:00:00Z"}, "end": {"dateTime": "2026-12-24T15:00:00Z"}});
            event(&v, "UTC").unwrap().unwrap().my_answer
        };
        assert_eq!((read("declined"), read("accepted")), (Some(Answer::Declined), None));
    }

    #[test]
    fn a_position_is_never_empty() {
        assert_eq!(At::default().write(), None);
        let p = At { sync: "s".into(), page: "p".into() }.write().unwrap();
        let a = At::read(Some(&p));
        assert_eq!((a.sync.as_str(), a.page.as_str()), ("s", "p"));
    }

    #[test]
    fn keeps_what_it_does_not_show() {
        let now = json!({"attendees": [{"email": "A@example.com", "responseStatus": "accepted", "comment": "ok"}],
            "reminders": {"overrides": [{"method": "email", "minutes": 60}]}});
        let day = When::Day("2026-12-24".parse().unwrap());
        let mut f = Fields::new("t", day.clone(), day);
        f.guests = ["a@example.com", "b@example.com"].map(|e| Guest { email: e.into(), ..Guest::default() }).into();
        f.reminders = Some(vec![10]);
        let b = body(&f, &[Field::Guests, Field::Reminders], Some(&now), "k");
        assert_eq!(b["attendees"][0]["comment"], "ok");
        assert_eq!(b["attendees"][1]["email"], "b@example.com");
        assert_eq!(b["reminders"]["overrides"].as_array().unwrap().len(), 2);
        assert!(b.get("summary").is_none());
    }
}
