//! Microsoft 365: the service works out every time of a series itself and lists those inside a window.
use super::{Answer, Ask, Common, Service, change_along, patch};
use jiff::{
    Timestamp, ToSpan,
    civil::{Date, DateTime, Weekday},
    tz::TimeZone,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const ME: &str = "me@example.net";
const UTC: &str = "outlook.timezone=\"UTC\"";
/// The few zones the tests use. Everything else is refused, as Microsoft refuses names it does not know.
const ZONES: [(&str, &str); 6] = [
    ("UTC", "UTC"),
    ("Eastern Standard Time", "America/New_York"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("GMT Standard Time", "Europe/London"),
    ("India Standard Time", "Asia/Kolkata"),
];
fn zone(v: &Value) -> Option<TimeZone> {
    let n = v.as_str()?;
    TimeZone::get(ZONES.iter().find(|(w, _)| *w == n)?.1).ok()
}
fn time(v: &Value) -> Option<Timestamp> {
    let t: DateTime = v["dateTime"].as_str()?.parse().ok()?;
    Some(zone(&v["timeZone"])?.to_ambiguous_timestamp(t).compatible().unwrap())
}
fn utc(t: Timestamp) -> Value {
    json!({"dateTime": format!("{}.0000000", t.strftime("%Y-%m-%dT%H:%M:%S")), "timeZone": "UTC"})
}

/// What a client was told so far, to work out what is new since then.
struct List {
    calendar: String,
    window: (Timestamp, Timestamp),
    items: Vec<Value>,
    seen: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct Microsoft {
    common: Common,
    pub calendars: Vec<Value>,
    /// Single events and series, by ID.
    events: BTreeMap<String, (String, Value)>,
    /// Changed and removed times of series.
    exceptions: BTreeMap<String, Value>,
    removed: BTreeSet<String>,
    lists: Vec<List>,
    oldest: usize,
    seq: u64,
}

impl Microsoft {
    pub fn new() -> Self {
        let mut m = Microsoft { seq: 1, ..Default::default() };
        m.add_calendar("cal=main", ME, true);
        m.calendars[0]["isDefaultCalendar"] = json!(true);
        m
    }
    pub fn add_calendar(&mut self, id: &str, owner: &str, can_edit: bool) {
        self.calendars.push(json!({"id": id, "name": id, "hexColor": "#884400", "canEdit": can_edit, "isDefaultCalendar": false,
            "owner": {"name": "", "address": owner}}));
    }
    pub fn expire_positions(&mut self) {
        self.oldest = self.lists.len();
    }
    /// The single events and series on a calendar.
    pub fn live(&self, calendar: &str) -> Vec<Value> {
        self.events.values().filter(|(c, _)| c == calendar).map(|(_, v)| self.shown(v)).collect()
    }
    /// An event that someone else organizes and this person is invited to.
    pub fn invite(&mut self, calendar: &str, id: &str, mut v: Value) {
        v["id"] = json!(id);
        v["isOrganizer"] = json!(false);
        v["organizer"] = json!({"emailAddress": {"address": "boss@example.org", "name": "Boss"}});
        if v["responseStatus"].is_null() {
            v["responseStatus"] = json!({"response": "notResponded"});
        }
        v["attendees"] = json!([{"type": "required", "emailAddress": {"address": ME}, "status": {"response": "none"}}]);
        self.put(calendar, v);
    }
    /// The organizer of such an event moves it. This person's copy follows by itself.
    pub fn organizer_moves(&mut self, id: &str, start: Value, end: Value) {
        let (c, mut v) = self.events[id].clone();
        v["start"] = start;
        v["end"] = end;
        self.put(&c, v);
    }

    fn put(&mut self, c: &str, mut v: Value) -> Value {
        self.seq += 1;
        let id = v["id"].as_str().unwrap().to_string();
        self.stamp(&mut v);
        v["type"] = json!(if v["recurrence"].is_object() { "seriesMaster" } else { "singleInstance" });
        self.events.insert(id, (c.into(), v.clone()));
        v
    }
    fn stamp(&mut self, v: &mut Value) {
        self.seq += 1;
        v["@odata.etag"] = json!(format!("W/\"{}\"", self.seq));
        v["lastModifiedDateTime"] = json!(Timestamp::from_millisecond(1_790_000_000_000 + self.seq as i64).unwrap().to_string());
        for (k, x) in [("isOrganizer", json!(true)), ("isCancelled", json!(false)), ("showAs", json!("busy")), ("isAllDay", json!(false))] {
            if v[k].is_null() {
                v[k] = x;
            }
        }
        if v["organizer"].is_null() {
            v["organizer"] = json!({"emailAddress": {"address": ME, "name": "Me"}});
            v["responseStatus"] = json!({"response": "organizer"});
        }
        if v["iCalUId"].is_null() {
            v["iCalUId"] = json!(format!("uid-{}", v["id"].as_str().unwrap()));
        }
        if v["isReminderOn"].is_null() {
            v["isReminderOn"] = json!(true);
            v["reminderMinutesBeforeStart"] = json!(15);
        }
        if v["isOnlineMeeting"] == true && v["onlineMeeting"].is_null() {
            let url = format!("https://teams.microsoft.com/l/meetup-join/{}", self.seq);
            v["onlineMeeting"] = json!({"joinUrl": url});
            let own = v["body"]["content"].as_str().unwrap_or("").to_string();
            v["body"] = json!({"contentType": "html", "content": format!("{own}<div>________________<a href=\"{url}\">Join</a></div>")});
        }
    }
    /// An event as Microsoft gives it by itself. The first start of a time of a series is left out, without
    /// a word, unless a request asks for it by name.
    fn shown(&self, v: &Value) -> Value {
        let mut v = self.full(v);
        v.as_object_mut().unwrap().remove("originalStart");
        v
    }
    /// The answer to a request that may name the properties it wants.
    fn picked(&self, v: &Value, a: &Ask) -> Value {
        let Some(l) = a.q("$select") else { return self.shown(v) };
        let mut v = self.full(v);
        v.as_object_mut().unwrap().retain(|k, _| ["id", "@odata.etag"].contains(&k.as_str()) || l.split(',').any(|x| x == k));
        v
    }
    /// All answers are in UTC, because every request asks for that.
    fn full(&self, v: &Value) -> Value {
        let mut v = v.clone();
        if self.common.faults.garbage_ids.contains(v["id"].as_str().unwrap()) {
            return json!({"id": v["id"], "type": "singleInstance", "subject": 7});
        }
        for (k, z) in [("start", "originalStartTimeZone"), ("end", "originalEndTimeZone")] {
            if v[z].is_null() {
                v[z] = v[k]["timeZone"].clone();
            }
            v[k] = if v["isAllDay"] == true {
                // Whole days have no zone. Microsoft gives their dates as they are.
                json!({"dateTime": format!("{}.0000000", v[k]["dateTime"].as_str().unwrap().split('.').next().unwrap()), "timeZone": "UTC"})
            } else {
                utc(time(&v[k]).unwrap())
            };
        }
        v
    }

    /// Every time of a series up to a date.
    fn dates(v: &Value, until: Date) -> Vec<Date> {
        let (p, r) = (&v["recurrence"]["pattern"], &v["recurrence"]["range"]);
        let start: Date = r["startDate"].as_str().unwrap().parse().unwrap();
        let n = |k: &str| p[k].as_i64().unwrap_or(0);
        let every = n("interval").max(1);
        let days: Vec<Weekday> = p["daysOfWeek"].as_array().into_iter().flatten().map(|d| weekday(d.as_str().unwrap())).collect();
        let end = r["endDate"].as_str().filter(|_| r["type"] == "endDate").map_or(until, |d| d.parse::<Date>().unwrap().min(until));
        let most = r["numberOfOccurrences"].as_i64().filter(|_| r["type"] == "numbered").unwrap_or(i64::MAX);
        let kind = p["type"].as_str().unwrap();
        let first = weekday(p["firstDayOfWeek"].as_str().unwrap_or("sunday"));
        let week = |d: Date| d - i64::from(d.weekday().since(first)).days();
        // One day after the other: slow, but too simple to be wrong.
        let fits = |d: Date| match kind {
            "daily" => start.until(d).unwrap().get_days() as i64 % every == 0,
            "weekly" => days.contains(&d.weekday()) && week(start).until(week(d)).unwrap().get_days() as i64 / 7 % every == 0,
            _ => {
                let months = (d.year() as i64 - start.year() as i64) * 12 + d.month() as i64 - start.month() as i64;
                let right = if kind.ends_with("Monthly") {
                    months % every == 0
                } else {
                    d.month() as i64 == n("month") && (d.year() - start.year()) as i64 % every == 0
                };
                let there = |x: Date| days.contains(&x.weekday());
                right
                    && if kind.starts_with("absolute") {
                        d.day() as i64 == n("dayOfMonth").min(d.days_in_month() as i64)
                    } else {
                        let before = (1..d.day()).filter(|x| there(d.with().day(*x).build().unwrap())).count();
                        let after = (d.day() + 1..=d.days_in_month()).any(|x| there(d.with().day(x).build().unwrap()));
                        there(d)
                            && match p["index"].as_str().unwrap_or("first") {
                                "last" => !after,
                                i => ["first", "second", "third", "fourth"].iter().position(|x| *x == i).unwrap() == before,
                            }
                    }
            }
        };
        start.series(1.day()).take_while(|d| *d <= end).filter(|d| fits(*d)).take(most as usize).collect()
    }
    /// One time of a series as it would be without changes.
    fn occurrence(&self, s: &Value, d: Date) -> Value {
        let mut v = s.clone();
        let local = |k: &str| s[k]["dateTime"].as_str().unwrap().parse::<DateTime>().unwrap();
        let length = time(&s["end"]).unwrap().duration_since(time(&s["start"]).unwrap());
        let z = zone(&s["start"]["timeZone"]).unwrap();
        let start = z.to_ambiguous_timestamp(d.to_datetime(local("start").time())).compatible().unwrap();
        v.as_object_mut().unwrap().remove("recurrence");
        v["id"] = json!(format!("{}.{d}", s["id"].as_str().unwrap()));
        v["type"] = json!("occurrence");
        v["seriesMasterId"] = s["id"].clone();
        v["iCalUId"] = json!(format!("{}-{d}", s["iCalUId"].as_str().unwrap()));
        if s["isAllDay"] == true {
            let days = local("start").date().until(local("end").date()).unwrap();
            v["start"]["dateTime"] = json!(format!("{d}T00:00:00"));
            v["end"]["dateTime"] = json!(format!("{}T00:00:00", d + days));
            v["originalStart"] = json!(format!("{d}T00:00:00Z"));
        } else {
            v["originalStartTimeZone"] = s["start"]["timeZone"].clone();
            v["originalEndTimeZone"] = s["end"]["timeZone"].clone();
            v["start"] = utc(start);
            v["end"] = utc(start + length);
            v["originalStart"] = json!(start.to_string());
        }
        v
    }
    fn one(&self, id: &str) -> Option<(String, Value)> {
        if let Some(e) = self.events.get(id) {
            return Some(e.clone());
        }
        let (series, d) = id.rsplit_once('.')?;
        let (c, s) = self.events.get(series)?;
        let d: Date = d.parse().ok()?;
        if self.removed.contains(id) || !Self::dates(s, d).contains(&d) {
            return None;
        }
        Some((c.clone(), self.exceptions.get(id).cloned().unwrap_or_else(|| self.occurrence(s, d))))
    }
    fn times(&self, s: &Value, w: (Timestamp, Timestamp)) -> Vec<Value> {
        let last = TimeZone::UTC.to_datetime(w.1).date() + 40.days();
        let l = Self::dates(s, last).into_iter().filter_map(|d| {
            let o = self.occurrence(s, d);
            let id = o["id"].as_str().unwrap();
            if self.removed.contains(id) { None } else { Some(self.exceptions.get(id).cloned().unwrap_or(o)) }
        });
        l.filter(|v| time(&v["start"]).unwrap() < w.1 && time(&v["end"]).unwrap() > w.0).collect()
    }
    /// Everything inside a window, as the list of changes describes it.
    fn view(&self, c: &str, w: (Timestamp, Timestamp)) -> Vec<Value> {
        let mut out = vec![];
        for (_, v) in self.events.values().filter(|(k, _)| k == c) {
            if v["type"] == "singleInstance" {
                if time(&v["start"]).unwrap() < w.1 && time(&v["end"]).unwrap() >= w.0 {
                    out.push(self.shown(v));
                }
                continue;
            }
            let l = self.times(v, w);
            if !l.is_empty() {
                out.push(self.shown(v));
            }
            out.extend(l.iter().map(|o| {
                let o = self.shown(o);
                if o["type"] == "exception" {
                    return o;
                }
                // An unchanged time comes without its title, guests or anything else.
                json!({"id": o["id"], "type": "occurrence", "seriesMasterId": o["seriesMasterId"], "start": o["start"], "end": o["end"]})
            }));
        }
        out
    }
    /// Everything inside a window with all its details, and without the series themselves.
    fn list(&self, c: &str, a: &Ask) -> Answer {
        let t = |k: &str| a.q(k).and_then(|t| t.parse::<Timestamp>().ok());
        let (Some(x), Some(y)) = (t("startDateTime"), t("endDateTime")) else {
            return (400, Self::error(400, "ErrorInvalidParameter"));
        };
        let of = |v: &Value| if v["type"] == "singleInstance" { vec![v.clone()] } else { self.times(v, (x, y)) };
        let mut l: Vec<Value> = self.events.values().filter(|(k, _)| k == c).flat_map(|(_, v)| of(v)).collect();
        l.retain(|v| time(&v["start"]).unwrap() < y && time(&v["end"]).unwrap() > x);
        let skip: usize = a.q("$skip").map_or(0, |t| t.parse().unwrap());
        let size = if self.common.faults.page > 0 { self.common.faults.page } else { 250 };
        let mut v = json!({"value": l.iter().skip(skip).take(size).map(|v| self.shown(v)).collect::<Vec<_>>()});
        if skip + size < l.len() {
            let q = format!("startDateTime={x}&endDateTime={y}&$skip={}", skip + size);
            v["@odata.nextLink"] = json!(format!("{}/v1.0/me/calendars/{c}/calendarView?{q}", self.common.url));
        }
        (200, v)
    }
    fn delta(&mut self, c: &str, a: &Ask) -> Answer {
        let e = |c: u16, r: &str| (c, Self::error(c, r));
        if let Some(s) = self.common.faults.broken_links
            && (a.q("$skiptoken").is_some() || a.q("$deltatoken").is_some())
        {
            return e(s, "internalServerError");
        }
        // A list from an earlier run of this server is as unknown as one that Microsoft has forgotten.
        let token = a.q("$skiptoken").or(a.q("$deltatoken"));
        let known = |t: &str| t.split('-').next().and_then(|n| n.parse().ok()).is_some_and(|n: usize| n < self.lists.len());
        if token.is_some_and(|t| !known(t)) {
            return e(410, "syncStateNotFound");
        }
        let (list, from) = if let Some(t) = a.q("$skiptoken") {
            let (l, n) = t.split_once('-').unwrap();
            (l.parse().unwrap(), n.parse().unwrap())
        } else {
            let (w, seen) = if let Some(t) = a.q("$deltatoken") {
                let n: usize = t.parse().unwrap();
                if n < self.oldest {
                    return e(410, "syncStateNotFound");
                }
                (self.lists[n].window, Some(self.lists[n].seen.clone()))
            } else {
                let t = |k: &str| a.q(k).and_then(|t| t.parse::<Timestamp>().ok());
                let (Some(x), Some(y)) = (t("startDateTime"), t("endDateTime")) else { return e(400, "ErrorInvalidParameter") };
                ((x, y), None)
            };
            let all = self.view(c, w);
            if self.common.faults.most > 0 && all.len() > self.common.faults.most {
                return e(500, "ErrorExceededFindCountLimit");
            }
            let now: BTreeMap<String, String> = all.iter().map(|v| (v["id"].as_str().unwrap().into(), v.to_string())).collect();
            let first = seen.is_none();
            let seen = seen.unwrap_or_default();
            let mut items: Vec<Value> = all.into_iter().filter(|v| seen.get(v["id"].as_str().unwrap()) != Some(&v.to_string())).collect();
            if self.common.faults.leave_out_series && !first {
                items.retain(|v| v["type"] != "seriesMaster");
            }
            items.extend(seen.keys().filter(|k| !now.contains_key(*k)).map(|k| json!({"id": k, "@removed": {"reason": "deleted"}})));
            self.lists.push(List { calendar: c.into(), window: w, items, seen: now });
            (self.lists.len() - 1, 0)
        };
        let l = &self.lists[list];
        assert_eq!(l.calendar, c);
        let size = if self.common.faults.page > 0 { self.common.faults.page } else { 100 };
        let to = (from + size).min(l.items.len());
        let link = format!("{}/v1.0/me/calendars/{c}/calendarView/delta", self.common.url);
        let mut v = json!({"value": l.items[from..to]});
        if to < l.items.len() {
            v["@odata.nextLink"] = json!(format!("{link}?$skiptoken={list}-{to}"));
        } else {
            v["@odata.deltaLink"] = json!(format!("{link}?$deltatoken={list}"));
        }
        (200, v)
    }

    fn not_asked() -> Answer {
        let m = "Your request can't be completed. The meeting organizer hasn't requested a response.";
        (400, json!({"error": {"code": "ErrorInvalidRequest", "message": m}}))
    }
    /// One time of a series has to stay on a day between the times before and after it.
    fn crosses(&self, id: &str, v: &Value, to: &Value) -> bool {
        let Some((_, s)) = v["seriesMasterId"].as_str().and_then(|s| self.events.get(s)) else { return false };
        let z = zone(&s["start"]["timeZone"]).unwrap();
        let day = |v: &Value| z.to_datetime(time(v).unwrap()).date();
        let (Some(to), all) =
            (time(to).map(|t| z.to_datetime(t).date()), self.times(s, (Timestamp::MIN, Timestamp::now() + 24_000.hours())))
        else {
            return false;
        };
        let Some(n) = all.iter().position(|o| o["id"] == id) else { return false };
        (n > 0 && to <= day(&all[n - 1]["start"])) || all.get(n + 1).is_some_and(|o| to >= day(&o["start"]))
    }

    fn check(v: &Value) -> Result<(), &'static str> {
        let (Some(a), Some(b)) = (time(&v["start"]), time(&v["end"])) else { return Err("TimeZoneNotSupportedException") };
        if b < a {
            return Err("ErrorInvalidTimeInterval");
        }
        let midnight = |v: &Value| v["dateTime"].as_str().unwrap().contains("T00:00:00");
        if v["isAllDay"] == true && !(midnight(&v["start"]) && midnight(&v["end"]) && b > a) {
            return Err("ErrorInvalidAllDay");
        }
        let r = &v["recurrence"]["range"];
        if v["recurrence"].is_object() {
            let day = v["start"]["dateTime"].as_str().unwrap().split('T').next();
            if r["startDate"].as_str() != day {
                return Err("ErrorRecurrenceStartDate");
            }
            let l = Self::dates(v, day.unwrap().parse::<Date>().unwrap() + 800.days());
            let long = b.duration_since(a);
            if l.windows(2)
                .any(|w| long > (w[1] - w[0]).total((jiff::Unit::Hour, w[0])).map(|h| jiff::SignedDuration::from_hours(h as i64)).unwrap())
            {
                return Err("ErrorOccurrenceTimeSpanTooBig");
            }
            if r["recurrenceTimeZone"].is_string() && zone(&r["recurrenceTimeZone"]).is_none() {
                return Err("TimeZoneNotSupportedException");
            }
        }
        Ok(())
    }
}

impl super::Server<Microsoft> {
    /// Someone changes an event in another program.
    pub fn change(&self, id: &str, body: Value) -> Value {
        self.act("PATCH", id, body)
    }
    /// Someone removes an event in another program.
    pub fn remove(&self, id: &str) -> Value {
        self.act("DELETE", id, Value::Null)
    }
    // IDs may contain a slash.
    fn act(&self, method: &str, id: &str, body: Value) -> Value {
        let a = Ask {
            method,
            path: vec!["me", "events", id],
            query: Default::default(),
            if_match: None,
            prefer: UTC.into(),
            body,
            text: String::new(),
            head: Default::default(),
        };
        let (status, v) = self.lock().answer(&a);
        assert!(status < 300, "{method} {id}: {status} {v}");
        v
    }
}

fn weekday(s: &str) -> Weekday {
    let l = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    Weekday::from_monday_zero_offset(l.iter().position(|d| *d == s).expect("a weekday") as i8).unwrap()
}

impl Service for Microsoft {
    const ROOT: &'static str = "/v1.0/";
    fn common(&mut self) -> &mut Common {
        &mut self.common
    }
    fn error(code: u16, reason: &str) -> Value {
        let _ = code;
        json!({"error": {"code": reason, "message": format!("Microsoft says {reason}")}})
    }

    fn answer(&mut self, a: &Ask) -> Answer {
        let e = |c: u16, r: &str| (c, Self::error(c, r));
        if !a.prefer.contains(UTC) {
            return e(400, "TestExpectsUtc");
        }
        match (a.method, &a.path[..]) {
            ("GET", ["me", "mailboxSettings", "timeZone"]) => (200, json!({"value": "Eastern Standard Time"})),
            ("GET", ["me", "calendars"]) => (200, json!({"value": self.calendars})),
            (_, ["me", "calendars", c, rest @ ..]) => {
                let Some(k) = self.calendars.iter().find(|x| x["id"] == *c) else { return e(404, "ErrorItemNotFound") };
                if a.method == "POST" && k["canEdit"] != true {
                    return e(403, "ErrorAccessDenied");
                }
                match (a.method, rest) {
                    ("GET", ["calendarView", "delta"]) => self.delta(c, a),
                    ("GET", ["calendarView"]) => self.list(c, a),
                    ("GET", ["events"]) => {
                        let f = a.q("$filter").unwrap();
                        let key = f.rsplit("eq '").next().unwrap().trim_end_matches("')");
                        let l = self.events.values().filter(|(k, v)| k == c && v["singleValueExtendedProperties"][0]["value"] == key);
                        (200, json!({"value": l.map(|(_, v)| self.shown(v)).collect::<Vec<_>>()}))
                    }
                    ("POST", ["events"]) => {
                        let mut v = a.body.clone();
                        if v["transactionId"].is_string() && self.events.values().any(|(_, x)| x["transactionId"] == v["transactionId"]) {
                            return e(409, "ErrorDuplicateTransactionId");
                        }
                        if let Err(why) = Self::check(&v) {
                            return e(400, why);
                        }
                        v["id"] = json!(format!("made/{}=", self.seq));
                        let v = self.put(c, v);
                        (201, self.shown(&v))
                    }
                    _ => e(405, "notAllowed"),
                }
            }
            (m, ["me", "events", id, rest @ ..]) => {
                let Some((c, mut v)) = self.one(id) else { return e(404, "ErrorItemNotFound") };
                let time_of_series = v["seriesMasterId"].is_string();
                let guest = v["isOrganizer"] != true;
                match (m, rest) {
                    // These two come only when asked for by name.
                    ("GET", []) if a.q("$select").is_some_and(|s| s.contains("exceptionOccurrences")) => {
                        assert_eq!(a.q("$expand"), Some("exceptionOccurrences"));
                        // Changed times come with their ID and the properties that were asked for, and nothing else.
                        let own = format!("{id}.");
                        let l: Vec<Value> = self
                            .exceptions
                            .range(own.clone()..)
                            .take_while(|(k, _)| k.starts_with(&own))
                            .filter(|(k, _)| !self.removed.contains(*k))
                            .map(|(_, v)| self.picked(v, a))
                            .collect();
                        let gone: Vec<String> = self.removed.iter().filter(|k| k.starts_with(&own)).map(|k| format!("OID.{k}")).collect();
                        (200, json!({"id": id, "cancelledOccurrences": gone, "exceptionOccurrences": l}))
                    }
                    ("GET", []) => (200, self.picked(&v, a)),
                    ("GET", ["instances"]) if self.common.faults.late_times > 0 => {
                        self.common.faults.late_times -= 1;
                        (200, json!({"value": []}))
                    }
                    ("GET", ["instances"]) => {
                        let t = |k: &str| a.q(k).unwrap().parse::<Timestamp>().unwrap();
                        let l = self.times(&v, (t("startDateTime"), t("endDateTime")));
                        (200, json!({"value": l.iter().map(|v| self.picked(v, a)).collect::<Vec<_>>()}))
                    }
                    ("PATCH", []) => {
                        if a.if_match.as_ref().is_some_and(|m| v["@odata.etag"] != m.as_str()) {
                            return e(412, "ErrorIrresolvableConflict");
                        }
                        let own = ["showAs", "sensitivity", "isReminderOn", "reminderMinutesBeforeStart"];
                        if guest && a.body.as_object().unwrap().keys().any(|k| !own.contains(&k.as_str())) {
                            return e(403, "ErrorAccessDenied");
                        }
                        let mut p = a.body.clone();
                        if time_of_series && p["start"].is_object() && self.crosses(id, &v, &p["start"]) {
                            return (
                                400,
                                json!({"error": {"code": "ErrorOccurrenceCrossingBoundary",
                                "message": "Modified occurrence is crossing or overlapping adjacent occurrence."}}),
                            );
                        }
                        if p.get("recurrence").is_some_and(|r| r.is_object()) {
                            v.as_object_mut().unwrap().remove("recurrence");
                        }
                        if p["start"].is_object() || p["recurrence"].is_object() {
                            // Even a rule that only ends sooner brings back every changed and removed time.
                            let own = format!("{id}.");
                            self.exceptions.retain(|k, _| !k.starts_with(&own));
                            self.removed.retain(|k| !k.starts_with(&own));
                        }
                        if p["start"].is_object() {
                            for z in ["originalStartTimeZone", "originalEndTimeZone"] {
                                v.as_object_mut().unwrap().remove(z);
                            }
                        }
                        if let Some(b) = p["body"]["content"].as_str()
                            && v["isOnlineMeeting"] == true
                            && !b.contains(v["onlineMeeting"]["joinUrl"].as_str().unwrap())
                        {
                            p["isOnlineMeeting"] = json!(false);
                            p["onlineMeeting"] = Value::Null;
                        }
                        let before = v.clone();
                        patch(&mut v, &p);
                        if let Err(why) = Self::check(&v) {
                            return e(400, why);
                        }
                        let v = if time_of_series {
                            v["type"] = json!("exception");
                            self.stamp(&mut v);
                            self.exceptions.insert(id.to_string(), v.clone());
                            v
                        } else {
                            let own = format!("{id}.");
                            let l: Vec<_> =
                                self.exceptions.iter().filter(|(k, _)| k.starts_with(&own)).map(|(k, x)| (k.clone(), x.clone())).collect();
                            for (k, mut x) in l {
                                if change_along(&mut x, &p, &before, &v, false) {
                                    self.stamp(&mut x);
                                    self.exceptions.insert(k, x);
                                }
                            }
                            self.put(&c, v)
                        };
                        (200, self.shown(&v))
                    }
                    ("DELETE", []) | ("POST", ["cancel" | "decline"]) => {
                        if (rest == ["cancel"]) == guest && !rest.is_empty() {
                            return e(400, "ErrorInvalidRequest");
                        }
                        if v["responseRequested"] == false && a.body["sendResponse"] == true {
                            return Self::not_asked();
                        }
                        if time_of_series {
                            self.exceptions.remove(*id);
                            self.removed.insert(id.to_string());
                        } else {
                            self.events.remove(*id);
                        }
                        (if rest.is_empty() { 204 } else { 202 }, Value::Null)
                    }
                    ("POST", [what @ ("accept" | "tentativelyAccept")]) => {
                        if !guest {
                            return e(400, "ErrorInvalidRequest");
                        }
                        if v["responseRequested"] == false && a.body["sendResponse"] == true {
                            return Self::not_asked();
                        }
                        v["responseStatus"] = json!({"response": if *what == "accept" { "accepted" } else { "tentativelyAccepted" }});
                        v["showAs"] = json!(if *what == "accept" { "busy" } else { "tentative" });
                        if time_of_series {
                            v["type"] = json!("exception");
                            self.stamp(&mut v);
                            self.exceptions.insert(id.to_string(), v);
                        } else {
                            self.put(&c, v);
                        }
                        (202, Value::Null)
                    }
                    _ => e(405, "notAllowed"),
                }
            }
            _ => e(404, "notFound"),
        }
    }
}
