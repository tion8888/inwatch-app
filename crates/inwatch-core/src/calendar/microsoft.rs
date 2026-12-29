//! Microsoft 365 calendars, through the Graph connection that mail uses as well.
//!
//! Microsoft works out the times of a series itself and lists every one inside a window of dates. Those
//! are what InWatch shows. A listed time carries only its start and end, and the rest is in the series.
use super::{
    Answer, Busy, CalendarProvider, Change, Changes, Event, Field, Fields, Guest, Kind, Notify, RemoteCalendar, Target, Traits, When,
    links, repeat,
    time::{DAY, moment, tz, wall, zone_from, zone_to_windows},
};
use crate::{
    graph::{Call, Graph, Method},
    provider::{Error, Position, Priority, Result},
};
use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, fmt::Write};

/// Marks events made here, so that one whose answer was lost can be found again.
const MARK: &str = "String {6f1a5c0e-3f1b-4c57-9d53-0a4e0c1b7a52} Name InWatchKey";

/// Make the [`Graph`] with [`Graph::beside`] the one for mail, because they share Microsoft's limits.
pub struct MicrosoftCalendar(Graph);

impl MicrosoftCalendar {
    pub fn new(graph: Graph) -> Self {
        MicrosoftCalendar(graph)
    }
    fn call(&self, m: Method, path: &str, p: Priority) -> Call<'_> {
        self.0.call(m, path, p).prefer("outlook.timezone=\"UTC\"")
    }
    pub(super) fn get(&self, path: &str, p: Priority) -> Call<'_> {
        self.call(Method::GET, path, p)
    }

    /// The first start of every changed time of a series, by the ID of the time.
    async fn first_starts(&self, series: &str, p: Priority) -> Result<HashMap<String, Value>> {
        let c = self.get(&format!("me/events/{}", safe(series)), p);
        let c = c.query("$select", "id,type,start,originalStart,exceptionOccurrences").query("$expand", "exceptionOccurrences");
        let v = c.json().await?;
        let l = v["exceptionOccurrences"].as_array().into_iter().flatten();
        Ok(l.filter(|e| first_start(e).is_some()).map(|e| (text(&e["id"]), e["originalStart"].clone())).collect())
    }

    /// Adds the first starts that a list of changes leaves out. Without them nobody could tell which time of
    /// its series a moved time is.
    async fn add_first_starts(&self, l: &mut [Value]) -> Result<()> {
        let mut known: HashMap<String, HashMap<String, Value>> = HashMap::new();
        for e in l.iter_mut().filter(|e| e["type"] == "exception" && first_start(e).is_none()) {
            let (id, Some(series)) = (text(&e["id"]), e["seriesMasterId"].as_str()) else { continue };
            if !known.contains_key(series) {
                known.insert(series.into(), if_readable(self.first_starts(series, Priority::Recent).await)?.unwrap_or_default());
            }
            let first = match known[series].get(&id) {
                Some(t) => Some(t.clone()),
                None => {
                    let c = self.get(&format!("me/events/{}", safe(&id)), Priority::Recent).query("$select", "id,originalStart");
                    if_readable(c.json().await)?.map(|mut v: Value| v["originalStart"].take())
                }
            };
            if let Some(t) = first {
                e["originalStart"] = t;
            }
        }
        Ok(())
    }
}

/// Where a list of changes goes on. Microsoft refuses a window with more than about 1000 entries, counting every time of
/// each series, so a full calendar is listed in parts. Each has a link of its own.
#[derive(Serialize, Deserialize)]
struct Reading {
    /// A complete listing is under way. Only then can a part be split: a new part does not tell what is gone.
    listing: bool,
    at: usize,
    parts: Vec<Part>,
}
#[derive(Serialize, Deserialize)]
struct Part {
    from: i64,
    to: i64,
    link: Option<String>,
}
impl Reading {
    fn start((from, to): (i64, i64)) -> Self {
        Reading { listing: true, at: 0, parts: vec![Part { from, to, link: None }] }
    }
    fn read(p: &Position, (from, to): (i64, i64)) -> Result<Self> {
        // Before there were parts, only the link was kept.
        if p.as_str().starts_with("http") {
            return Ok(Reading { listing: false, at: 0, parts: vec![Part { from, to, link: Some(p.as_str().into()) }] });
        }
        serde_json::from_str(p.as_str()).ok().filter(|r: &Reading| r.at < r.parts.len()).ok_or(Error::PositionRejected)
    }
    /// Halves the part that is being read. A single day cannot be split.
    fn split(&mut self) -> bool {
        let Part { from, to, .. } = self.parts[self.at];
        let middle = (from + (to - from) / 2) / DAY * DAY;
        if middle <= from || middle >= to {
            return false;
        }
        let halves = [(from, middle), (middle, to)].map(|(from, to)| Part { from, to, link: None });
        self.parts.splice(self.at..=self.at, halves);
        true
    }
    fn position(&self) -> Result<Position> {
        let s = serde_json::to_string(self).map_err(|e| Error::BadAnswer(e.to_string()))?;
        Position::new(&s).ok_or(Error::BadAnswer("an empty link".into()))
    }
}

/// IDs may contain characters that mean something in an address.
pub(super) fn safe(id: &str) -> String {
    id.bytes().fold(String::new(), |mut s, b| {
        if b.is_ascii_alphanumeric() || b"-_.~=".contains(&b) {
            s.push(b as char);
        } else {
            let _ = write!(s, "%{b:02X}");
        }
        s
    })
}
fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}
fn words(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn utc(v: &Value) -> Option<i64> {
    // Every request asks for UTC. Anything else would put events at the wrong time.
    let zone = v["timeZone"].as_str().unwrap_or("UTC");
    let t: DateTime = v["dateTime"].as_str()?.trim_end_matches('Z').parse().ok()?;
    Some(moment(t, &if zone.eq_ignore_ascii_case("UTC") { TimeZone::UTC } else { tz(&zone_from(zone)?) }))
}
fn day(ms: i64) -> When {
    When::Day(wall(ms, &TimeZone::UTC).date())
}
fn local(t: DateTime) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%S").to_string()
}
fn stamp(ms: i64) -> String {
    local(wall(ms, &TimeZone::UTC)) + "Z"
}

fn person(v: &Value) -> (String, String) {
    (text(&v["emailAddress"]["address"]), text(&v["emailAddress"]["name"]))
}
fn answer(v: &Value) -> Answer {
    match v["response"].as_str() {
        Some("accepted" | "organizer") => Answer::Accepted,
        Some("tentativelyAccepted") => Answer::Tentative,
        Some("declined") => Answer::Declined,
        _ => Answer::Waiting,
    }
}

const DAYS: [(&str, &str); 7] =
    [("monday", "MO"), ("tuesday", "TU"), ("wednesday", "WE"), ("thursday", "TH"), ("friday", "FR"), ("saturday", "SA"), ("sunday", "SU")];
const TURNS: [(&str, i32); 5] = [("first", 1), ("second", 2), ("third", 3), ("fourth", 4), ("last", -1)];

/// Turns Microsoft's pattern into an iCalendar rule.
fn rule(v: &Value) -> std::result::Result<String, String> {
    let (p, r) = (&v["pattern"], &v["range"]);
    let kind = p["type"].as_str().unwrap_or("");
    let n = |k: &str| p[k].as_i64().unwrap_or(0);
    let mut out = match kind {
        "daily" => "RRULE:FREQ=DAILY",
        "weekly" => "RRULE:FREQ=WEEKLY",
        "absoluteMonthly" | "relativeMonthly" => "RRULE:FREQ=MONTHLY",
        "absoluteYearly" | "relativeYearly" => "RRULE:FREQ=YEARLY",
        _ => return Err(format!("Microsoft sent a repeat pattern InWatch does not know: {kind}")),
    }
    .to_string();
    if n("interval") > 1 {
        out += &format!(";INTERVAL={}", n("interval"));
    }
    if kind.ends_with("Yearly") {
        out += &format!(";BYMONTH={}", n("month"));
    }
    let days: Vec<&str> =
        words(&p["daysOfWeek"]).filter_map(|d| DAYS.iter().find(|(l, _)| l.eq_ignore_ascii_case(d)).map(|(_, s)| *s)).collect();
    if kind.starts_with("absolute") {
        // In a month without this day, Microsoft uses the last one. iCalendar would skip the month.
        out += &match n("dayOfMonth") {
            d @ 29..=31 => format!(";BYMONTHDAY={};BYSETPOS=-1", (28..=d).map(|d| d.to_string()).collect::<Vec<_>>().join(",")),
            d => format!(";BYMONTHDAY={d}"),
        };
    } else if kind.starts_with("relative") {
        let turn = TURNS.iter().find(|(t, _)| p["index"].as_str().unwrap_or("first").eq_ignore_ascii_case(t)).map_or(1, |(_, n)| *n);
        match days[..] {
            [] => return Err("Microsoft sent a repeat pattern without its weekdays".into()),
            [d] => out += &format!(";BYDAY={turn}{d}"),
            _ => out += &format!(";BYDAY={};BYSETPOS={turn}", days.join(",")),
        }
    } else if kind == "weekly" && !days.is_empty() {
        let first = p["firstDayOfWeek"].as_str().unwrap_or("sunday");
        let first = DAYS.iter().find(|(l, _)| l.eq_ignore_ascii_case(first)).map_or("SU", |(_, s)| s);
        out += &format!(";BYDAY={};WKST={first}", days.join(","));
    }
    match r["type"].as_str() {
        Some("endDate") => {
            let d: Date =
                r["endDate"].as_str().and_then(|d| d.parse().ok()).ok_or("Microsoft sent an unreadable end of a repeat pattern")?;
            out += &d.strftime(";UNTIL=%Y%m%d").to_string();
        }
        Some("numbered") => out += &format!(";COUNT={}", r["numberOfOccurrences"].as_i64().unwrap_or(1)),
        _ => {}
    }
    Ok(out)
}

/// Turns an iCalendar rule into Microsoft's pattern, or says that Microsoft has no such pattern.
fn pattern(f: &Fields) -> std::result::Result<Value, String> {
    let no = || "Microsoft calendars cannot repeat an event in this way".to_string();
    let [line] = &f.repeat[..] else { return Err(no()) };
    let line = line.to_uppercase();
    let p: HashMap<&str, &str> = line.strip_prefix("RRULE:").ok_or_else(no)?.split(';').filter_map(|p| p.split_once('=')).collect();
    let known = ["FREQ", "INTERVAL", "COUNT", "UNTIL", "WKST", "BYDAY", "BYMONTHDAY", "BYMONTH", "BYSETPOS"];
    if p.keys().any(|k| !known.contains(k)) {
        return Err(no());
    }
    let first = f.start.wall().date();
    let interval: i64 = p.get("INTERVAL").map_or(Ok(1), |i| i.parse()).map_err(|_| no())?;
    let long = |c: &str| DAYS.iter().find(|(_, s)| *s == c).map(|(l, _)| *l).ok_or_else(no);
    let turn = |n: &str| TURNS.iter().find(|(_, t)| n.trim_start_matches('+').parse() == Ok(*t)).map(|(l, _)| *l).ok_or_else(no);
    let freq = *p.get("FREQ").ok_or_else(no)?;
    let mut o = json!({"interval": interval});
    match freq {
        "DAILY" if !line.contains("BY") => o["type"] = json!("daily"),
        "WEEKLY" if !p.contains_key("BYSETPOS") && !p.contains_key("BYMONTHDAY") && !p.contains_key("BYMONTH") => {
            let own = repeat::code(first.weekday());
            let days: std::result::Result<Vec<_>, _> = p.get("BYDAY").unwrap_or(&own).split(',').map(long).collect();
            o["type"] = json!("weekly");
            o["daysOfWeek"] = json!(days?);
            o["firstDayOfWeek"] = json!(long(p.get("WKST").unwrap_or(&"MO"))?);
        }
        "MONTHLY" | "YEARLY" => {
            let kind = if freq == "MONTHLY" { "Monthly" } else { "Yearly" };
            if freq == "YEARLY" {
                o["month"] = json!(p.get("BYMONTH").map_or(Ok(i64::from(first.month())), |m| m.parse()).map_err(|_| no())?);
            } else if p.contains_key("BYMONTH") {
                return Err(no());
            }
            if let Some(d) = p.get("BYDAY") {
                if p.contains_key("BYMONTHDAY") {
                    return Err(no());
                }
                o["type"] = json!(format!("relative{kind}"));
                let (index, days) = match p.get("BYSETPOS") {
                    Some(n) => (turn(n)?, d.split(',').map(long).collect::<std::result::Result<Vec<_>, _>>()?),
                    None if d.contains(',') || d.len() < 3 => return Err(no()),
                    None => (turn(&d[..d.len() - 2])?, vec![long(&d[d.len() - 2..])?]),
                };
                (o["index"], o["daysOfWeek"]) = (json!(index), json!(days));
            } else {
                o["type"] = json!(format!("absolute{kind}"));
                let d = match (p.get("BYMONTHDAY"), p.get("BYSETPOS")) {
                    (None, None) => i64::from(first.day()),
                    (Some(d), None) => d.parse().ok().filter(|d| (1..=31).contains(d)).ok_or_else(no)?,
                    // "The last of 28, 29, 30": how `rule` writes a day that short months lack.
                    (Some(d), Some(&"-1")) if d.starts_with("28,") => d.rsplit(',').next().and_then(|d| d.parse().ok()).ok_or_else(no)?,
                    _ => return Err(no()),
                };
                o["dayOfMonth"] = json!(d);
            }
        }
        _ => return Err(no()),
    }
    let mut r = json!({"type": "noEnd", "startDate": first.to_string()});
    if let Some(c) = p.get("COUNT") {
        r["type"] = json!("numbered");
        r["numberOfOccurrences"] = json!(c.parse::<i64>().map_err(|_| no())?);
    } else if p.contains_key("UNTIL") {
        // Microsoft counts the whole last day, so name the day of the last time that really happens.
        let last = repeat::last(&f.start, &f.repeat)?.ok_or("This repeating event would never happen")?;
        r["type"] = json!("endDate");
        r["endDate"] = json!(last.wall().date().to_string());
    }
    if let When::Time { at, zone } = &f.start {
        r["recurrenceTimeZone"] = json!(zone_to_windows(zone, *at).unwrap_or(zone));
    }
    Ok(json!({"pattern": o, "range": r}))
}

/// Everything that `event` reads. Microsoft gives the first start of a time of a series only when asked for
/// it by name, and then nothing else that is not named. Its lists of changes take no such wishes.
const PARTS: &str = "id,type,subject,start,end,isAllDay,originalStart,originalStartTimeZone,originalEndTimeZone,seriesMasterId,iCalUId,\
lastModifiedDateTime,isCancelled,isOrganizer,organizer,responseStatus,attendees,webLink,location,body,showAs,sensitivity,isReminderOn,\
reminderMinutesBeforeStart,isOnlineMeeting,onlineMeeting,onlineMeetingUrl,recurrence,transactionId";

/// An event that is gone or closed must not keep the others from being shown.
fn if_readable<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Err(Error::NotFound | Error::Refused(_) | Error::Server(400..=499)) => Ok(None),
        r => r.map(Some),
    }
}

fn first_start(v: &Value) -> Option<Timestamp> {
    v["originalStart"].as_str()?.parse().ok()
}

fn event(v: &Value) -> std::result::Result<Event, String> {
    let id = v["id"].as_str().ok_or("an event without an ID")?;
    let kind = match v["type"].as_str() {
        Some("seriesMaster") => Kind::Series,
        Some("occurrence") => Kind::Occurrence,
        Some("exception") => Kind::Exception,
        _ => Kind::Single,
    };
    let (a, b) = (utc(&v["start"]).ok_or("an event without a start")?, utc(&v["end"]).ok_or("an event without an end")?);
    let zone_of = |v: &Value| v.as_str().and_then(zone_from);
    let zone =
        zone_of(&v["recurrence"]["range"]["recurrenceTimeZone"]).or_else(|| zone_of(&v["originalStartTimeZone"])).unwrap_or("UTC".into());
    let end_zone = zone_of(&v["originalEndTimeZone"]).unwrap_or_else(|| zone.clone());
    let all_day = v["isAllDay"] == true;
    let (start, end) =
        if all_day { (day(a), day(b)) } else { (When::Time { at: a, zone: zone.clone() }, When::Time { at: b, zone: end_zone }) };
    let series = v["seriesMasterId"].as_str().filter(|_| matches!(kind, Kind::Occurrence | Kind::Exception)).map(str::to_string);
    let original = series.as_ref().map(|_| match first_start(v) {
        Some(t) if all_day => day(t.as_millisecond()),
        Some(t) => When::Time { at: t.as_millisecond(), zone },
        None => start.clone(),
    });
    let mine = v["isOrganizer"] == true;
    let guests: Vec<Guest> = v["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| {
            let (email, name) = person(g);
            Guest { email, name, optional: g["type"] == "optional", resource: g["type"] == "resource", answer: answer(&g["status"]) }
        })
        .collect();
    let online = &v["onlineMeeting"]["joinUrl"];
    Ok(Event {
        remote_id: id.into(),
        kind,
        version: text(&v["@odata.etag"]),
        updated: v["lastModifiedDateTime"].as_str().and_then(|t| t.parse::<Timestamp>().ok()).map_or(0, |t| t.as_millisecond()),
        uid: text(&v["iCalUId"]),
        series,
        original,
        removed: false,
        called_off: v["isCancelled"] == true,
        organizer: person(&v["organizer"]).0,
        mine,
        my_answer: match v["responseStatus"]["response"].as_str() {
            _ if mine => None,
            None | Some("none" | "organizer") => None,
            _ => Some(answer(&v["responseStatus"])),
        },
        can_edit: mine,
        join: links::given(online.as_str().or(v["onlineMeetingUrl"].as_str()).unwrap_or("")),
        web_link: text(&v["webLink"]),
        made_by: text(&v["transactionId"]),
        fields: Fields {
            title: text(&v["subject"]),
            start,
            end,
            place: text(&v["location"]["displayName"]),
            notes: text(&v["body"]["content"]),
            guests,
            repeat: if v["recurrence"].is_object() { vec![rule(&v["recurrence"])?] } else { vec![] },
            busy: match v["showAs"].as_str() {
                Some("free") => Busy::Free,
                Some("tentative") => Busy::Tentative,
                Some("oof") => Busy::Away,
                Some("workingElsewhere") => Busy::Elsewhere,
                _ => Busy::Busy,
            },
            private: matches!(v["sensitivity"].as_str(), Some("private" | "confidential")),
            reminders: Some(if v["isReminderOn"] == true {
                v["reminderMinutesBeforeStart"].as_i64().into_iter().collect()
            } else {
                vec![]
            }),
            online: v["isOnlineMeeting"] == true,
        },
    })
}

fn write_when(w: &When, zone: &str) -> Value {
    match w {
        // Whole days belong to the mailbox's own zone, or other programs would show parts of two days.
        When::Day(d) => json!({"dateTime": format!("{d}T00:00:00"), "timeZone": zone_to_windows(zone, 0).unwrap_or("UTC")}),
        When::Time { at, zone } => match zone_to_windows(zone, *at) {
            Some(z) => json!({"dateTime": local(wall(*at, &tz(zone))), "timeZone": z}),
            None => json!({"dateTime": local(wall(*at, &TimeZone::UTC)), "timeZone": "UTC"}),
        },
    }
}

/// The part of the notes that Teams added. Without it, the meeting would no longer be online.
fn meeting_part(notes: &str) -> &str {
    let line = notes.find("__________").unwrap_or(0);
    &notes[notes[..line].rfind("<div").unwrap_or(line)..]
}

fn body(f: &Fields, changed: &[Field], now: Option<&Event>, zone: &str) -> std::result::Result<Value, String> {
    let mut b = json!({});
    for c in changed {
        match c {
            Field::Title => b["subject"] = json!(f.title),
            Field::Time => {
                b["isAllDay"] = json!(f.start.is_day());
                b["start"] = write_when(&f.start, zone);
                b["end"] = write_when(&f.end, zone);
            }
            Field::Place => b["location"] = json!({"displayName": f.place}),
            Field::Notes => {
                let mut notes = f.notes.clone();
                if let Some((n, j)) = now.and_then(|n| Some((n, n.join.as_ref()?))).filter(|(n, _)| n.fields.online)
                    && !notes.contains(&j.url)
                {
                    notes += meeting_part(&n.fields.notes);
                }
                b["body"] = json!({"contentType": "html", "content": notes});
            }
            Field::Guests => {
                let l = f.guests.iter().map(|g| {
                    let kind = if g.resource {
                        "resource"
                    } else if g.optional {
                        "optional"
                    } else {
                        "required"
                    };
                    json!({"type": kind, "emailAddress": {"address": g.email.trim(), "name": g.name}})
                });
                b["attendees"] = l.collect();
            }
            Field::Repeat => b["recurrence"] = if f.repeat.is_empty() { Value::Null } else { pattern(f)? },
            Field::Busy => {
                b["showAs"] = json!(match f.busy {
                    Busy::Busy => "busy",
                    Busy::Free => "free",
                    Busy::Tentative => "tentative",
                    Busy::Away => "oof",
                    Busy::Elsewhere => "workingElsewhere",
                });
            }
            Field::Private => b["sensitivity"] = json!(if f.private { "private" } else { "normal" }),
            // Without a choice, the mailbox's own default applies.
            Field::Reminders => {
                if let Some(l) = &f.reminders {
                    b["isReminderOn"] = json!(!l.is_empty());
                    if let Some(m) = l.iter().max() {
                        b["reminderMinutesBeforeStart"] = json!(m);
                    }
                }
            }
            Field::Online if f.online => {
                b["isOnlineMeeting"] = json!(true);
                b["onlineMeetingProvider"] = json!("teamsForBusiness");
            }
            Field::Online if now.is_some() => {
                return Err("Microsoft cannot remove the online meeting from an event. Make a new event without one.".into());
            }
            Field::Online => {}
        }
    }
    // A series starts on the first day of its rule, so they change together.
    if now.is_some_and(|n| n.kind == Kind::Series) && changed.contains(&Field::Time) && !f.repeat.is_empty() {
        b["recurrence"] = pattern(f)?;
    }
    Ok(b)
}

impl CalendarProvider for MicrosoftCalendar {
    fn traits(&self) -> Traits {
        Traits { lists_times: true, always_tells: true, forgets_times: true }
    }

    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        let zone = self.get("me/mailboxSettings/timeZone", Priority::Urgent).json().await.ok();
        let zone = zone.and_then(|v| zone_from(v["value"].as_str()?)).unwrap_or("UTC".into());
        let (mut all, mut path) = (vec![], "me/calendars".to_string());
        loop {
            let mut c = self.get(&path, Priority::Urgent);
            if !path.contains("://") {
                c = c.query("$top", "100");
            }
            let mut v = c.json().await?;
            match v["value"].take() {
                Value::Array(l) => all.extend(l),
                _ => return Err(Error::BadAnswer("no calendars".into())),
            }
            match v["@odata.nextLink"].as_str() {
                Some(n) => path = n.into(),
                None => break,
            }
        }
        let owner = |c: &Value| text(&c["owner"]["address"]).to_lowercase();
        let me = all.iter().find(|c| c["isDefaultCalendar"] == true).map(owner);
        let one = |c: &Value| {
            Ok(RemoteCalendar {
                remote_id: c["id"].as_str().ok_or(Error::BadAnswer("a calendar without an ID".into()))?.into(),
                name: text(&c["name"]),
                color: text(&c["hexColor"]),
                zone: zone.clone(),
                main: c["isDefaultCalendar"] == true,
                own: me.as_ref() == Some(&owner(c)),
                can_edit: c["canEdit"] == true,
                reminders: vec![],
            })
        };
        all.iter().map(one).collect()
    }

    async fn changes(&self, c: &Target, since: Option<&Position>, window: (i64, i64)) -> Result<Changes> {
        let mut now = since.map_or_else(|| Ok(Reading::start(window)), |p| Reading::read(p, window))?;
        let part = &now.parts[now.at];
        let old = part.link.is_some();
        let call = match &part.link {
            Some(l) => self.get(l, Priority::Recent),
            None => self
                .get(&format!("me/calendars/{}/calendarView/delta", safe(&c.remote_id)), Priority::Recent)
                .query("startDateTime", &stamp(part.from))
                .query("endDateTime", &stamp(part.to)),
        };
        // With several parts, each removal is one more request, and all of a page has to fit into one minute.
        let size = if now.parts.len() == 1 { "odata.maxpagesize=100" } else { "odata.maxpagesize=40" };
        let mut v = match call.prefer(size).json().await {
            // A link that Microsoft gave earlier and no longer understands.
            Err(Error::Server(400) | Error::NotFound) if old => return Err(Error::PositionRejected),
            Err(Error::TooMany) if !now.listing => return Err(Error::PositionRejected),
            Err(Error::TooMany) if now.split() => return Ok(Changes { items: vec![], next: now.position()?, more: true }),
            r => r?,
        };
        self.add_first_starts(v["value"].as_array_mut().ok_or(Error::BadAnswer("no events".into()))?).await?;
        let mut items = vec![];
        for e in v["value"].as_array().into_iter().flatten() {
            let id = text(&e["id"]);
            let read = |e: &Value| match event(e) {
                Ok(e) => Change::Changed(Box::new(e)),
                Err(why) => Change::Unreadable(id.clone(), why),
            };
            items.push(if !e["@removed"].is_object() {
                read(e)
            } else if now.parts.len() == 1 {
                Change::Gone(id)
            } else {
                // It may only have moved to another part.
                let c = self.get(&format!("me/events/{}", safe(&id)), Priority::Recent).query("$select", PARTS);
                match c.json().await {
                    Ok(e) => read(&e),
                    Err(Error::NotFound) => Change::Gone(id),
                    Err(e) => return Err(e),
                }
            });
        }
        let (link, done) = match (v["@odata.nextLink"].as_str(), v["@odata.deltaLink"].as_str()) {
            (Some(n), _) => (n, false),
            (None, Some(d)) => (d, true),
            _ => return Err(Error::BadAnswer("no link to continue from".into())),
        };
        if link.is_empty() {
            return Err(Error::BadAnswer("an empty link".into()));
        }
        let at = now.at;
        now.parts[at].link = Some(link.into());
        now.at += usize::from(done);
        let more = now.at < now.parts.len();
        if !more {
            (now.at, now.listing) = (0, false);
        }
        Ok(Changes { items, next: now.position()?, more })
    }

    async fn event(&self, _: &Target, id: &str) -> Result<Event> {
        let c = self.get(&format!("me/events/{}", safe(id)), Priority::Send).query("$select", PARTS);
        event(&c.json().await?).map_err(Error::BadAnswer)
    }

    async fn instance(&self, c: &Target, series: &str, original: &When) -> Result<Event> {
        let at = original.index();
        let v = self
            .get(&format!("me/events/{}/instances", safe(series)), Priority::Send)
            .query("startDateTime", &stamp(at - DAY))
            .query("endDateTime", &stamp(at + 2 * DAY))
            .query("$top", "100")
            .query("$select", PARTS)
            .json()
            .await?;
        let l = v["value"].as_array().ok_or(Error::BadAnswer("no events".into()))?;
        let it = |e: &Event| e.original.as_ref().is_some_and(|o| o.key() == original.key());
        if let Some(e) = l.iter().filter_map(|e| event(e).ok()).find(it) {
            return Ok(e);
        }
        // It may have moved to another week.
        let same = |v: &Value| {
            let t = first_start(&json!({"originalStart": v})).map(|t| t.as_millisecond());
            t.is_some_and(|t| if let When::Day(_) = original { day(t) == *original } else { t == at })
        };
        let first = self.first_starts(series, Priority::Send).await?;
        let id = first.iter().find(|(_, v)| same(v)).ok_or(Error::NotFound)?.0;
        self.event(c, id).await
    }

    async fn changed_times(&self, c: &Target, series: &Event) -> Result<Vec<Event>> {
        let v = self
            .get(&format!("me/events/{}", safe(&series.remote_id)), Priority::Send)
            .query("$select", &format!("{PARTS},cancelledOccurrences,exceptionOccurrences"))
            .query("$expand", "exceptionOccurrences")
            .json()
            .await?;
        let mut all = vec![];
        for e in v["exceptionOccurrences"].as_array().into_iter().flatten() {
            // Without its first start, nobody could tell which time this is.
            match event(e) {
                Ok(e2) if first_start(e).is_some() => all.push(e2),
                _ => match self.event(c, e["id"].as_str().ok_or(Error::BadAnswer("a changed time without an ID".into()))?).await {
                    Err(Error::NotFound) => {} // Removed meanwhile.
                    r => all.push(r?),
                },
            }
        }
        let start = &series.fields.start;
        let removed = words(&v["cancelledOccurrences"]).map(|id| {
            // "OID.<series>.<day>"
            let d: Date =
                id.rsplit('.').next().and_then(|d| d.parse().ok()).ok_or(Error::BadAnswer("a removed time without its day".into()))?;
            let original = match start {
                When::Day(_) => When::Day(d),
                When::Time { zone, .. } => When::local(d.to_datetime(start.wall().time()), zone),
            };
            Ok(Event { removed: true, ..series.at_time(&series.fields, &original) })
        });
        removed.chain(all.into_iter().map(Ok)).collect()
    }

    async fn find_created(&self, c: &Target, key: &str) -> Result<Option<Event>> {
        let filter = format!("singleValueExtendedProperties/Any(ep: ep/id eq '{MARK}' and ep/value eq '{key}')");
        let path = format!("me/calendars/{}/events", safe(&c.remote_id));
        let v = self.get(&path, Priority::Send).query("$filter", &filter).json().await?;
        let l = v["value"].as_array().ok_or(Error::BadAnswer("no events".into()))?;
        l.first().map(event).transpose().map_err(Error::BadAnswer)
    }

    async fn create(&self, c: &Target, key: &str, f: &Fields, _: Notify) -> Result<Event> {
        let all: Vec<Field> = Field::ALL.into_iter().filter(|x| *x != Field::Repeat || !f.repeat.is_empty()).collect();
        let mut b = body(f, &all, None, &c.zone).map_err(Error::Refused)?;
        // Microsoft ignores a second request with the same ID. The mark is there to look it up.
        b["transactionId"] = json!(key);
        b["singleValueExtendedProperties"] = json!([{"id": MARK, "value": key}]);
        let path = format!("me/calendars/{}/events", safe(&c.remote_id));
        match self.call(Method::POST, &path, Priority::Send).json_body(&b).json().await {
            Err(Error::Server(409)) => self.find_created(c, key).await?.ok_or(Error::NoAnswer),
            r => event(&r?).map_err(Error::BadAnswer),
        }
    }

    async fn update(&self, c: &Target, now: &Event, f: &Fields, changed: &[Field], _: Notify) -> Result<Event> {
        let b = body(f, changed, Some(now), &c.zone).map_err(Error::Refused)?;
        let mut r = self.call(Method::PATCH, &format!("me/events/{}", safe(&now.remote_id)), Priority::Send).json_body(&b);
        if !now.version.is_empty() {
            r = r.header("if-match", &now.version);
        }
        match r.json().await {
            Err(Error::Refused(m)) if m.contains("adjacent occurrence") => Err(Error::Refused(
                "Microsoft does not let one time of a repeating event move to the day of the time before or after it, or past it".into(),
            )),
            r => {
                let v = r?;
                let mut e = event(&v).map_err(Error::BadAnswer)?;
                if first_start(&v).is_none() && now.original.is_some() {
                    e.original = now.original.clone();
                }
                Ok(e)
            }
        }
    }

    async fn delete(&self, _: &Target, now: &Event, _: Notify) -> Result<()> {
        let path = format!("me/events/{}", safe(&now.remote_id));
        // Guests get a proper cancellation.
        let r = if now.mine && !now.fields.guests.is_empty() {
            self.call(Method::POST, &format!("{path}/cancel"), Priority::Send).json_body(&json!({"comment": ""})).json().await
        } else {
            self.call(Method::DELETE, &path, Priority::Send).json().await
        };
        r.map(drop)
    }

    async fn answer(&self, _: &Target, now: &Event, a: Answer, comment: &str, tell: bool) -> Result<()> {
        let what = match a {
            Answer::Accepted => "accept",
            Answer::Tentative => "tentativelyAccept",
            Answer::Declined => "decline",
            Answer::Waiting => return Err(Error::Refused("an answer cannot be taken back at Microsoft".into())),
        };
        let path = format!("me/events/{}/{what}", safe(&now.remote_id));
        let send = async |tell: bool| {
            let b = json!({"comment": comment, "sendResponse": tell});
            self.call(Method::POST, &path, Priority::Send).json_body(&b).json().await.map(drop)
        };
        match send(tell).await {
            // The organizer switched answers off. Then the answer can only be noted here.
            Err(Error::Refused(m)) if tell && m.contains("requested a response") => send(false).await,
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(start: &str, rule: &str) -> Fields {
        let s = When::local(start.parse().unwrap(), "America/New_York");
        let mut f = Fields::new("t", s.clone(), s);
        f.repeat = vec![rule.into()];
        f
    }

    #[test]
    fn repeat_patterns_survive_the_way_there_and_back() {
        for r in [
            "RRULE:FREQ=DAILY",
            "RRULE:FREQ=DAILY;INTERVAL=3;COUNT=5",
            "RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE;WKST=SU",
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=15",
            "RRULE:FREQ=MONTHLY;BYDAY=2TU",
            "RRULE:FREQ=MONTHLY;BYDAY=-1FR",
            "RRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1",
            "RRULE:FREQ=YEARLY;BYMONTH=6;BYMONTHDAY=9",
            "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
        ] {
            assert_eq!(rule(&pattern(&fields("2026-06-09T09:00", r)).unwrap()).unwrap(), r);
        }
        assert_eq!(
            rule(&pattern(&fields("2026-06-09T09:00", "RRULE:FREQ=WEEKLY")).unwrap()).unwrap(),
            "RRULE:FREQ=WEEKLY;BYDAY=TU;WKST=MO"
        );
        for r in [
            "RRULE:FREQ=MONTHLY;BYMONTHDAY=1,15",
            "RRULE:FREQ=HOURLY",
            "RRULE:FREQ=YEARLY;BYWEEKNO=3",
            "RRULE:FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13",
        ] {
            assert!(pattern(&fields("2026-06-09T09:00", r)).is_err(), "{r}");
        }
    }

    #[test]
    fn a_window_is_split_down_to_single_days() {
        let mut r = Reading::start((0, 3 * DAY));
        assert!(r.split());
        let l = |r: &Reading| r.parts.iter().map(|p| (p.from / DAY, p.to / DAY)).collect::<Vec<_>>();
        assert_eq!(l(&r), [(0, 1), (1, 3)]);
        assert!(!r.split());
        r.at = 1;
        assert!(r.split());
        assert_eq!(l(&r), [(0, 1), (1, 2), (2, 3)]);
        let again = Reading::read(&r.position().unwrap(), (5, 6)).unwrap();
        assert!(again.listing && again.at == 1 && l(&again) == l(&r));
        // The link that earlier versions kept.
        let old = Reading::read(&Position::new("https://graph.example/delta?x=1").unwrap(), (0, DAY)).unwrap();
        assert!(!old.listing && old.parts[0].link.as_deref() == Some("https://graph.example/delta?x=1"));
        assert_eq!(Reading::read(&Position::new("nonsense").unwrap(), (0, DAY)).err(), Some(Error::PositionRejected));
    }

    #[test]
    fn a_series_cut_short_ends_the_day_before() {
        // Cut just before 9:00 on the 12th. Microsoft counts whole days, so the 12th must not be named.
        let p = pattern(&fields("2026-06-09T09:00", "RRULE:FREQ=DAILY;UNTIL=20260612T125959Z")).unwrap();
        assert_eq!(p["range"]["endDate"], "2026-06-11");
        assert_eq!(p["range"]["recurrenceTimeZone"], "Eastern Standard Time");
    }

    #[test]
    fn reads_what_microsoft_sends() {
        let v = json!({"id": "A=", "@odata.etag": "W/\"1\"", "type": "singleInstance", "subject": "Plan", "isOrganizer": false,
            "start": {"dateTime": "2026-12-24T14:00:00.0000000", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-24T15:00:00.0000000", "timeZone": "UTC"},
            "originalStartTimeZone": "Eastern Standard Time", "responseStatus": {"response": "notResponded"}, "showAs": "tentative",
            "isOnlineMeeting": true, "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/meetup-join/1"}});
        let e = event(&v).unwrap();
        assert_eq!(e.fields.start, When::local("2026-12-24T09:00".parse().unwrap(), "America/New_York"));
        assert_eq!((e.my_answer, e.fields.busy, e.can_edit), (Some(Answer::Waiting), Busy::Tentative, false));
        assert_eq!(e.join.unwrap().service, "Microsoft Teams");
        let day = json!({"id": "B", "isAllDay": true, "start": {"dateTime": "2026-12-24T00:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-25T00:00:00.0000000", "timeZone": "UTC"}, "originalStartTimeZone": "Tokyo Standard Time"});
        assert_eq!(event(&day).unwrap().fields.start, When::Day("2026-12-24".parse().unwrap()));
        assert!(event(&json!({"id": "C"})).is_err());
    }

    #[test]
    fn editing_the_notes_keeps_the_teams_part() {
        let notes = "<p>Old</p><div>__________________<br><a href=\"https://teams.microsoft.com/l/meetup-join/1\">Join</a></div>";
        let mut now = event(&json!({"id": "A", "isOrganizer": true, "start": {"dateTime": "2026-12-24T14:00:00"}, "end": {"dateTime": "2026-12-24T15:00:00"},
            "body": {"content": notes}, "isOnlineMeeting": true, "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/meetup-join/1"}})).unwrap();
        let mut f = now.fields.clone();
        f.notes = "<p>New</p>".into();
        let b = body(&f, &[Field::Notes], Some(&now), "UTC").unwrap();
        let c = b["body"]["content"].as_str().unwrap();
        assert!(c.starts_with("<p>New</p><div>___") && c.contains("meetup-join") && !c.contains("Old"), "{c}");
        now.join = None;
        assert_eq!(body(&f, &[Field::Notes], Some(&now), "UTC").unwrap()["body"]["content"], "<p>New</p>");
    }
}
