//! A CalDAV server. It is strict about what it is given, sends invitations itself like iCloud and
//! Fastmail, and shares no code with InWatch for reading calendar files.
use super::{Answer, Ask, Common, Service};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::{ToSpan, civil::Date, civil::DateTime, tz::TimeZone};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const ME: &str = "me@example.com";
pub const PASSWORD: &str = "app-password";
const SIGN_IN: &str = "Basic bWVAZXhhbXBsZS5jb206YXBwLXBhc3N3b3Jk";

/// What kind of server this is.
#[derive(Debug, Clone, Copy)]
pub struct Offers {
    /// Lists changes since a token. Without this, there are only versions of files.
    pub sync: bool,
    /// Says for a whole calendar whether anything changed.
    pub tag: bool,
    /// Sends invitations.
    pub schedule: bool,
    /// Answers at `/` rather than only at the well-known address.
    pub root: bool,
    /// Writes `@` as `%40` in lists.
    pub encodes: bool,
    /// Gives the version of a file right after saving it.
    pub version_after_save: bool,
}
impl Offers {
    pub const ICLOUD: Offers = Offers { sync: true, tag: true, schedule: true, root: true, encodes: false, version_after_save: false };
    pub const FASTMAIL: Offers = Offers { sync: true, tag: true, schedule: true, root: false, encodes: true, version_after_save: true };
    pub const PLAIN: Offers = Offers { sync: false, tag: false, schedule: false, root: true, encodes: false, version_after_save: true };
}

struct Calendar {
    title: String,
    shared: bool,
    writes: bool,
}

pub struct Caldav {
    common: Common,
    offers: Offers,
    calendars: BTreeMap<String, Calendar>,
    /// By calendar and name, with the place in the list of changes. `None` was removed.
    files: BTreeMap<(String, String), (u64, Option<String>)>,
    seq: u64,
    oldest: u64,
    /// Who was told what, such as `("pat@example.org", "invite")`.
    pub told: Vec<(String, String)>,
}

/// One line of a file: name, parameters, value.
type Line = (String, String, String);
/// One event block, without what is nested in it.
type Event = Vec<Line>;

fn lines(text: &str) -> Vec<Line> {
    let text = text.replace("\r\n ", "").replace("\n ", "");
    let one = |l: &str| {
        let mut quoted = false;
        let end = l.find(|c| {
            quoted ^= c == '"';
            c == ':' && !quoted
        })?;
        let (name, params) = l[..end].split_once(';').unwrap_or((&l[..end], ""));
        Some((name.to_string(), params.to_string(), l[end + 1..].to_string()))
    };
    text.lines().filter_map(one).collect()
}
fn events(text: &str) -> Vec<Event> {
    let (mut out, mut open): (Vec<Event>, Vec<String>) = (vec![], vec![]);
    for l in lines(text) {
        match l.0.as_str() {
            "BEGIN" => {
                if l.2 == "VEVENT" {
                    out.push(vec![]);
                }
                open.push(l.2);
            }
            "END" => {
                open.pop();
            }
            _ if open.last().is_some_and(|o| o == "VEVENT") => out.last_mut().unwrap().push(l),
            _ => {}
        }
    }
    out
}
fn get<'a>(e: &'a Event, name: &str) -> Option<&'a Line> {
    e.iter().find(|l| l.0 == name)
}
/// Zones that only their description in the file explains are all New York here.
fn zone_of(l: &Line) -> &str {
    param(l, "TZID").filter(|z| TimeZone::get(z).is_ok()).unwrap_or("America/New_York")
}
fn param<'a>(l: &'a Line, name: &str) -> Option<&'a str> {
    l.1.split(';').find_map(|p| p.strip_prefix(name)?.strip_prefix('=')).map(|v| v.trim_matches('"'))
}
fn mail(l: &Line) -> String {
    let m = l.2.to_lowercase();
    if m == "/123/principal/" { ME.into() } else { m.trim_start_matches("mailto:").to_string() }
}
fn answer_of(l: &Line) -> String {
    param(l, "PARTSTAT").unwrap_or("NEEDS-ACTION").to_string()
}

/// A time in UTC, as `20261224T090000Z`, or a day.
fn utc(l: &Line) -> Vec<String> {
    let one = |v: &str| {
        if v.len() == 8 || v.ends_with('Z') {
            return v.to_string();
        }
        let t = DateTime::strptime("%Y%m%dT%H%M%S", v).unwrap_or_else(|e| panic!("{l:?}: {e}"));
        let zone = TimeZone::get(zone_of(l)).unwrap();
        let t = zone.to_ambiguous_timestamp(t).compatible().unwrap();
        TimeZone::UTC.to_datetime(t).strftime("%Y%m%dT%H%M%SZ").to_string()
    };
    l.2.split(',').map(one).collect()
}
fn after(t: &str, seconds: i64) -> String {
    if t.len() == 8 {
        let d = Date::strptime("%Y%m%d", t).unwrap();
        return (d + (seconds / 86_400).days()).strftime("%Y%m%d").to_string();
    }
    (DateTime::strptime("%Y%m%dT%H%M%SZ", t).unwrap() + seconds.seconds()).strftime("%Y%m%dT%H%M%SZ").to_string()
}
fn seconds(from: &str, to: &str) -> i64 {
    let t = |s: &str| {
        let s = if s.len() == 8 { format!("{s}T000000Z") } else { s.to_string() };
        TimeZone::UTC.to_timestamp(DateTime::strptime("%Y%m%dT%H%M%SZ", s).unwrap()).unwrap().as_second()
    };
    t(to) - t(from)
}
/// The times that the rule gives, without looking at removed ones. The rule library gets the zone, unlike in InWatch.
fn times(e: &Event) -> Vec<String> {
    let s = get(e, "DTSTART").unwrap();
    let day = s.2.len() == 8;
    let mut all = vec![match s.2.as_str() {
        d if day => format!("DTSTART:{d}T000000Z"),
        t if t.ends_with('Z') => format!("DTSTART:{t}"),
        t => format!("DTSTART;TZID={}:{t}", zone_of(s)),
    }];
    for l in e.iter().filter(|l| l.0 == "RRULE") {
        // The library wants the end of a rule for days as a moment.
        let rule = |p: &str| if p.starts_with("UNTIL=") && p.len() == 14 { format!("{p}T000000Z") } else { p.to_string() };
        all.push(format!("RRULE:{}", l.2.split(';').map(rule).collect::<Vec<_>>().join(";")));
    }
    let form = if day { "%Y%m%d" } else { "%Y%m%dT%H%M%SZ" };
    let mut out: BTreeSet<String> = if all.len() > 1 {
        let set = crate::series(&all);
        set.all(3000).dates.iter().map(|t| t.with_timezone(&chrono::Utc).format(form).to_string()).collect()
    } else {
        utc(s).into_iter().collect()
    };
    out.extend(e.iter().filter(|l| l.0 == "RDATE").flat_map(utc));
    out.into_iter().collect()
}
/// Every single time of what is in a file, in UTC.
fn expand(text: &str) -> Vec<Event> {
    let all = events(text);
    let set = |e: &Event, start: &str, end: &str, id: Option<&str>| {
        let mut e: Event = e
            .iter()
            .filter(|l| !["DTSTART", "DTEND", "RRULE", "RDATE", "EXDATE", "RECURRENCE-ID"].contains(&l.0.as_str()))
            .cloned()
            .collect();
        let kind = if start.len() == 8 { "VALUE=DATE" } else { "" };
        for (n, v) in [("DTSTART", Some(start)), ("DTEND", Some(end)), ("RECURRENCE-ID", id)] {
            e.extend(v.map(|v| (n.to_string(), kind.to_string(), v.to_string())));
        }
        e
    };
    let span = |e: &Event| {
        let start = utc(get(e, "DTSTART").unwrap()).remove(0);
        let end = get(e, "DTEND").map_or_else(|| start.clone(), |l| utc(l).remove(0));
        (start, end)
    };
    let mut out = vec![];
    let mut own = BTreeSet::new();
    for e in &all {
        if let Some(id) = get(e, "RECURRENCE-ID") {
            let id = utc(id).remove(0);
            let (s, t) = span(e);
            out.push(set(e, &s, &t, Some(&id)));
            own.insert(id);
        }
    }
    for e in all.iter().filter(|e| get(e, "RECURRENCE-ID").is_none()) {
        let (s, t) = span(e);
        if get(e, "RRULE").is_none() && get(e, "RDATE").is_none() {
            out.push(set(e, &s, &t, None));
            continue;
        }
        let gone: BTreeSet<String> = e.iter().filter(|l| l.0 == "EXDATE").flat_map(utc).collect();
        let long = seconds(&s, &t);
        for at in times(e).iter().filter(|at| !gone.contains(*at) && !own.contains(*at)) {
            out.push(set(e, at, &after(at, long), Some(at)));
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
fn prop(name: &str, value: &str) -> String {
    format!("<{name}>{value}</{name}>")
}
fn found(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}
fn missing(href: &str) -> String {
    format!("<d:response><d:href>{href}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>")
}
fn list(body: &str) -> Answer {
    let top = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<d:multistatus xmlns:d=\"DAV:\" xmlns:cal=\"urn:ietf:params:xml:ns:caldav\" xmlns:cs=\"http://calendarserver.org/ns/\" xmlns:x=\"http://apple.com/ns/ical/\">";
    (207, json!({"xml": format!("{top}{body}</d:multistatus>")}))
}

impl Caldav {
    pub fn new(offers: Offers) -> Self {
        let mut c = Caldav {
            common: Common::default(),
            offers,
            calendars: BTreeMap::new(),
            files: BTreeMap::new(),
            seq: 1000,
            oldest: 0,
            told: vec![],
        };
        c.add_calendar("main", false, true);
        c
    }
    pub fn add_calendar(&mut self, name: &str, shared: bool, writes: bool) {
        self.calendars.insert(name.into(), Calendar { title: format!("The {name} & more"), shared, writes });
    }
    pub fn expire_positions(&mut self) {
        self.seq += 1;
        self.oldest = self.seq;
    }
    /// The names and texts of what is on a calendar.
    pub fn live(&self, calendar: &str) -> Vec<(String, String)> {
        let all = self.files.iter().filter(|((c, _), _)| c == calendar);
        all.filter_map(|((_, n), (_, t))| Some((n.clone(), t.clone()?))).collect()
    }
    /// The value of a line in the first event of every file.
    pub fn values(&self, calendar: &str, line: &str) -> Vec<String> {
        self.live(calendar).iter().filter_map(|(_, t)| Some(get(&events(t)[0], line)?.2.clone())).collect()
    }
    /// A change made with another program.
    pub fn put_file(&mut self, calendar: &str, name: &str, text: &str) {
        self.seq += 1;
        self.files.insert((calendar.into(), name.into()), (self.seq, Some(text.into())));
    }
    /// An event from another program, given as the lines of its block. That program forgets to describe zones.
    pub fn add(&mut self, calendar: &str, name: &str, body: &str) {
        let text = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Other//EN\r\nBEGIN:VEVENT\r\nUID:{name}\r\nDTSTAMP:20260101T000000Z\r\n{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            body.trim().replace('\n', "\r\n")
        );
        self.put_file(calendar, &format!("{name}.ics"), &text);
    }
    /// Changes the text of a file with another program.
    pub fn edit(&mut self, calendar: &str, name: &str, f: impl FnOnce(&str) -> String) {
        let old = self.files[&(calendar.to_string(), name.to_string())].1.clone().unwrap();
        self.put_file(calendar, name, &f(&old));
    }
    pub fn remove(&mut self, calendar: &str, name: &str) {
        self.seq += 1;
        self.files.insert((calendar.into(), name.into()), (self.seq, None));
    }
    pub fn clear_writes(&mut self) {
        self.common.writes.clear();
        self.told.clear();
    }

    fn root(&self) -> String {
        if self.offers.encodes { "/dav/calendars/user/me@example.com/".into() } else { "/123/calendars/".into() }
    }
    fn href(&self, calendar: &str, name: &str) -> String {
        let h = format!("{}{}/{name}", self.root(), calendar.replace(' ', "%20"));
        if self.offers.encodes { h.replace('@', "%40") } else { h }
    }
    fn state(&self, calendar: &str) -> u64 {
        self.files.iter().filter(|((c, _), _)| c == calendar).map(|(_, (s, _))| *s).max().unwrap_or(0).max(self.oldest)
    }
    fn token(&self, n: u64) -> String {
        format!("data:,{n}")
    }

    fn about_calendar(&self, name: &str, c: &Calendar, ask: &str) -> String {
        let mut p = String::new();
        let wants = |n: &str| ask.contains(n);
        if wants("resourcetype") {
            p += &prop(
                "d:resourcetype",
                if c.shared { "<d:collection/><cal:calendar/><cs:shared/>" } else { "<d:collection/><cal:calendar/>" },
            );
        }
        if wants("displayname") {
            p += &prop("d:displayname", &escape(&c.title));
        }
        if wants("calendar-color") {
            p += &prop("x:calendar-color", "#336699FF");
        }
        if wants("supported-calendar-component-set") {
            p += &prop("cal:supported-calendar-component-set", "<cal:comp name=\"VEVENT\"/>");
        }
        if wants("current-user-privilege-set") {
            let w = if c.writes { "<d:privilege><d:write/></d:privilege>" } else { "" };
            p += &prop("d:current-user-privilege-set", &format!("<d:privilege><d:read/></d:privilege>{w}"));
        }
        if wants("calendar-timezone") {
            let z = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:America/New_York\r\nEND:VTIMEZONE\r\nEND:VCALENDAR\r\n";
            p += &prop("cal:calendar-timezone", &format!("<![CDATA[{z}]]>"));
        }
        if wants("sync-token") && self.offers.sync {
            p += &prop("d:sync-token", &self.token(self.state(name)));
        }
        if wants("getctag") && self.offers.tag {
            p += &prop("cs:getctag", &self.state(name).to_string());
        }
        found(&self.href(name, ""), &p)
    }

    fn propfind(&self, a: &Ask, path: &str) -> Answer {
        let (me, home) = ("/123/principal/", self.root());
        let e = |c| (c, Self::error(c, "not-found"));
        if path == "/.well-known/caldav" {
            return (301, json!({"location": "/dav/"}));
        }
        if path == "/dav/" || (path == "/" && self.offers.root) {
            return list(&found(path, &prop("d:current-user-principal", &prop("d:href", me))));
        }
        if path == me {
            let home = format!("{}{home}", self.common.url);
            let mut p = prop("cal:calendar-home-set", &prop("d:href", &home));
            p += &prop("cal:calendar-user-address-set", "<d:href>mailto:ME@example.com</d:href><d:href>/123/principal/</d:href>");
            if self.offers.schedule {
                p += &prop("cal:schedule-inbox-URL", &prop("d:href", &format!("{home}inbox/")));
                p += &prop("cal:schedule-outbox-URL", &prop("d:href", &format!("{home}outbox/")));
            }
            return list(&found(me, &p));
        }
        let Some(rest) = path.strip_prefix(&home) else { return e(404) };
        if rest == "inbox/" && self.offers.schedule {
            return list(&found(path, &prop("cal:schedule-default-calendar-URL", &prop("d:href", &self.href("main", "")))));
        }
        if rest.is_empty() {
            let mut out = found(&home, "<d:resourcetype><d:collection/></d:resourcetype>");
            out += &found(&format!("{home}inbox/"), "<d:resourcetype><d:collection/><cal:schedule-inbox/></d:resourcetype>");
            let tasks = "<d:resourcetype><d:collection/><cal:calendar/></d:resourcetype><cal:supported-calendar-component-set><cal:comp name=\"VTODO\"/></cal:supported-calendar-component-set>";
            out += &found(&format!("{home}tasks/"), tasks);
            for (n, c) in &self.calendars {
                out += &self.about_calendar(n, c, &a.text);
            }
            return list(&out);
        }
        let name = rest.trim_end_matches('/');
        let Some(c) = self.calendars.get(name) else { return e(404) };
        let mut out = self.about_calendar(name, c, &a.text);
        if a.head.get("depth").is_some_and(|d| d == "1") {
            for ((_, n), (s, _)) in self.files.iter().filter(|((c, _), (_, t))| c == name && t.is_some()) {
                out += &found(&self.href(name, n), &format!("<d:getetag>\"{s}\"</d:getetag><d:resourcetype/>"));
            }
        }
        list(&out)
    }

    fn changes(&self, calendar: &str, a: &Ask) -> Answer {
        let token = a.text.split("<D:sync-token>").nth(1).and_then(|t| t.split('<').next()).unwrap_or("");
        let from: u64 = if token.is_empty() { 0 } else { token.trim_start_matches("data:,").parse().unwrap_or(0) };
        if !token.is_empty() && (from < self.oldest || from == 0) {
            return (403, Self::error(403, "valid-sync-token"));
        }
        let mut l: Vec<_> = self.files.iter().filter(|((c, _), (s, t))| c == calendar && *s > from && (from > 0 || t.is_some())).collect();
        l.sort_by_key(|(_, (s, _))| *s);
        let size = self.common.faults.page;
        let more = size > 0 && l.len() > size;
        if more {
            l.truncate(size);
        }
        let mut out = String::new();
        for ((_, n), (s, t)) in &l {
            let h = self.href(calendar, n);
            out += &if t.is_some() { found(&h, &format!("<d:getetag>\"{s}\"</d:getetag>")) } else { missing(&h) };
        }
        let mut at = self.state(calendar).max(from);
        if more {
            at = l.last().unwrap().1.0;
            let h = self.href(calendar, "");
            out += &format!("<d:response><d:href>{h}</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response>");
        }
        list(&(out + &prop("d:sync-token", &self.token(at))))
    }
    fn shown(&self, name: &str, text: &str) -> String {
        if self.common.faults.garbage_ids.contains(name) {
            return "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\nDTSTART:soon\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".into();
        }
        text.into()
    }

    fn report(&self, calendar: &str, a: &Ask) -> Answer {
        if a.text.contains("sync-collection") {
            if !self.offers.sync {
                return (403, Self::error(403, "supported-report"));
            }
            return self.changes(calendar, a);
        }
        let mut out = String::new();
        if a.text.contains("calendar-multiget") {
            for h in a.text.split("<D:href>").skip(1).map(|t| t.split('<').next().unwrap()) {
                let name = h.rsplit('/').next().unwrap();
                match self.files.get(&(calendar.to_string(), name.to_string())) {
                    Some((s, Some(t))) => {
                        let t = escape(&self.shown(name, t));
                        // XML turns plain line ends into its own.
                        let t = t.replace('\r', if self.offers.encodes { "&#13;" } else { "" });
                        let h = self.href(calendar, name);
                        out += &found(&h, &format!("<d:getetag>\"{s}\"</d:getetag><cal:calendar-data>{t}</cal:calendar-data>"));
                    }
                    _ => out += &missing(h),
                }
            }
            return list(&out);
        }
        // A search by time, with every single time worked out.
        let q = |k: &str| a.text.split(&format!("{k}=\"")).nth(1).unwrap().split('"').next().unwrap();
        let (from, to) = (q("start"), q("end"));
        for (n, t) in self.live(calendar) {
            let inside = |e: &Event| {
                let v = |n: &str| get(e, n).unwrap().2.clone();
                let full = |s: String| if s.len() == 8 { s + "T000000Z" } else { s };
                full(v("DTSTART")).as_str() < to && full(v("DTEND")).as_str() > from
            };
            let l: String = expand(&t)
                .iter()
                .filter(|e| inside(e))
                .map(|e| {
                    let l = |(n, p, v): &Line| format!("{n}{}{p}:{v}\r\n", if p.is_empty() { "" } else { ";" });
                    format!("BEGIN:VEVENT\r\n{}END:VEVENT\r\n", e.iter().map(l).collect::<String>())
                })
                .collect();
            let t = escape(&format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{l}END:VCALENDAR\r\n"));
            out += &found(&self.href(calendar, &n), &prop("cal:calendar-data", &t));
        }
        list(&out)
    }

    /// Says what is wrong with a file, as strict servers do.
    fn problem(&self, calendar: &str, name: &str, text: &str) -> Option<String> {
        if !text.ends_with("END:VCALENDAR\r\n") || text.replace("\r\n", "").contains('\n') {
            return Some("line ends".into());
        }
        if let Some(l) = text.split("\r\n").find(|l| l.len() > 75) {
            return Some(format!("a long line: {l}"));
        }
        let all = lines(text);
        let has = |n: &str| all.iter().any(|l| l.0 == n);
        if !has("VERSION") || !has("PRODID") || has("METHOD") {
            return Some("the head".into());
        }
        let l = events(text);
        let Some(first) = l.first() else { return Some("no event".into()) };
        let uid = get(first, "UID")?.2.clone();
        let zones: BTreeSet<&str> =
            all.windows(2).filter(|w| w[0].2 == "VTIMEZONE" && w[0].0 == "BEGIN").map(|w| w[1].2.as_str()).collect();
        for e in &l {
            for n in ["UID", "DTSTAMP", "DTSTART"] {
                if e.iter().filter(|l| l.0 == n).count() != 1 {
                    return Some(format!("{n} in {e:?}"));
                }
            }
            for n in ["SUMMARY", "DTEND", "SEQUENCE", "RRULE", "ORGANIZER", "STATUS", "RECURRENCE-ID"] {
                if e.iter().filter(|l| l.0 == n).count() > 1 {
                    return Some(format!("{n} more than once"));
                }
            }
            if get(e, "UID").unwrap().2 != uid {
                return Some("two UIDs".into());
            }
            if let Some(z) = e.iter().filter_map(|l| param(l, "TZID")).find(|z| !zones.contains(z)) {
                return Some(format!("the zone {z} is not described"));
            }
            if get(e, "ATTENDEE").is_some() != get(e, "ORGANIZER").is_some() {
                return Some("guests without an organizer".into());
            }
            let day = |n: &str| get(e, n).map(|l| l.2.len() == 8);
            if day("DTEND").is_some_and(|d| Some(d) != day("DTSTART")) {
                return Some("a day and a time".into());
            }
        }
        let rules: Vec<_> = l.iter().filter(|e| get(e, "RECURRENCE-ID").is_none()).collect();
        if rules.len() > 1 {
            return Some("two rules".into());
        }
        let ids: Vec<String> = l.iter().filter_map(|e| get(e, "RECURRENCE-ID")).flat_map(utc).collect();
        if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Some("the same time twice".into());
        }
        if let Some(r) = rules.first() {
            let t: BTreeSet<String> = times(r).into_iter().collect();
            let gone = r.iter().filter(|l| l.0 == "EXDATE").flat_map(utc);
            if let Some(x) = ids.iter().cloned().chain(gone).find(|i| t.len() < 3000 && !t.contains(i)) {
                return Some(format!("{x} is not a time of this series"));
            }
        }
        let twin = |((c, n), (_, t)): (&(String, String), &(u64, Option<String>))| {
            c == calendar && n != name && t.as_ref().is_some_and(|t| get(&events(t)[0], "UID").is_some_and(|l| l.2 == uid))
        };
        self.files.iter().any(twin).then(|| "no-uid-conflict".into())
    }
    /// Tells everyone concerned, as the server does by itself.
    fn tell(&mut self, old: Option<&str>, new: Option<&str>) {
        if !self.offers.schedule {
            return;
        }
        let read = |t: Option<&str>| t.map(events).unwrap_or_default();
        let (old, new) = (read(old), read(new));
        let organizer = old.iter().chain(&new).find_map(|e| get(e, "ORGANIZER")).map(mail);
        let Some(organizer) = organizer else { return };
        let people =
            |l: &[Event]| -> BTreeSet<String> { l.iter().flatten().filter(|l| l.0 == "ATTENDEE").map(mail).filter(|m| m != ME).collect() };
        if organizer != ME {
            let mine =
                |l: &[Event]| -> Vec<String> { l.iter().flatten().filter(|l| l.0 == "ATTENDEE" && mail(l) == ME).map(answer_of).collect() };
            if new.is_empty() {
                self.told.push((organizer, "DECLINED".into()));
            } else if mine(&old) != mine(&new) {
                self.told.push((organizer, mine(&new).pop().unwrap()));
            }
            return;
        }
        let (a, b) = (people(&old), people(&new));
        let what = |l: &[Event]| -> Vec<Line> {
            let own = ["DTSTAMP", "LAST-MODIFIED", "SEQUENCE", "TRANSP", "ATTENDEE", "X-MICROSOFT-CDO-BUSYSTATUS"];
            l.iter().flatten().filter(|l| !own.contains(&l.0.as_str())).cloned().collect()
        };
        for p in b.difference(&a) {
            self.told.push((p.clone(), "invite".into()));
        }
        for p in a.difference(&b) {
            self.told.push((p.clone(), "cancel".into()));
        }
        if what(&old) != what(&new) {
            for p in a.intersection(&b) {
                self.told.push((p.clone(), "update".into()));
            }
        }
    }
    /// What someone who is only invited may not touch.
    fn others(text: &str) -> BTreeSet<Line> {
        let own = [
            "DTSTAMP",
            "LAST-MODIFIED",
            "SEQUENCE",
            "TRANSP",
            "COMMENT",
            "CLASS",
            "X-MICROSOFT-CDO-BUSYSTATUS",
            "RECURRENCE-ID",
            "DTSTART",
            "DTEND",
            "EXDATE",
        ];
        events(text).into_iter().flatten().filter(|l| !own.contains(&l.0.as_str()) && !(l.0 == "ATTENDEE" && mail(l) == ME)).collect()
    }

    fn save(&mut self, calendar: &str, name: &str, a: &Ask) -> Answer {
        let key = (calendar.to_string(), name.to_string());
        let now = self.files.get(&key).and_then(|(s, t)| Some((format!("\"{s}\""), t.clone()?)));
        let e = |c, w: &str| (c, Self::error(c, w));
        if a.head.get("if-none-match").is_some_and(|m| m == "*") && now.is_some() {
            return e(412, "precondition");
        }
        if a.if_match.as_ref().is_some_and(|m| now.as_ref().is_none_or(|(v, _)| v != m)) {
            return e(412, "precondition");
        }
        if a.method == "DELETE" {
            let Some((_, old)) = now else { return e(404, "not-found") };
            if a.head.get("schedule-reply").is_none_or(|r| r != "F") {
                self.tell(Some(&old), None);
            }
            self.remove(calendar, name);
            return (204, Value::Null);
        }
        if let Some(why) = self.problem(calendar, name, &a.text) {
            return e(403, &why);
        }
        let new = events(&a.text);
        let organizer = new.iter().find_map(|e| get(e, "ORGANIZER")).map(mail);
        if let (Some(o), Some((_, old))) = (&organizer, &now)
            && o != ME
            && Self::others(old) != Self::others(&a.text)
        {
            return e(403, "allowed-attendee-scheduling-object-change");
        }
        self.tell(now.as_ref().map(|n| n.1.as_str()), Some(&a.text));
        // The server notes for each guest that it wrote to them, so the file is not quite what was sent.
        let text = if self.offers.schedule && organizer.is_some() {
            a.text.replace("SCHEDULE-STATUS=1.1;", "").replace("ATTENDEE;", "ATTENDEE;SCHEDULE-STATUS=1.1;")
        } else {
            a.text.clone()
        };
        self.put_file(calendar, name, &text);
        let v = if self.offers.version_after_save { json!({"etag": format!("\"{}\"", self.seq)}) } else { json!({}) };
        (if now.is_some() { 204 } else { 201 }, v)
    }
}

impl Service for Caldav {
    const ROOT: &'static str = "/";
    fn common(&mut self) -> &mut Common {
        &mut self.common
    }
    fn error(_: u16, reason: &str) -> Value {
        let r = reason.replace(' ', "-");
        let x = if r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            format!("<cal:{r}/>")
        } else {
            format!("<d:responsedescription>{}</d:responsedescription>", escape(reason))
        };
        json!({"xml": format!("<?xml version=\"1.0\"?><d:error xmlns:d=\"DAV:\" xmlns:cal=\"urn:ietf:params:xml:ns:caldav\">{x}</d:error>")})
    }
    fn is_save(a: &Ask) -> bool {
        matches!(a.method, "PUT" | "DELETE")
    }
    fn admits(sign_in: &str) -> bool {
        sign_in == SIGN_IN
    }
    fn respond((status, v): Answer) -> Response {
        let s = StatusCode::from_u16(status).unwrap();
        let mut r = match (v["xml"].as_str(), v["ics"].as_str()) {
            (Some(x), _) => (s, [("content-type", "application/xml; charset=utf-8")], x.to_string()).into_response(),
            (_, Some(x)) => (s, [("content-type", "text/calendar")], x.to_string()).into_response(),
            _ => s.into_response(),
        };
        for k in ["location", "etag", "dav"] {
            if let Some(x) = v[k].as_str() {
                r.headers_mut().insert(k, x.parse().unwrap());
            }
        }
        r
    }

    fn answer(&mut self, a: &Ask) -> Answer {
        let path = format!("/{}", a.path.join("/"));
        let e = |c, w: &str| (c, Self::error(c, w));
        match a.method {
            "PROPFIND" => return self.propfind(a, &path),
            "OPTIONS" => {
                return (
                    200,
                    json!({"dav": if self.offers.schedule { "1, calendar-access, calendar-auto-schedule" } else { "1, calendar-access" }}),
                );
            }
            _ => {}
        }
        let Some((calendar, name)) = path.strip_prefix(&self.root()).and_then(|r| r.split_once('/')) else { return e(404, "not-found") };
        let Some(c) = self.calendars.get(calendar) else { return e(404, "not-found") };
        match a.method {
            "REPORT" if name.is_empty() => self.report(calendar, a),
            "GET" => match self.files.get(&(calendar.to_string(), name.to_string())) {
                Some((s, Some(t))) => (200, json!({"ics": self.shown(name, t), "etag": format!("\"{s}\"")})),
                _ => e(404, "not-found"),
            },
            "PUT" | "DELETE" if !c.writes => e(403, "need-privileges"),
            "PUT" | "DELETE" if !name.is_empty() => self.save(calendar, name, a),
            _ => e(405, "not-allowed"),
        }
    }
}
