//! Turns the events in a calendar file into InWatch's own, and writes changes back into the file.
//!
//! One file holds one event. For a repeating one that is the rule, every single time that differs
//! (`RECURRENCE-ID`), and the times that were removed (`EXDATE`).
use super::{
    Answer, Busy, Change, Event, Field, Fields, Guest, Kind, When,
    ics::{Block, Line, Zones, describe, duration, stamp, time},
    links, repeat,
    time::DAY,
};
use crate::store::now_ms;
use jiff::ToSpan;

/// Who the person is on this server.
#[derive(Debug, Clone, Default)]
pub(super) struct Me {
    /// What the person writes from.
    pub address: String,
    /// All their addresses, in lower case. Some servers also use paths and numbers.
    pub all: Vec<String>,
}
impl Me {
    fn is(&self, l: &Line) -> bool {
        let v = l.value.trim().to_lowercase();
        self.all.contains(&v) || email(l).is_some_and(|e| self.knows(&e))
    }
    pub fn knows(&self, email: &str) -> bool {
        let e = email.to_lowercase();
        e == self.address.to_lowercase() || self.all.iter().any(|a| a.strip_prefix("mailto:") == Some(&e))
    }
}
fn email(l: &Line) -> Option<String> {
    let v = l.value.trim();
    let mail = v.get(..7).filter(|p| p.eq_ignore_ascii_case("mailto:")).map(|_| v[7..].to_string());
    mail.or_else(|| l.param("EMAIL")).map(|e| e.trim().to_string()).filter(|e| e.contains('@'))
}

/// What is known about a file apart from its text.
pub(super) struct Source<'a> {
    pub id: &'a str,
    pub version: &'a str,
    /// The calendar's zone.
    pub zone: &'a str,
    pub me: &'a Me,
}

fn fit(w: When, like: &When) -> When {
    match (w, like) {
        (When::Day(d), When::Time { zone, .. }) => When::local(d.to_datetime(like.wall().time()), zone),
        (w @ When::Time { .. }, When::Day(_)) => When::Day(w.wall().date()),
        (When::Time { at, .. }, When::Time { zone, .. }) => When::Time { at, zone: zone.clone() },
        (w, _) => w,
    }
}
fn is_event(b: &Block) -> bool {
    b.name == "VEVENT"
}
fn differs(b: &Block) -> bool {
    b.get("RECURRENCE-ID").is_some()
}
/// The place of the rule, or of the only event.
fn main(file: &Block) -> Option<usize> {
    file.blocks.iter().position(|b| is_event(b) && !differs(b))
}
fn start(z: &Zones, b: &Block) -> Result<When, String> {
    z.when(b.get("DTSTART").ok_or("an event without a start")?)
}
fn main_start(z: &Zones) -> Option<When> {
    start(z, &z.file.blocks[main(z.file)?]).ok()
}
/// The time that the rule gave to one that differs.
fn original(z: &Zones, b: &Block, like: Option<&When>) -> Result<When, String> {
    let l = b.get("RECURRENCE-ID").ok_or("one time of a series that does not say which")?;
    if l.is("RANGE", "THISANDFUTURE") {
        return Err("a change to all later times of a series, in a form that InWatch does not know".into());
    }
    let w = z.when(l)?;
    Ok(match like {
        Some(s) => fit(w, s),
        None => w,
    })
}
fn removed(z: &Zones, b: &Block, like: &When) -> Vec<When> {
    b.all("EXDATE").filter_map(|l| z.list(l).ok()).flatten().map(|w| fit(w, like)).collect()
}

/// The ID of one time of a series.
fn one_id(file: &str, original: &When) -> String {
    format!("{file}#{}", original.key())
}
/// The file and the time that an ID is about.
pub(super) fn split_id(id: &str) -> (&str, Option<&str>) {
    id.split_once('#').map_or((id, None), |(f, k)| (f, Some(k)))
}

/// Everything in a file. A part that cannot be read does not hide the rest.
pub(super) fn changes(file: &Block, s: &Source) -> Vec<Change> {
    let z = Zones { file, own: s.zone };
    let mut out: Vec<(String, Change)> = vec![];
    let mut add = |id: String, e: Result<Event, String>| {
        if !out.iter().any(|(i, _)| *i == id) {
            let c = e.map_or_else(|why| Change::Unreadable(id.clone(), why), |e| Change::Changed(Box::new(e)));
            out.push((id, c));
        }
    };
    let rule = main(file).map(|i| read(&z, &file.blocks[i], s));
    let like = rule.as_ref().and_then(|r| r.as_ref().ok()).map(|e| e.fields.start.clone());
    if let Some(r) = &rule {
        add(s.id.into(), r.clone());
    }
    for (n, b) in file.blocks.iter().filter(|b| is_event(b) && differs(b)).enumerate() {
        match original(&z, b, like.as_ref()) {
            Ok(o) => add(one_id(s.id, &o), read(&z, b, s).map(|e| one(e, s.id, o, rule.is_some()))),
            Err(why) => add(format!("{}#{n}", s.id), Err(why)),
        }
    }
    if let (Some(i), Some(Ok(e))) = (main(file), &rule)
        && e.kind == Kind::Series
    {
        for o in removed(&z, &file.blocks[i], &e.fields.start) {
            add(one_id(s.id, &o), Ok(gone(e, s.id, o)));
        }
    }
    let ids = out.iter().map(|(id, _)| id.clone()).collect();
    std::iter::once(Change::Only(s.id.into(), ids)).chain(out.into_iter().map(|(_, c)| c)).collect()
}

/// One time of a series that has a part of the file for itself. Someone invited to a single time gets
/// only that part, without the rule. Then it stands alone.
fn one(mut e: Event, id: &str, o: When, has_rule: bool) -> Event {
    e.remote_id = one_id(id, &o);
    e.kind = if has_rule { Kind::Exception } else { Kind::Single };
    e.fields.repeat.clear();
    e.series = Some(id.into());
    e.original = Some(o);
    e
}
/// One time as the rule gives it.
fn usual(rule: &Event, id: &str, o: When) -> Event {
    let mut e = one(rule.clone(), id, o.clone(), true);
    e.fields.end = after(&rule.fields, &o);
    e.fields.start = o;
    e
}
fn gone(rule: &Event, id: &str, o: When) -> Event {
    Event { removed: true, ..usual(rule, id, o) }
}
fn after(f: &Fields, start: &When) -> When {
    let length = f.end.index() - f.start.index();
    match (start, &f.end) {
        (When::Time { at, .. }, When::Time { zone, .. }) => When::Time { at: at + length, zone: zone.clone() },
        _ => When::Day(start.wall().date().saturating_add((length / DAY).days())),
    }
}

/// The event that an ID stands for. `Ok(None)` if there is none.
pub(super) fn find(file: &Block, s: &Source, key: Option<&str>) -> Result<Option<Event>, String> {
    let id = key.map_or_else(|| s.id.to_string(), |k| format!("{}#{k}", s.id));
    for c in changes(file, s) {
        match c {
            Change::Changed(e) if e.remote_id == id => return Ok(Some(*e)),
            Change::Unreadable(i, why) if i == id => return Err(why),
            _ => {}
        }
    }
    let (Some(key), Some(i)) = (key, main(file)) else { return Ok(None) };
    let rule = read(&Zones { file, own: s.zone }, &file.blocks[i], s)?;
    Ok(When::from_key(key, &rule.fields.start)
        .filter(|o| rule.kind == Kind::Series && repeat::gives(&rule.fields, o))
        .map(|o| usual(&rule, s.id, o)))
}

fn read(z: &Zones, b: &Block, s: &Source) -> Result<Event, String> {
    let start = start(z, b)?;
    let end = match (b.get("DTEND"), b.get("DURATION")) {
        (Some(l), _) => {
            let w = z.when(l)?;
            if w.is_day() == start.is_day() { w } else { fit(w, &start) }
        }
        (None, Some(l)) => {
            let n = duration(&l.value).ok_or_else(|| format!("an unreadable length: {}", l.value))?;
            match &start {
                When::Day(d) => When::Day(d.saturating_add((n / 86_400).days())),
                When::Time { at, zone } => When::Time { at: at.saturating_add(n.saturating_mul(1000)), zone: zone.clone() },
            }
        }
        (None, None) => start.clone(),
    };
    let end = match &start {
        When::Day(d) if end.index() <= start.index() => When::Day(d.tomorrow().unwrap_or(*d)),
        _ if end.index() < start.index() => start.clone(),
        _ => end,
    };
    let mut lines = vec![];
    for l in &b.lines {
        match l.name.as_str() {
            "RRULE" | "EXRULE" => lines.push(format!("{}:{}", l.name, l.value.trim())),
            "RDATE" => lines.extend(repeat::added(&z.list(l)?.into_iter().map(|w| fit(w, &start)).collect::<Vec<_>>())),
            _ => {}
        }
    }
    let organizer = b.get("ORGANIZER");
    let mine = organizer.is_none_or(|o| s.me.is(o));
    let own = b.all("ATTENDEE").find(|a| s.me.is(a)).map(answer_of);
    let guests = b.all("ATTENDEE").filter(|a| !(mine && s.me.is(a))).filter_map(guest).collect();
    let status = b.get("STATUS").map(|l| l.value.trim().to_ascii_uppercase()).unwrap_or_default();
    let office = b.get("X-MICROSOFT-CDO-BUSYSTATUS").map(|l| l.value.trim().to_ascii_uppercase()).unwrap_or_default();
    let busy = match office.as_str() {
        _ if b.says("TRANSP", "TRANSPARENT") => Busy::Free,
        "OOF" => Busy::Away,
        "WORKINGELSEWHERE" => Busy::Elsewhere,
        _ if status == "TENTATIVE" || office == "TENTATIVE" => Busy::Tentative,
        _ => Busy::Busy,
    };
    let join = JOIN.iter().flat_map(|n| b.all(n)).find_map(|l| links::given(l.plain().trim())).or_else(|| {
        // An ordinary link counts only if it leads to a known service.
        links::find(&b.text("URL"))
    });
    Ok(Event {
        remote_id: s.id.into(),
        kind: if lines.is_empty() { Kind::Single } else { Kind::Series },
        version: s.version.into(),
        // The times in the file come from the clocks of many computers, so they prove nothing.
        updated: 0,
        uid: b.text("UID"),
        series: None,
        original: None,
        removed: false,
        called_off: status == "CANCELLED",
        organizer: organizer.and_then(email).unwrap_or_default(),
        mine,
        // Organizers have nothing to answer, but they can stay away from their own meeting.
        my_answer: own.filter(|a| !mine || *a == Answer::Declined),
        can_edit: mine,
        web_link: String::new(),
        made_by: String::new(),
        fields: Fields {
            title: b.text("SUMMARY"),
            start,
            end,
            place: b.text("LOCATION"),
            notes: notes(b),
            guests,
            repeat: lines,
            busy,
            private: b.says("CLASS", "PRIVATE") || b.says("CLASS", "CONFIDENTIAL"),
            reminders: Some(reminders(b)),
            online: JOIN.iter().any(|n| b.get(n).is_some()),
        },
        join,
    })
}

/// Where programs put the link of an online meeting.
const JOIN: [&str; 4] = ["CONFERENCE", "X-GOOGLE-CONFERENCE", "X-MICROSOFT-SKYPETEAMSMEETINGURL", "X-MICROSOFT-ONLINEMEETINGCONFLINK"];

fn answer_of(l: &Line) -> Answer {
    match l.param("PARTSTAT").unwrap_or_default().to_ascii_uppercase().as_str() {
        "ACCEPTED" => Answer::Accepted,
        "TENTATIVE" => Answer::Tentative,
        "DECLINED" => Answer::Declined,
        _ => Answer::Waiting,
    }
}
fn guest(l: &Line) -> Option<Guest> {
    let email = email(l)?;
    Some(Guest {
        name: l.param("CN").filter(|n| !n.eq_ignore_ascii_case(&email)).unwrap_or_default(),
        optional: l.is("ROLE", "OPT-PARTICIPANT") || l.is("ROLE", "NON-PARTICIPANT"),
        resource: l.is("CUTYPE", "ROOM") || l.is("CUTYPE", "RESOURCE"),
        answer: answer_of(l),
        email,
    })
}

/// Minutes before the start, for a reminder that InWatch can show.
fn minutes(a: &Block) -> Option<i64> {
    let t = a.get("TRIGGER")?;
    if a.name != "VALARM" || !(a.says("ACTION", "DISPLAY") || a.says("ACTION", "AUDIO")) || t.is("RELATED", "END") {
        return None;
    }
    // A fixed moment is not a length, so it is left out here as well.
    Some(-duration(&t.value)?.div_euclid(60))
}
fn reminders(b: &Block) -> Vec<i64> {
    let mut l: Vec<i64> = b.blocks.iter().filter_map(minutes).collect();
    l.sort();
    l.dedup();
    l
}

// ---- Notes: HTML here, plain text in the file ----

fn notes(b: &Block) -> String {
    let text = b.text("DESCRIPTION");
    let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    // A program that does not know the formatted copy leaves an old one behind.
    let rich = b.all("X-ALT-DESC").find(|l| l.is("FMTTYPE", "text/html")).map(Line::plain);
    match rich {
        Some(h) if text.is_empty() || links::plain(&h) == words(&text) => h,
        _ => to_html(&text),
    }
}
fn to_html(t: &str) -> String {
    let t = t.trim_end().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    t.replace("\r\n", "\n").replace('\n', "<br>")
}
/// The words of some HTML, on the same lines.
fn to_text(html: &str) -> String {
    const MARK: char = '\u{1}';
    let mut marked = String::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        marked.push_str(&rest[..i]);
        rest = &rest[i..];
        let name: String = rest[1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '/').collect();
        let name = name.trim_end_matches('/').to_ascii_lowercase();
        if matches!(name.as_str(), "br" | "/p" | "/div" | "/li" | "/tr" | "/h1" | "/h2" | "/h3" | "/h4" | "/blockquote") {
            marked.push(MARK);
        }
        marked.push('<');
        rest = &rest[1..];
    }
    marked.push_str(rest);
    let lines = links::plain(&marked);
    lines.split(MARK).map(str::trim).collect::<Vec<_>>().join("\n").trim().to_string()
}
/// Whether plain text would lose something.
fn is_rich(html: &str) -> bool {
    let h = html.to_ascii_lowercase();
    h.split('<').skip(1).any(|t| {
        let name: String = t.chars().take_while(char::is_ascii_alphanumeric).collect();
        matches!(
            name.as_str(),
            "b" | "strong"
                | "i"
                | "em"
                | "u"
                | "s"
                | "a"
                | "ul"
                | "ol"
                | "table"
                | "img"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "blockquote"
                | "font"
        )
    })
}

// ---- Writing ----

fn write(b: &mut Block, f: &Fields, changed: &[Field], me: &Me) {
    for c in changed {
        match c {
            Field::Title => b.set_text("SUMMARY", &f.title),
            Field::Time => {
                b.remove(&["DURATION"]);
                b.set(time("DTSTART", &f.start));
                b.set(time("DTEND", &f.end));
            }
            Field::Place => {
                // Apple keeps a point on the map next to the name. It would be the old place.
                b.remove(&["X-APPLE-STRUCTURED-LOCATION", "GEO"]);
                b.set_text("LOCATION", &f.place);
            }
            Field::Notes => {
                b.remove(&["X-ALT-DESC"]);
                b.set_text("DESCRIPTION", &to_text(&f.notes));
                if is_rich(&f.notes) {
                    b.set(Line::text("X-ALT-DESC", &f.notes).with("FMTTYPE", "text/html"));
                }
            }
            Field::Guests => write_guests(b, &f.guests, me),
            Field::Repeat => {}
            Field::Busy => {
                b.set(Line::new("TRANSP", if f.busy == Busy::Free { "TRANSPARENT" } else { "OPAQUE" }));
                b.set(Line::new("STATUS", if f.busy == Busy::Tentative { "TENTATIVE" } else { "CONFIRMED" }));
                let office = match f.busy {
                    Busy::Busy => "BUSY",
                    Busy::Free => "FREE",
                    Busy::Tentative => "TENTATIVE",
                    Busy::Away => "OOF",
                    Busy::Elsewhere => "WORKINGELSEWHERE",
                };
                b.set(Line::new("X-MICROSOFT-CDO-BUSYSTATUS", office));
            }
            Field::Private => {
                if f.private {
                    b.set(Line::new("CLASS", "PRIVATE"));
                } else {
                    b.remove(&["CLASS"]);
                }
            }
            Field::Reminders => {
                let want = f.reminders.clone().unwrap_or_default();
                // Reminders that InWatch does not show stay, such as those by mail.
                b.blocks.retain(|a| minutes(a).is_none_or(|m| want.contains(&m)));
                let have = reminders(b);
                for m in want.iter().filter(|m| !have.contains(m)) {
                    let mut a = Block::new("VALARM");
                    a.lines.push(Line::new("ACTION", "DISPLAY"));
                    a.lines.push(Line::text("DESCRIPTION", "Reminder"));
                    a.lines.push(Line::new("TRIGGER", format!("{}PT{}M", if *m > 0 { "-" } else { "" }, m.abs())));
                    b.blocks.push(a);
                }
            }
            // Only taking it away is possible.
            Field::Online => b.remove(&JOIN),
        }
    }
    // The rule names its end in the same way as the start, so both are written together.
    if changed.iter().any(|c| matches!(c, Field::Repeat | Field::Time)) && !differs(b) {
        b.remove(&["RRULE", "EXRULE", "RDATE"]);
        for l in &f.repeat {
            if let Some((head, value)) = l.split_once(':') {
                let name = head.split(';').next().unwrap_or("").trim().to_ascii_uppercase();
                let mut line = Line::new(&name, value.trim());
                for (k, v) in head.split(';').skip(1).filter_map(|p| p.split_once('=')) {
                    line.set_param(&k.trim().to_ascii_uppercase(), v.trim_matches('"'));
                }
                if name.ends_with("RULE") {
                    line.value = with_end(&line.value, &f.start);
                }
                b.lines.push(line);
            }
        }
    }
    touch(b);
}
/// The last day of a rule has to be a day for whole days, and a moment for everything else.
fn with_end(rule: &str, start: &When) -> String {
    let one = |p: &str| match p.split_once('=') {
        Some((k, v)) if k.trim().eq_ignore_ascii_case("UNTIL") => match start {
            When::Day(_) => format!("UNTIL={}", v.get(..8).unwrap_or(v)),
            When::Time { zone, .. } if v.len() == 8 => {
                let end = jiff::civil::Date::strptime("%Y%m%d", v).map(|d| When::local(d.at(23, 59, 59, 0), zone).index());
                format!("UNTIL={}", end.map_or_else(|_| v.to_string(), stamp))
            }
            When::Time { .. } => format!("UNTIL={v}"),
        },
        _ => p.to_string(),
    };
    rule.split(';').map(one).collect::<Vec<_>>().join(";")
}
/// Marks a part as changed. Servers and guests' programs ignore a version that is not newer.
fn touch(b: &mut Block) {
    let now = stamp(now_ms());
    b.set(Line::new("DTSTAMP", &*now));
    b.set(Line::new("LAST-MODIFIED", &*now));
    let n = b.get("SEQUENCE").and_then(|l| l.value.trim().parse::<u32>().ok()).unwrap_or(0);
    b.set(Line::new("SEQUENCE", n.saturating_add(1).to_string()));
}
fn write_guests(b: &mut Block, want: &[Guest], me: &Me) {
    let others: Vec<&Guest> = want.iter().filter(|g| !me.knows(&g.email)).collect();
    if others.is_empty() {
        // Nobody else is left, so this is an ordinary event again.
        b.remove(&["ORGANIZER", "ATTENDEE"]);
        return;
    }
    let is = |l: &Line, g: &Guest| email(l).is_some_and(|e| e.eq_ignore_ascii_case(g.email.trim()));
    // People without an address were never shown, so they were not removed either.
    b.lines.retain(|l| l.name != "ATTENDEE" || me.is(l) || email(l).is_none() || others.iter().any(|g| is(l, g)));
    if b.get("ORGANIZER").is_none() {
        b.lines.push(Line::new("ORGANIZER", format!("mailto:{}", me.address)));
        if !b.all("ATTENDEE").any(|l| me.is(l)) {
            let l = Line::new("ATTENDEE", format!("mailto:{}", me.address));
            b.lines.push(l.with("CUTYPE", "INDIVIDUAL").with("ROLE", "CHAIR").with("PARTSTAT", "ACCEPTED"));
        }
    }
    for g in others {
        let role = if g.optional { "OPT-PARTICIPANT" } else { "REQ-PARTICIPANT" };
        match b.lines.iter_mut().find(|l| l.name == "ATTENDEE" && is(l, g)) {
            Some(l) if guest(l).is_some_and(|old| old.optional != g.optional) => l.set_param("ROLE", role),
            Some(_) => {}
            None => {
                let mut l = Line::new("ATTENDEE", format!("mailto:{}", g.email.trim()));
                if !g.name.trim().is_empty() {
                    l.set_param("CN", g.name.trim());
                }
                l.set_param("CUTYPE", if g.resource { "ROOM" } else { "INDIVIDUAL" });
                l.set_param("ROLE", role);
                l.set_param("PARTSTAT", "NEEDS-ACTION");
                l.set_param("RSVP", "TRUE");
                b.lines.push(l);
            }
        }
    }
}

/// Every zone that is used has to be described in the file.
fn describe_zones(file: &mut Block) {
    let mut need: Vec<(String, i64)> = vec![];
    let z = Zones { file, own: "UTC" };
    for b in file.blocks.iter().filter(|b| is_event(b)) {
        for id in b.lines.iter().filter_map(|l| l.param("TZID")) {
            let from = start(&z, b).map_or(0, |w| w.index());
            match need.iter_mut().find(|(i, _)| *i == id) {
                Some((_, t)) => *t = from.min(*t),
                None => need.push((id, from)),
            }
        }
    }
    need.retain(|(id, _)| super::time::known(id).is_some());
    need.retain(|(id, _)| !file.blocks.iter().any(|b| b.name == "VTIMEZONE" && b.text("TZID").trim() == id));
    for (id, from) in need {
        file.blocks.insert(0, describe(&id, from));
    }
}

/// A file for a new event.
pub(super) fn create(uid: &str, f: &Fields, me: &Me) -> String {
    let mut b = Block::new("VEVENT");
    b.lines.push(Line::new("UID", uid));
    b.lines.push(Line::new("CREATED", stamp(now_ms())));
    let all: Vec<Field> = Field::ALL.into_iter().filter(|c| *c != Field::Online).collect();
    write(&mut b, f, &all, me);
    b.set(Line::new("SEQUENCE", "0"));
    if f.guests.is_empty() {
        b.remove(&["ORGANIZER", "ATTENDEE"]);
    }
    let mut file = Block::new("VCALENDAR");
    file.lines = vec![Line::new("VERSION", "2.0"), Line::new("PRODID", "-//InWatch//InWatch//EN"), Line::new("CALSCALE", "GREGORIAN")];
    file.blocks.push(b);
    describe_zones(&mut file);
    file.write()
}

/// The place of the part that an ID is about. One time of a series gets a part of its own first.
fn part(file: &mut Block, s: &Source, key: Option<&str>) -> Result<Option<usize>, String> {
    let z = Zones { file, own: s.zone };
    let Some(key) = key else { return Ok(main(file)) };
    let like = main_start(&z);
    let is = |b: &Block| is_event(b) && differs(b) && original(&z, b, like.as_ref()).is_ok_and(|o| o.key() == key);
    if let Some(i) = file.blocks.iter().position(is) {
        return Ok(Some(i));
    }
    let Some(i) = main(file) else { return Ok(None) };
    let rule = read(&z, &file.blocks[i], s)?;
    let Some(o) = When::from_key(key, &rule.fields.start).filter(|o| repeat::gives(&rule.fields, o)) else { return Ok(None) };
    if removed(&z, &file.blocks[i], &rule.fields.start).iter().any(|w| w.key() == key) {
        return Ok(None);
    }
    let mut b = file.blocks[i].clone();
    b.remove(&["RRULE", "EXRULE", "RDATE", "EXDATE", "DURATION"]);
    b.set(time("DTEND", &after(&rule.fields, &o)));
    b.set(time("DTSTART", &o));
    b.set(time("RECURRENCE-ID", &o));
    for a in &mut b.blocks {
        // Two reminders may not share an ID.
        a.remove(&["UID", "X-WR-ALARMUID"]);
    }
    file.blocks.push(b);
    Ok(Some(file.blocks.len() - 1))
}

/// Changed times keep only what is different about them. Whatever is still like the series in part `i`
/// changes along with it, as it does at Google and Microsoft. Gives those parts, and what to write there.
fn along(file: &Block, s: &Source, i: usize, changed: &[Field]) -> Result<Vec<(usize, Vec<Field>)>, String> {
    let z = Zones { file, own: s.zone };
    let rule = read(&z, &file.blocks[i], s)?.fields;
    let l = file.blocks.iter().enumerate().filter(|(_, b)| is_event(b) && differs(b));
    // One that cannot be read stays as it is.
    let l = l.filter_map(|(n, b)| Some((n, read(&z, b, s).ok()?))).map(|(n, e)| {
        // Writing this would bring back a time that was called off.
        let fine = |c: &Field| !matches!(c, Field::Time | Field::Repeat) && !(e.called_off && *c == Field::Busy);
        (n, changed.iter().copied().filter(|c| fine(c) && c.same(&rule, &e.fields)).collect::<Vec<_>>())
    });
    Ok(l.filter(|(_, l)| !l.is_empty()).collect())
}

/// Writes changed fields of one event. `Ok(None)` if it is not in the file.
pub(super) fn update(file: &Block, s: &Source, key: Option<&str>, f: &Fields, changed: &[Field]) -> Result<Option<String>, String> {
    let mut file = file.clone();
    let Some(i) = part(&mut file, s, key)? else { return Ok(None) };
    let before = start(&Zones { file: &file, own: s.zone }, &file.blocks[i])?;
    if !differs(&file.blocks[i]) {
        for (n, l) in along(&file, s, i, changed)? {
            write(&mut file.blocks[n], f, &l, s.me);
        }
    }
    if !differs(&file.blocks[i]) && changed.iter().any(|c| matches!(c, Field::Time | Field::Repeat)) {
        // After a move, single changes no longer fit. After a new rule, those that it still gives do.
        let moved = changed.contains(&Field::Time);
        let stays = |o: &When| !moved && repeat::gives(f, o);
        let z = Zones { file: &file, own: s.zone };
        let keep: Vec<bool> =
            file.blocks.iter().map(|b| !is_event(b) || !differs(b) || original(&z, b, Some(&before)).is_ok_and(|o| stays(&o))).collect();
        let out: Vec<When> = removed(&z, &file.blocks[i], &before).into_iter().filter(stays).collect();
        let b = &mut file.blocks[i];
        b.remove(&["EXDATE"]);
        b.lines.extend(out.iter().map(|o| time("EXDATE", o)));
        write(b, f, changed, s.me);
        let mut keep = keep.into_iter();
        file.blocks.retain(|_| keep.next() == Some(true));
    } else {
        write(&mut file.blocks[i], f, changed, s.me);
    }
    describe_zones(&mut file);
    Ok(Some(file.write()))
}

/// What remains after one time was removed. `Ok(None)` if nothing does, so the whole file has to go.
pub(super) fn remove(file: &Block, s: &Source, key: &str) -> Result<Option<String>, String> {
    let mut file = file.clone();
    let z = Zones { file: &file, own: s.zone };
    let like = main_start(&z);
    let keep: Vec<bool> = file
        .blocks
        .iter()
        .map(|b| !is_event(b) || !differs(b) || original(&z, b, like.as_ref()).map_or(true, |o| o.key() != key))
        .collect();
    let mut keep = keep.into_iter();
    file.blocks.retain(|_| keep.next() == Some(true));
    if let (Some(i), Some(o)) = (main(&file), like.and_then(|l| When::from_key(key, &l))) {
        file.blocks[i].lines.push(time("EXDATE", &o));
        touch(&mut file.blocks[i]);
        describe_zones(&mut file);
    }
    Ok(file.blocks.iter().any(is_event).then(|| file.write()))
}

/// Writes the person's answer. For a whole series this includes the times that differ and have not been
/// answered. `Ok(None)` if the event is not there or the person is not invited.
pub(super) fn answer(file: &Block, s: &Source, key: Option<&str>, a: Answer, comment: &str) -> Result<Option<String>, String> {
    let mut file = file.clone();
    let Some(i) = part(&mut file, s, key)? else { return Ok(None) };
    let word = match a {
        Answer::Waiting => "NEEDS-ACTION",
        Answer::Accepted => "ACCEPTED",
        Answer::Tentative => "TENTATIVE",
        Answer::Declined => "DECLINED",
    };
    let mut found = false;
    for (n, b) in file.blocks.iter_mut().enumerate().filter(|(_, b)| is_event(b)) {
        let Some(l) = b.lines.iter_mut().find(|l| l.name == "ATTENDEE" && s.me.is(l)) else { continue };
        if n != i && (key.is_some() || answer_of(l) != Answer::Waiting) {
            continue;
        }
        found |= n == i;
        l.set_param("PARTSTAT", word);
        l.drop_param("RSVP");
        if !comment.trim().is_empty() {
            b.set(Line::text("COMMENT", comment.trim()));
        }
        let now = stamp(now_ms());
        b.set(Line::new("DTSTAMP", &*now));
        b.set(Line::new("LAST-MODIFIED", &*now));
    }
    describe_zones(&mut file);
    Ok(found.then(|| file.write()))
}
