//! An independent comparison of the local calendars with what the service itself shows. It only reads.
//!
//! Every service can list every single time in a range, with repeating events worked out on its side. This reads those lists with code of its own, so that it can catch mistakes in sync, in the
//! rules and in the time zones. What it reports says nothing about what the events are.
use super::{
    Answer, Busy, CalendarProvider, Changes, Event, Field, Fields, Item, Kind, Notify, RemoteCalendar, Target, Traits, When,
    caldav::CaldavCalendar,
    google::GoogleCalendar,
    ics::Block,
    microsoft::{MicrosoftCalendar, safe},
    repeat,
    store::{ROW, row},
    time::DAY,
};
use crate::{
    provider::{Error, Position, Priority, Result},
    store::Store,
};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
};

/// Passes on every question and refuses every change, so that a check can never write anything.
pub struct ReadOnly<P>(pub P);

fn never<T>() -> Result<T> {
    Err(Error::Refused("this check only reads".into()))
}
impl<P: CalendarProvider> CalendarProvider for ReadOnly<P> {
    fn traits(&self) -> Traits {
        self.0.traits()
    }
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        self.0.calendars().await
    }
    async fn changes(&self, c: &Target, since: Option<&Position>, window: (i64, i64)) -> Result<Changes> {
        self.0.changes(c, since, window).await
    }
    async fn event(&self, c: &Target, id: &str) -> Result<Event> {
        self.0.event(c, id).await
    }
    async fn instance(&self, c: &Target, series: &str, original: &When) -> Result<Event> {
        self.0.instance(c, series, original).await
    }
    async fn changed_times(&self, c: &Target, series: &Event) -> Result<Vec<Event>> {
        self.0.changed_times(c, series).await
    }
    async fn find_created(&self, c: &Target, key: &str) -> Result<Option<Event>> {
        self.0.find_created(c, key).await
    }
    async fn create(&self, _: &Target, _: &str, _: &Fields, _: Notify) -> Result<Event> {
        never()
    }
    async fn update(&self, _: &Target, _: &Event, _: &Fields, _: &[Field], _: Notify) -> Result<Event> {
        never()
    }
    async fn delete(&self, _: &Target, _: &Event, _: Notify) -> Result<()> {
        never()
    }
    async fn answer(&self, _: &Target, _: &Event, _: Answer, _: &str, _: bool) -> Result<()> {
        never()
    }
}

/// One entry in a calendar, reduced to what is compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Milliseconds since 1970. Whole days count from midnight UTC.
    starts: i64,
    ends: i64,
    day: bool,
    /// Unknown if the service keeps it to itself.
    pub(super) title: Option<String>,
    place: String,
    free: bool,
    answer: Option<Answer>,
    guests: BTreeSet<String>,
    called_off: bool,
    online: bool,
    /// The series this belongs to.
    series: Option<String>,
    /// This time of the series was never changed on its own.
    plain: bool,
}
type Slot = (i64, i64, bool);
impl Shown {
    fn slot(&self) -> Slot {
        (self.starts, self.ends, self.day)
    }
    /// What differs from the local copy, apart from the time.
    fn unlike(&self, here: &Shown) -> Vec<&'static str> {
        let all = [
            ("title", self.title.as_ref().is_some_and(|t| Some(t) != here.title.as_ref())),
            ("place", self.place != here.place),
            ("free or busy", self.free != here.free),
            ("answer", self.answer != here.answer),
            ("guests", self.guests != here.guests),
            ("called off", self.called_off != here.called_off),
            // InWatch also finds links in the text, so it may well know more.
            ("meeting link", self.online && !here.online),
        ];
        all.into_iter().filter(|(_, d)| *d).map(|(n, _)| n).collect()
    }
    fn mark(&self) -> u32 {
        let mut h = DefaultHasher::new();
        (self.starts, &self.title).hash(&mut h);
        h.finish() as u32
    }
}

/// A service that can list what it shows.
pub trait Listed: CalendarProvider {
    fn listed(&self, c: &Target, from: i64, to: i64) -> impl Future<Output = Result<Vec<Shown>>> + Send;
    /// What the service says about the times of a series around one of them, for finding faults.
    fn explain(&self, _series: &str, _around: i64) -> impl Future<Output = String> + Send {
        async { String::new() }
    }
}

fn stamp(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default()
}
fn midnight(d: &str) -> Option<i64> {
    let t = d.get(..10)?.parse::<Date>().ok()?.at(0, 0, 0, 0);
    Some(TimeZone::UTC.to_timestamp(t).ok()?.as_millisecond())
}
fn odd() -> Error {
    Error::BadAnswer("an event that cannot be compared".into())
}
fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").trim().to_string()
}
fn array(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn from_google(v: &Value) -> Option<Shown> {
    let time = |v: &Value| match v["date"].as_str() {
        Some(d) => midnight(d),
        None => Some(v["dateTime"].as_str()?.parse::<Timestamp>().ok()?.as_millisecond()),
    };
    let me = array(&v["attendees"]).find(|a| a["self"] == true).and_then(|a| a["responseStatus"].as_str());
    let organizer = v["organizer"].is_null() || v["organizer"]["self"] == true;
    let answer = match me {
        Some("declined") => Some(Answer::Declined),
        None => None,
        Some(_) if organizer => None,
        Some("accepted") => Some(Answer::Accepted),
        Some("tentative") => Some(Answer::Tentative),
        Some(_) => Some(Answer::Waiting),
    };
    Some(Shown {
        starts: time(&v["start"])?,
        ends: time(&v["end"])?,
        day: v["start"]["date"].is_string(),
        title: v["summary"].as_str().map(|t| t.trim().into()),
        place: text(&v["location"]),
        free: v["transparency"] == "transparent" || v["eventType"] == "workingLocation",
        answer,
        guests: array(&v["attendees"]).map(|a| text(&a["email"]).to_lowercase()).collect(),
        called_off: false,
        online: v["hangoutLink"].is_string(),
        series: v["recurringEventId"].as_str().map(str::to_string),
        plain: v["originalStartTime"]["dateTime"] == v["start"]["dateTime"],
    })
}
impl Listed for GoogleCalendar {
    async fn listed(&self, c: &Target, from: i64, to: i64) -> Result<Vec<Shown>> {
        let (from, to) = (stamp(from), stamp(to));
        let (mut out, mut page) = (vec![], String::new());
        loop {
            let mut q = vec![("singleEvents", "true"), ("maxResults", "2500"), ("timeMin", from.as_str()), ("timeMax", to.as_str())];
            if !page.is_empty() {
                q.push(("pageToken", &page));
            }
            let v = self.get(&["calendars", &c.remote_id, "events"], &q, Priority::Recent).await?;
            for e in v["items"].as_array().ok_or_else(odd)? {
                out.push(from_google(e).ok_or_else(odd)?);
            }
            page = text(&v["nextPageToken"]);
            if page.is_empty() {
                return Ok(out);
            }
        }
    }
}

fn from_microsoft(v: &Value) -> Option<Shown> {
    let day = v["isAllDay"] == true;
    let time = |v: &Value| {
        let t = v["dateTime"].as_str()?;
        if v["timeZone"] != "UTC" {
            return None;
        }
        if day { midnight(t) } else { Some(format!("{}Z", t.trim_end_matches('Z')).parse::<Timestamp>().ok()?.as_millisecond()) }
    };
    let answer = match v["responseStatus"]["response"].as_str() {
        _ if v["isOrganizer"] == true => None,
        None | Some("none" | "organizer") => None,
        Some("accepted") => Some(Answer::Accepted),
        Some("tentativelyAccepted") => Some(Answer::Tentative),
        Some("declined") => Some(Answer::Declined),
        Some(_) => Some(Answer::Waiting),
    };
    Some(Shown {
        starts: time(&v["start"])?,
        ends: time(&v["end"])?,
        day,
        title: v["subject"].as_str().map(|t| t.trim().into()),
        place: text(&v["location"]["displayName"]),
        free: v["showAs"] == "free",
        answer,
        guests: array(&v["attendees"]).map(|a| text(&a["emailAddress"]["address"]).to_lowercase()).collect(),
        called_off: v["isCancelled"] == true,
        online: v["onlineMeeting"]["joinUrl"].is_string(),
        series: v["seriesMasterId"].as_str().map(str::to_string),
        plain: v["type"] == "occurrence",
    })
}
impl Listed for MicrosoftCalendar {
    async fn explain(&self, series: &str, around: i64) -> String {
        let path = format!("me/events/{}", safe(series));
        let says = |v: &Value| {
            let l = ["type", "start", "originalStart", "originalStartTimeZone"].map(|k| match &v[k] {
                Value::Object(o) => text(&o["dateTime"]),
                x => text(x),
            });
            format!("{l:?}")
        };
        let master = match self.get(&path, Priority::Send).query("$select", "type,start,recurrence").json().await {
            Ok(v) => format!("{} {}", says(&v), v["recurrence"]),
            Err(e) => e.to_string(),
        };
        let c = self.get(&format!("{path}/instances"), Priority::Send).query("startDateTime", &stamp(around - 10 * DAY));
        let c = c.query("$select", "type,start,originalStart,originalStartTimeZone");
        let times = match c.query("endDateTime", &stamp(around + 10 * DAY)).json().await {
            Ok(v) => v["value"].as_array().into_iter().flatten().map(says).collect::<Vec<_>>().join("\n        "),
            Err(e) => e.to_string(),
        };
        format!("series: {master}\n        {times}")
    }
    async fn listed(&self, c: &Target, from: i64, to: i64) -> Result<Vec<Shown>> {
        let first = format!("me/calendars/{}/calendarView", safe(&c.remote_id));
        let (mut out, mut next) = (vec![], None::<String>);
        loop {
            let call = match &next {
                Some(link) => self.get(link, Priority::Recent),
                None => {
                    let c = self.get(&first, Priority::Recent).query("startDateTime", &stamp(from)).query("endDateTime", &stamp(to));
                    c.query("$top", "250")
                }
            };
            let v = call.json().await?;
            for e in v["value"].as_array().ok_or_else(odd)? {
                out.push(from_microsoft(e).ok_or_else(odd)?);
            }
            next = v["@odata.nextLink"].as_str().map(str::to_string);
            if next.is_none() {
                return Ok(out);
            }
        }
    }
}

/// Everything is in UTC here, because the server worked it out.
fn from_caldav(b: &Block, me: impl Fn(&str) -> bool) -> Option<Shown> {
    let time = |n: &str| {
        let v = b.get(n)?.value.trim();
        let day = format!("{}-{}-{}", v.get(..4)?, v.get(4..6)?, v.get(6..8)?);
        if v.len() == 8 {
            return midnight(&day);
        }
        let t = format!("{day}T{}:{}:{}", v.get(9..11)?, v.get(11..13)?, v.get(13..)?);
        t.ends_with('Z').then(|| t.parse::<Timestamp>().ok())?.map(|t| t.as_millisecond())
    };
    let mail = |v: &str| v.trim().to_lowercase().trim_start_matches("mailto:").to_string();
    let organizer = b.get("ORGANIZER").is_none_or(|l| me(&mail(&l.value)));
    let own = b.all("ATTENDEE").find(|l| me(&mail(&l.value))).map(|l| match l.param("PARTSTAT").as_deref() {
        Some("ACCEPTED") => Answer::Accepted,
        Some("TENTATIVE") => Answer::Tentative,
        Some("DECLINED") => Answer::Declined,
        _ => Answer::Waiting,
    });
    let starts = time("DTSTART")?;
    let day = b.get("DTSTART")?.value.trim().len() == 8;
    Some(Shown {
        starts,
        ends: time("DTEND").unwrap_or(if day { starts + DAY } else { starts }),
        day,
        title: Some(b.text("SUMMARY").trim().into()),
        place: b.text("LOCATION").trim().into(),
        free: b.says("TRANSP", "TRANSPARENT"),
        answer: own.filter(|a| !organizer || *a == Answer::Declined),
        guests: b.all("ATTENDEE").map(|l| mail(&l.value)).filter(|m| !(organizer && me(m))).collect(),
        called_off: b.says("STATUS", "CANCELLED"),
        online: b.get("CONFERENCE").is_some(),
        series: b.get("RECURRENCE-ID").map(|_| b.text("UID")),
        plain: false,
    })
}
impl Listed for CaldavCalendar {
    async fn listed(&self, c: &Target, from: i64, to: i64) -> Result<Vec<Shown>> {
        let me = self.me().await?;
        let files = self.between(c, from, to).await?;
        let all = files.iter().flat_map(|f| &f.blocks).filter(|b| b.name == "VEVENT");
        all.map(|b| from_caldav(b, |m| me.knows(m)).ok_or_else(odd)).collect()
    }
}

fn from_here(i: &Item) -> Option<Shown> {
    let (starts, ends) = match i.days {
        Some((a, b)) => (midnight(&a.to_string())?, midnight(&b.to_string())?),
        None => (i.starts, i.ends),
    };
    Some(Shown {
        starts,
        ends,
        day: i.days.is_some(),
        title: Some(i.fields.title.trim().into()),
        place: i.fields.place.trim().into(),
        free: i.fields.busy == Busy::Free,
        answer: i.my_answer,
        guests: i.fields.guests.iter().map(|g| g.email.trim().to_lowercase()).collect(),
        called_off: i.called_off,
        online: i.join.is_some(),
        series: i.repeats.then(String::new),
        plain: false,
    })
}

/// Something that is not the same on both sides. It holds nothing about the event itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Difference {
    /// The place of the calendar in the list.
    pub calendar: usize,
    pub what: String,
    pub repeats: bool,
    pub whole_day: bool,
    /// Tells differences apart without saying which event it is.
    pub mark: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub calendars: usize,
    /// Entries the service shows, and how many of them repeat.
    pub shown: usize,
    pub repeating: usize,
    /// Rules that were worked out here for a service that lists times itself, and the times compared.
    pub rules: usize,
    pub rule_times: usize,
    pub differences: HashSet<Difference>,
}

/// Compares everything that starts from `from` up to `to`, which has to lie inside the dates kept here.
pub async fn differences<P: Listed>(
    store: &Store,
    account: i64,
    provider: &P,
    from: Date,
    to: Date,
) -> std::result::Result<Report, Box<dyn std::error::Error + Send + Sync>> {
    let bounds = midnight(&from.to_string()).zip(midnight(&to.to_string()));
    let (a, b) = bounds.ok_or("dates out of range")?;
    // Services cut whole days at midnight of a zone of their own, so ask for more than is compared.
    let (wide_a, wide_b) = (a - 2 * DAY, b + 2 * DAY);
    let inside = |s: &Shown| s.starts >= a && s.starts < b;
    let mut out = Report::default();
    for (n, c) in store.calendars()?.into_iter().filter(|c| c.account == account && c.shown).enumerate() {
        let Some(target) = store.calendar_target(c.id)? else { continue };
        let theirs: Vec<Shown> = provider.listed(&target, wide_a, wide_b).await?.into_iter().filter(inside).collect();
        let near = |d: Date, by: i64| d.checked_add(jiff::Span::new().days(by));
        let here = store.agenda(near(from, -2)?, near(to, 2)?, "UTC")?;
        let here: Vec<Shown> = here.iter().filter(|i| i.calendar == c.id).filter_map(from_here).filter(inside).collect();
        out.calendars += 1;
        out.shown += theirs.len();
        out.repeating += theirs.iter().filter(|s| s.series.is_some()).count();
        let mut add = |what: &str, s: &Shown| {
            let (repeats, mark) = (s.series.is_some(), s.mark());
            out.differences.insert(Difference { calendar: n, what: what.into(), repeats, whole_day: s.day, mark });
        };
        if provider.traits().lists_times {
            let (rules, times) = check_rules(store, c.id, &theirs, (wide_a, wide_b), &mut add)?;
            out.rules += rules;
            out.rule_times += times;
        }
        compare(theirs, here, &mut add);
    }
    Ok(out)
}

fn compare(theirs: Vec<Shown>, here: Vec<Shown>, add: &mut impl FnMut(&str, &Shown)) {
    let mut slots: BTreeMap<Slot, Vec<Shown>> = BTreeMap::new();
    for s in here {
        slots.entry(s.slot()).or_default().push(s);
    }
    // Those that agree entirely go first, so that two events at the same time are not mixed up.
    let (mut unlike, mut missing) = (vec![], vec![]);
    for s in theirs {
        let l = slots.entry(s.slot()).or_default();
        match l.iter().position(|h| s.unlike(h).is_empty()) {
            Some(n) => drop(l.swap_remove(n)),
            None => unlike.push(s),
        }
    }
    for s in unlike {
        let l = slots.entry(s.slot()).or_default();
        match (0..l.len()).min_by_key(|n| s.unlike(&l[*n]).len()) {
            Some(n) => add(&s.unlike(&l.swap_remove(n)).join(", "), &s),
            None => missing.push(s),
        }
    }
    let mut extra: Vec<Shown> = slots.into_values().flatten().collect();
    for s in missing {
        let same = extra.iter().enumerate().filter(|(_, h)| s.title.is_some() && h.title == s.title);
        match same.min_by_key(|(_, h)| (h.starts - s.starts).abs()).map(|(n, h)| (n, h.starts - s.starts, h.ends - s.ends)) {
            // Only near ones, because the times of a series all have the same title.
            Some((n, by, end)) if by.abs() <= DAY => {
                extra.swap_remove(n);
                add(&format!("time, start off by {} min and end by {} min", by / 60_000, end / 60_000), &s);
            }
            _ => add("missing here", &s),
        }
    }
    for s in &extra {
        add("only here", s);
    }
}

/// InWatch works out Microsoft's rules itself for a moment after a change, so they have to agree too. A
/// time that the rule gives and the list lacks was removed on its own, which is no difference.
fn check_rules(
    store: &Store,
    calendar: i64,
    theirs: &[Shown],
    (from, to): (i64, i64),
    add: &mut impl FnMut(&str, &Shown),
) -> crate::store::Result<(usize, usize)> {
    let rows: Vec<_> = {
        let db = store.r();
        let mut s = db.prepare(&format!("{ROW} WHERE e.calendar = ?"))?;
        s.query_map([calendar], row)?.collect::<rusqlite::Result<_>>()?
    };
    let mut of: HashMap<&str, Vec<&Shown>> = HashMap::new();
    for s in theirs.iter().filter(|s| s.plain) {
        of.entry(s.series.as_deref().unwrap_or("")).or_default().push(s);
    }
    let (mut rules, mut times) = (0, 0);
    for e in rows.iter().map(|r| &r.event).filter(|e| e.kind == Kind::Series) {
        let Some(listed) = of.get(e.remote_id.as_str()) else { continue };
        let own: HashSet<(i64, i64)> = repeat::between(&e.fields.start, &e.fields.end, &e.fields.repeat, from, to)
            .unwrap_or_default()
            .iter()
            .map(|t| (t.start.index(), t.end.index()))
            .collect();
        rules += 1;
        times += listed.len();
        for s in listed.iter().filter(|s| !own.contains(&(s.starts, s.ends))) {
            add("the rule gives another time", s);
        }
    }
    Ok((rules, times))
}

impl<P: Listed> Listed for ReadOnly<P> {
    async fn listed(&self, c: &Target, from: i64, to: i64) -> Result<Vec<Shown>> {
        self.0.listed(c, from, to).await
    }
}
