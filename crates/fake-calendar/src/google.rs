//! Google Calendar: series are rules, and every change has a place in one long list.
use super::{Answer, Ask, Common, Service, change_along, patch};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ME: &str = "me@example.com";

#[derive(Default)]
pub struct Google {
    common: Common,
    pub calendars: Vec<Value>,
    /// By calendar and ID, with its place in the list of changes.
    events: BTreeMap<(String, String), (u64, Value)>,
    seq: u64,
    oldest: u64,
}

impl Google {
    pub fn new() -> Self {
        let mut g = Google { seq: 1000, ..Default::default() };
        g.add_calendar(ME, "owner", "America/New_York");
        g.calendars[0]["primary"] = json!(true);
        g
    }
    pub fn add_calendar(&mut self, id: &str, role: &str, zone: &str) {
        self.calendars.push(json!({"id": id, "summary": id, "accessRole": role, "timeZone": zone, "backgroundColor": "#336699",
            "defaultReminders": [{"method": "popup", "minutes": 10}]}));
    }
    /// Every sync token handed out so far stops working.
    pub fn expire_positions(&mut self) {
        self.seq += 1;
        self.oldest = self.seq;
    }
    /// What is on a calendar now, without removed events.
    pub fn live(&self, calendar: &str) -> Vec<&Value> {
        self.events.iter().filter(|((c, _), (_, v))| c == calendar && v["status"] != "cancelled").map(|(_, (_, v))| v).collect()
    }
    /// An event that someone else organizes and this person is invited to.
    pub fn invite(&mut self, calendar: &str, id: &str, mut v: Value) {
        v["id"] = json!(id);
        v["organizer"] = json!({"email": "boss@example.org"});
        v["attendees"] = json!([{"email": "boss@example.org", "organizer": true, "responseStatus": "accepted"},
            {"email": ME, "self": true, "responseStatus": "needsAction"}]);
        self.put(calendar, v);
    }

    /// Puts an event on a calendar that this person may only read.
    pub fn put_on(&mut self, calendar: &str, id: &str, mut v: Value) {
        v["id"] = json!(id);
        self.put(calendar, v);
    }
    pub fn clear_writes(&mut self) {
        self.common.writes.clear();
    }

    fn put(&mut self, c: &str, mut v: Value) -> Value {
        self.seq += 1;
        let id = v["id"].as_str().unwrap().to_string();
        v["etag"] = json!(format!("\"{}\"", self.seq));
        v["updated"] = json!(Timestamp::from_millisecond(1_790_000_000_000 + self.seq as i64).unwrap().to_string());
        v["kind"] = json!("calendar#event");
        let default = |v: &mut Value, k: &str, x: Value| {
            if v[k].is_null() {
                v[k] = x;
            }
        };
        default(&mut v, "status", json!("confirmed"));
        default(&mut v, "iCalUID", json!(format!("{}@google.com", id.split('_').next().unwrap())));
        default(&mut v, "organizer", json!({"email": ME, "self": true}));
        default(&mut v, "htmlLink", json!(format!("https://calendar.google.com/calendar/event?eid={id}")));
        default(&mut v, "reminders", json!({"useDefault": true}));
        if let Some(r) = v["conferenceData"].get("createRequest").cloned() {
            let url = format!("https://meet.google.com/{}", r["requestId"].as_str().unwrap());
            v["conferenceData"] = json!({"conferenceId": "x", "entryPoints": [{"entryPointType": "video", "uri": url}]});
            v["hangoutLink"] = json!(url);
        }
        for a in v["attendees"].as_array_mut().into_iter().flatten() {
            if a["responseStatus"].is_null() {
                a["responseStatus"] = json!("needsAction");
            }
        }
        self.events.insert((c.into(), id), (self.seq, v.clone()));
        v
    }

    fn list(&self, c: &str, a: &Ask) -> Answer {
        let (mut from, mut after) = (0, 0);
        if let Some(t) = a.q("syncToken") {
            let Ok(n) = t.parse() else { return (400, Self::error(400, "invalid")) };
            (from, after) = (n, n);
            if n < self.oldest {
                return (410, Self::error(410, "fullSyncRequired"));
            }
        }
        if let Some(t) = a.q("pageToken") {
            let Some((f, p)) = t.split_once('-') else { return (400, Self::error(400, "invalid")) };
            (from, after) = (f.parse().unwrap(), p.parse().unwrap());
        }
        let mut l: Vec<&(u64, Value)> = self.events.iter().filter(|((k, _), (s, _))| k == c && *s > after).map(|(_, v)| v).collect();
        l.sort_by_key(|v| v.0);
        if from == 0 {
            l.retain(|(_, v)| v["status"] != "cancelled" || v["recurringEventId"].is_string());
        }
        let size = if self.common.faults.page > 0 { self.common.faults.page } else { 250 };
        let more = l.len() > size;
        l.truncate(size);
        let items: Vec<Value> = l.iter().map(|(_, v)| self.shown(v)).collect();
        let mut v = json!({"items": items});
        if more {
            v["nextPageToken"] = json!(format!("{from}-{}", l[size - 1].0));
        } else {
            v["nextSyncToken"] = json!(self.seq.to_string());
        }
        (200, v)
    }
    /// Every single time in a range, with the rules worked out, as `singleEvents` asks for.
    fn view(&self, c: &str, a: &Ask) -> Answer {
        let t = |k: &str| a.q(k).and_then(|t| t.parse::<Timestamp>().ok()).map(|t| t.as_millisecond());
        let (Some(from), Some(to)) = (t("timeMin"), t("timeMax")) else { return (400, Self::error(400, "required")) };
        let mut l = vec![];
        for ((_, id), (_, v)) in self.events.iter().filter(|((k, _), _)| k == c) {
            if v["recurrence"].as_array().is_some_and(|r| !r.is_empty()) && v["status"] != "cancelled" {
                l.extend(times(v).iter().filter_map(|at| self.time_of(c, &format!("{id}_{at}"), true)));
            } else if v["recurringEventId"].is_null() {
                l.push(v.clone());
            }
        }
        let ms = |v: &Value| match v["date"].as_str() {
            Some(d) => format!("{d}T00:00:00Z").parse::<Timestamp>().unwrap().as_millisecond(),
            None => v["dateTime"].as_str().unwrap().parse::<Timestamp>().unwrap().as_millisecond(),
        };
        l.retain(|v| v["status"] != "cancelled" && ms(&v["start"]) < to && ms(&v["end"]) > from);
        let skip: usize = a.q("pageToken").map_or(0, |t| t.parse().unwrap());
        let size = if self.common.faults.page > 0 { self.common.faults.page } else { 2500 };
        let mut v = json!({"items": l.iter().skip(skip).take(size).collect::<Vec<_>>()});
        if skip + size < l.len() {
            v["nextPageToken"] = json!((skip + size).to_string());
        }
        (200, v)
    }
    fn shown(&self, v: &Value) -> Value {
        if self.common.faults.garbage_ids.contains(v["id"].as_str().unwrap()) {
            return json!({"id": v["id"], "status": "confirmed", "start": {"dateTime": "soon"}});
        }
        if v["status"] == "cancelled" {
            // Google leaves out everything else.
            let mut o = json!({"id": v["id"], "status": "cancelled", "etag": v["etag"], "kind": v["kind"], "updated": v["updated"]});
            for k in ["recurringEventId", "originalStartTime"].iter().filter(|k| v[**k].is_object() || v[**k].is_string()) {
                o[*k] = v[*k].clone();
            }
            return o;
        }
        v.clone()
    }

    /// One time of a series, whether or not it was ever changed.
    fn instance(&self, c: &str, id: &str) -> Option<Value> {
        self.time_of(c, id, false)
    }
    /// `known` says that the rule gives this time, so that it need not be worked out again.
    fn time_of(&self, c: &str, id: &str, known: bool) -> Option<Value> {
        let key = |i: &str| (c.to_string(), i.to_string());
        if let Some((_, v)) = self.events.get(&key(id)) {
            return Some(v.clone());
        }
        let (series, at) = id.rsplit_once('_')?;
        let (_, s) = self.events.get(&key(series)).filter(|(_, s)| s["recurrence"].is_array() && s["status"] != "cancelled")?;
        if !known && !times(s).iter().any(|t| t == at) {
            return None;
        }
        let mut v = s.clone();
        v.as_object_mut().unwrap().remove("recurrence");
        v["id"] = json!(id);
        v["recurringEventId"] = json!(series);
        let time = |t: &Value| t["dateTime"].as_str().map(|t| t.parse::<Timestamp>().unwrap());
        match time(&s["start"]) {
            Some(start) => {
                let length = time(&s["end"]).unwrap().duration_since(start);
                let at = jiff::civil::DateTime::strptime("%Y%m%dT%H%M%SZ", at).ok()?;
                let at = TimeZone::UTC.to_timestamp(at).ok()?;
                v["start"]["dateTime"] = json!(at.to_string());
                v["end"]["dateTime"] = json!((at + length).to_string());
            }
            None => {
                let day = |v: &Value| v["date"].as_str().unwrap().parse::<jiff::civil::Date>().unwrap();
                let length = day(&s["start"]).until(day(&s["end"])).unwrap();
                let at = jiff::civil::Date::strptime("%Y%m%d", at).ok()?;
                v["start"]["date"] = json!(at.to_string());
                v["end"]["date"] = json!((at + length).to_string());
            }
        }
        v["originalStartTime"] = v["start"].clone();
        Some(v)
    }
    fn drop_exceptions(&mut self, c: &str, series: &str) {
        self.events.retain(|(k, _), (_, v)| k != c || v["recurringEventId"] != series);
    }
}

/// The times of a series, written as they appear in the IDs. Unlike InWatch, this hands the zone to the
/// rule library.
fn times(v: &Value) -> Vec<String> {
    let day = v["start"]["date"].as_str();
    let start = match day {
        Some(d) => format!("DTSTART:{}T000000Z", d.replace('-', "")),
        None => {
            let zone = v["start"]["timeZone"].as_str().unwrap();
            let t = v["start"]["dateTime"].as_str().unwrap().parse::<Timestamp>().unwrap();
            format!("DTSTART;TZID={zone}:{}", TimeZone::get(zone).unwrap().to_datetime(t).strftime("%Y%m%dT%H%M%S"))
        }
    };
    let rules = v["recurrence"].as_array().unwrap().iter().map(|r| r.as_str().unwrap());
    let all: Vec<_> = std::iter::once(start.as_str()).chain(rules).map(str::to_string).collect();
    let set = crate::series(&all);
    let form = if day.is_some() { "%Y%m%d" } else { "%Y%m%dT%H%M%SZ" };
    set.all(2000).dates.iter().map(|t| t.with_timezone(&chrono::Utc).format(form).to_string()).collect()
}

/// The rules for a save that Google's reference names.
fn right(v: &Value) -> bool {
    let (a, b) = (&v["start"], &v["end"]);
    let day = a["date"].is_string();
    let time = |v: &Value| v["dateTime"].as_str().and_then(|t| t.parse::<Timestamp>().ok());
    let order = if day { b["date"].as_str() > a["date"].as_str() } else { time(a).is_some() && time(b) >= time(a) };
    let rules: Vec<&str> = v["recurrence"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let until = rules.iter().filter_map(|r| r.split("UNTIL=").nth(1)?.split(';').next());
    let reminders: Vec<i64> =
        v["reminders"]["overrides"].as_array().into_iter().flatten().map(|r| r["minutes"].as_i64().unwrap_or(-1)).collect();
    order
        && (rules.is_empty() || day || (a["timeZone"].is_string() && b["timeZone"].is_string()))
        && !rules.iter().any(|r| r.starts_with("DTSTART") || r.starts_with("DTEND"))
        && until.map(|u| u.len()).all(|n| n == if day { 8 } else { 16 })
        && reminders.len() <= 5
        && reminders.iter().all(|m| (0..=40320).contains(m))
}

impl Service for Google {
    const ROOT: &'static str = "/calendar/v3/";
    fn common(&mut self) -> &mut Common {
        &mut self.common
    }
    fn error(code: u16, reason: &str) -> Value {
        json!({"error": {"code": code, "message": reason, "errors": [{"reason": reason}]}})
    }

    fn answer(&mut self, a: &Ask) -> Answer {
        let e = |c: u16, r: &str| (c, Self::error(c, r));
        if a.path == ["users", "me", "calendarList"] {
            return (200, json!({"items": self.calendars}));
        }
        let ["calendars", c, "events", rest @ ..] = &a.path[..] else { return e(404, "notFound") };
        let Some(role) = self.calendars.iter().find(|x| x["id"] == *c).map(|c| c["accessRole"].as_str().unwrap().to_string()) else {
            return e(404, "notFound");
        };
        if a.method != "GET" && role != "owner" && role != "writer" {
            return e(403, "requiredAccessLevel");
        }
        match (a.method, rest) {
            ("GET", []) if a.q("singleEvents") == Some("true") => self.view(c, a),
            ("GET", []) => self.list(c, a),
            ("GET", [id]) => match self.instance(c, id) {
                Some(v) => (200, self.shown(&v)),
                None => e(404, "notFound"),
            },
            ("GET", [id, "instances"]) => {
                let at = a.q("originalStart").unwrap();
                let at = at.replace(['-', ':'], "");
                let l: Vec<Value> = self.instance(c, &format!("{id}_{at}")).into_iter().collect();
                (200, json!({"items": l}))
            }
            ("POST", []) => {
                let mut v = a.body.clone();
                let id = v["id"].as_str().map_or(format!("made{}", self.seq), str::to_string);
                if id.len() < 5 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'v').contains(&b)) {
                    return e(400, "invalid");
                }
                if self.events.contains_key(&(c.to_string(), id.clone())) {
                    return e(409, "duplicate");
                }
                if v["start"].is_null() || v["end"].is_null() {
                    return e(400, "required");
                }
                if !right(&v) {
                    return e(400, "invalid");
                }
                v["id"] = json!(id);
                (200, self.put(c, v))
            }
            ("PATCH" | "DELETE", [id]) => {
                let Some(mut v) = self.instance(c, id) else { return e(404, "notFound") };
                if v["status"] == "cancelled" {
                    return e(410, "deleted");
                }
                if a.if_match.as_ref().is_some_and(|m| v["etag"] != m.as_str()) {
                    return e(412, "conditionNotMet");
                }
                if a.method == "DELETE" {
                    self.drop_exceptions(c, id);
                    v["status"] = json!("cancelled");
                    self.put(c, v);
                    return (204, Value::Null);
                }
                let mine = v["organizer"]["self"] == true;
                let shared = ["attendees", "attendeesOmitted", "reminders", "transparency", "visibility", "status"];
                if !mine && a.body.as_object().unwrap().keys().any(|k| !shared.contains(&k.as_str())) {
                    return e(403, "forbiddenForNonOrganizer");
                }
                if a.body["start"].is_object() {
                    self.drop_exceptions(c, id);
                } else if let Some(r) = a.body["recurrence"].as_array() {
                    // Changed times after the new end go away. Earlier ones stay.
                    let until = r.iter().filter_map(|l| l.as_str()?.split("UNTIL=").nth(1)?.split(';').next()).next();
                    if let Some(u) = until.map(str::to_string) {
                        let after = |k: &str| k.rsplit_once('_').is_some_and(|(s, at)| s == *id && at > u.as_str());
                        self.events.retain(|(k, i), _| k != c || !after(i));
                    }
                }
                let mut p = a.body.clone();
                if p["attendeesOmitted"] == true {
                    // Only this person's own answer. The others stay.
                    let own = p["attendees"][0].clone();
                    let mut l = v["attendees"].clone();
                    for g in l.as_array_mut().unwrap().iter_mut().filter(|g| g["self"] == true) {
                        patch(g, &own);
                    }
                    p["attendees"] = l;
                    p.as_object_mut().unwrap().remove("attendeesOmitted");
                }
                if self.common.faults.keep_rules {
                    p.as_object_mut().unwrap().remove("recurrence");
                }
                let before = v.clone();
                patch(&mut v, &p);
                if !right(&v) {
                    return e(400, "invalid");
                }
                if v["conferenceData"].is_null() {
                    v.as_object_mut().unwrap().remove("hangoutLink");
                }
                let changed = |x: &Value| x["recurringEventId"] == *id && x["status"] != "cancelled";
                let l: Vec<Value> =
                    self.events.iter().filter(|((k, _), (_, x))| k == c && changed(x)).map(|(_, (_, x))| x.clone()).collect();
                for mut x in l {
                    if change_along(&mut x, &p, &before, &v, true) {
                        self.put(c, x);
                    }
                }
                (200, self.put(c, v))
            }
            _ => e(405, "notAllowed"),
        }
    }
}
