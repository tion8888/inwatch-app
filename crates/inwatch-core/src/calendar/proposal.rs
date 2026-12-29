//! Messages that suggest another time for a meeting: when it was planned, when it should be, and what came
//! of it.
//!
//! Neither Google nor Microsoft says whether a proposal was accepted. The organizer accepts one by moving
//! the meeting, so the answer is worked out from the calendar, each time that somebody looks.
use super::{
    EventRef, When,
    ics::{Block, Zones},
    time::{moment, zone_from},
};
use crate::{
    compose::{Address, addresses},
    provider::{Attachment, Content},
    store::{Result, Store, now_ms},
};
use jiff::{
    civil::{Date, DateTime, Time},
    tz::{Offset, TimeZone},
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const TABLES: &str = "
CREATE TABLE proposal(
    message INTEGER PRIMARY KEY REFERENCES message ON DELETE CASCADE,
    uid TEXT NOT NULL,                    -- of the meeting, the same in every calendar, or empty
    data TEXT NOT NULL) STRICT;
CREATE INDEX proposal_uid ON proposal(uid) WHERE uid <> '';
-- Messages that are here already are read once more. Their text stays visible meanwhile.
UPDATE message SET stage = 1 WHERE stage = 2 AND (subject LIKE 'Proposed new time:%' OR subject LIKE 'New Time Proposed:%');
";

/// Start and end.
pub type Times = (When, When);

/// A calendar file about one meeting is small. Anything larger is not read here.
const LARGEST: i64 = 500_000;

/// What the message says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub uid: String,
    /// Which time of a series, as its rule gave it.
    pub recurrence: Option<When>,
    /// The same, as Exchange writes it: only the day.
    pub day: Option<Date>,
    pub original: Option<Times>,
    pub proposed: Times,
    /// Who suggests it, if that is not the sender.
    pub by: Option<(String, String)>,
}

/// What came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The meeting is at the proposed time.
    Accepted,
    /// It is not, and it still could be.
    Waiting,
    /// The time went by and the meeting had not moved.
    NotAccepted,
    /// The meeting moved, but to neither of the two.
    Moved,
    Cancelled,
    /// The same person proposed something else later.
    Replaced,
    /// The meeting is not on any calendar that InWatch has.
    NotOnCalendar,
    /// This account has no calendar in InWatch, or it is not complete yet.
    NoCalendar,
}

/// A proposal as it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    /// The person proposed it. Otherwise somebody else did.
    pub own: bool,
    pub by: Address,
    /// The person organizes the meeting, so the answer is up to them.
    pub mine: bool,
    /// `None` if the message does not say.
    pub original: Option<Times>,
    pub proposed: Times,
    /// When the calendar has the meeting now.
    pub now: Option<Times>,
    pub outcome: Outcome,
    /// The calendar cannot be checked at the moment. This is as of then.
    pub as_of: Option<i64>,
}

// ---- Reading ----

/// Whether a file may say what is proposed. Services name the same thing in several ways.
pub(crate) fn may_tell(a: &Attachment) -> bool {
    let mime = a.mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    a.size <= LARGEST && (["text/calendar", "application/ics"].contains(&mime.as_str()) || a.name.to_ascii_lowercase().ends_with(".ics"))
}

/// Reads the calendar file of a proposal (RFC 5546, METHOD:COUNTER). Other calendar files give nothing.
pub(crate) fn from_file(data: &[u8]) -> Option<Proposal> {
    let file = Block::read(&String::from_utf8_lossy(data)).ok()?;
    if !file.says("METHOD", "COUNTER") {
        return None;
    }
    let e = file.blocks.iter().find(|b| b.name == "VEVENT")?;
    let zones = Zones { file: &file, own: "UTC" };
    let at = |name: &str| zones.when(e.get(name)?).ok();
    let times = |a: &str, b: &str| fit(at(a)?, at(b)?);
    let by = e.get("ATTENDEE").filter(|_| e.all("ATTENDEE").count() == 1).and_then(|l| {
        let v = l.value.trim();
        let mail = v.get(..7).filter(|s| s.eq_ignore_ascii_case("mailto:")).map(|_| v[7..].to_string())?;
        Some((l.param("CN").filter(|n| *n != mail).unwrap_or_default(), mail))
    });
    let uid = e.text("UID");
    Some(Proposal {
        uid: meeting(&uid),
        day: day_in(&uid),
        recurrence: at("RECURRENCE-ID"),
        // Outlook adds these. Google writes the original time only in the subject.
        original: times("X-MS-OLK-ORIGINALSTART", "X-MS-OLK-ORIGINALEND"),
        proposed: times("DTSTART", "DTEND")?,
        by,
    })
}
/// Both must be of one kind and in order.
fn fit(a: When, b: When) -> Option<Times> {
    (a.is_day() == b.is_day() && a.index() <= b.index()).then_some((a, b))
}

/// Reads a message that Microsoft Graph calls an `eventMessageResponse`.
pub(crate) fn from_graph(v: &Value, uid: &str) -> Option<Proposal> {
    let days = v["isAllDay"] == true;
    let at = |v: &Value| {
        let zone = v["timeZone"].as_str().filter(|z| *z != "UTC").map_or(Some("UTC".into()), zone_from)?;
        let t: DateTime = v["dateTime"].as_str()?.trim_end_matches('Z').parse().ok()?;
        Some(if days && t.time() == Time::midnight() { When::Day(t.date()) } else { When::local(t, &zone) })
    };
    let new = &v["proposedNewTime"];
    Some(Proposal {
        uid: meeting(uid),
        day: day_in(uid),
        recurrence: None,
        original: at(&v["startDateTime"]).zip(at(&v["endDateTime"])).and_then(|(a, b)| fit(a, b)),
        proposed: fit(at(&new["start"])?, at(&new["end"])?)?,
        by: None,
    })
}

/// Finds a proposal in what came with a message.
pub(crate) fn find(c: &Content) -> Option<Proposal> {
    c.attachments.iter().filter(|a| may_tell(a)).find_map(|a| from_file(a.data.as_deref()?))
}

pub(crate) fn save(tx: &Transaction, message: i64, p: &Proposal) -> Result<()> {
    let mut p = p.clone();
    if p.original.is_none() {
        let q = "SELECT coalesce(subject, '') FROM message WHERE id = ?";
        p.original = original_in(&tx.prepare_cached(q)?.query_row([message], |r| r.get::<_, String>(0))?);
    }
    tx.prepare_cached("INSERT OR REPLACE INTO proposal VALUES(?, ?, ?)")?.execute(params![message, p.uid, super::store::json(&p)])?;
    Ok(())
}

/// A name for a meeting that is the same in every calendar. Exchange packs the name that other services gave
/// a meeting into one of its own, and gives each time of a series a different one.
fn meeting(uid: &str) -> String {
    let uid = uid.trim();
    let exchange = uid.len() >= 80 && uid.len().is_multiple_of(2) && uid.bytes().all(|b| b.is_ascii_hexdigit());
    if !exchange || !uid.to_ascii_uppercase().starts_with("040000008200E00074C5B7101A82E008") {
        return uid.into();
    }
    let bytes: Vec<u8> = (0..uid.len() / 2).filter_map(|i| u8::from_str_radix(&uid[2 * i..2 * i + 2], 16).ok()).collect();
    if let Some(inside) = bytes[40..].strip_prefix(b"vCal-Uid\x01\0\0\0") {
        let end = inside.iter().position(|b| *b == 0).unwrap_or(inside.len());
        return String::from_utf8_lossy(&inside[..end]).into();
    }
    format!("{}00000000{}", &uid[..32], &uid[40..]).to_ascii_uppercase()
}
/// The day that Exchange writes into the name of one time of a series.
fn day_in(uid: &str) -> Option<Date> {
    let n = |a: usize, b: usize| i16::from_str_radix(uid.get(a..b)?, 16).ok();
    uid.to_ascii_uppercase()
        .starts_with("040000008200E00074C5B7101A82E008")
        .then(|| Date::new(n(32, 36)?, n(36, 38)? as i8, n(38, 40)? as i8).ok())?
}

// ---- The original time in Google's subject ----

/// Reads "Proposed new time: Title @ Wed Jun 24, 2026 12pm - 12:30pm (EDT) (Calendar)". Only English is
/// understood, and anything unexpected gives nothing, because a wrong time is worse than none.
fn original_in(subject: &str) -> Option<Times> {
    let s = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    let (_, s) = s.strip_prefix("Proposed new time: ")?.rsplit_once(" @ ")?;
    let (times, rest) = s.split_once(" (").unwrap_or((s, ""));
    let mut parts = times.split([',', ' ']).filter(|t| !t.is_empty());
    let (mut date, mut clocks) = (Partial::default(), vec![]);
    let mut dates = vec![];
    parts.try_for_each(|t| {
        if ["-", "\u{2013}"].contains(&t) {
            dates.push(std::mem::take(&mut date));
            return Some(());
        }
        date.add(t, &mut clocks)
    })?;
    dates.push(date);
    let first = dates[0].date()?;
    let last = match dates.get(1) {
        Some(d) if *d != Partial::default() => d.date()?,
        _ => first,
    };
    match (dates.len(), clocks.as_slice()) {
        (1 | 2, []) => fit(When::Day(first), When::Day(last.tomorrow().ok()?)),
        (2, [a, b]) => {
            let zone = zone_in(rest.split_once(')')?.0)?;
            let at = |d: Date, t: Time| When::Time { at: moment(d.to_datetime(t), &zone), zone: "UTC".into() };
            fit(at(first, *a), at(last, *b))
        }
        _ => None,
    }
}
#[derive(Default, PartialEq)]
struct Partial {
    year: Option<i16>,
    month: Option<i8>,
    day: Option<i8>,
}
impl Partial {
    fn date(&self) -> Option<Date> {
        Date::new(self.year?, self.month?, self.day?).ok()
    }
    /// Takes the next word. Nothing if it makes no sense there.
    fn add(&mut self, t: &str, clocks: &mut Vec<Time>) -> Option<()> {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        if let Some(m) = MONTHS.iter().position(|m| *m == t || (t == "Sept" && *m == "Sep")) {
            return self.month.replace(m as i8 + 1).is_none().then_some(());
        }
        if DAYS.contains(&t) {
            return Some(());
        }
        if let Ok(n) = t.parse::<i16>() {
            let new = if n > 31 { self.year.replace(n).is_none() } else { self.day.replace(n as i8).is_none() };
            return new.then_some(());
        }
        let low = t.to_ascii_lowercase();
        let (clock, half) = match (low.strip_suffix("am"), low.strip_suffix("pm")) {
            (Some(c), _) => (c, Some(0)),
            (_, Some(c)) => (c, Some(12)),
            _ => (low.as_str(), None),
        };
        let (h, m) = clock.split_once(':').unwrap_or((clock, "0"));
        let (h, m): (i8, i8) = (h.parse().ok()?, m.parse().ok()?);
        let h = match half {
            Some(half) => (1..=12).contains(&h).then_some(h % 12 + half)?,
            None => h,
        };
        clocks.push(Time::new(h, m, 0, 0).ok()?);
        Some(())
    }
}
/// Short names of zones, as Google writes them. Names that several countries use for different times are left out.
fn zone_in(name: &str) -> Option<TimeZone> {
    let hours = |h: f32| Offset::from_seconds((h * 3600.0) as i32).ok().map(TimeZone::fixed);
    if let Some(o) = name.strip_prefix("GMT").filter(|o| !o.is_empty()) {
        let sign = if o.starts_with('-') { -1.0 } else { 1.0 };
        let (h, m) = o.strip_prefix(['+', '-'])?.split_once(':').unwrap_or((&o[1..], "0"));
        return hours(sign * (h.parse::<f32>().ok()? + m.parse::<f32>().ok()? / 60.0));
    }
    hours(match name {
        "GMT" | "UTC" | "WET" => 0.0,
        "BST" | "CET" | "WEST" => 1.0,
        "CEST" | "EET" => 2.0,
        "EEST" => 3.0,
        "JST" => 9.0,
        "AEST" => 10.0,
        "AEDT" => 11.0,
        "NZST" => 12.0,
        "NZDT" => 13.0,
        "EDT" => -4.0,
        "EST" | "CDT" => -5.0,
        "CST" | "MDT" => -6.0,
        "MST" | "PDT" => -7.0,
        "PST" | "AKDT" => -8.0,
        "AKST" => -9.0,
        "HST" => -10.0,
        _ => return None,
    })
}

// ---- What came of it ----

fn same(a: &Times, b: &Times) -> bool {
    let one = |a: &When, b: &When| a.is_day() == b.is_day() && a.index() == b.index();
    one(&a.0, &b.0) && one(&a.1, &b.1)
}

/// One row of the calendar that may be the meeting.
struct Found {
    at: EventRef,
    kind: i64,
    account: i64,
    calendar: i64,
    removed: bool,
    uid: String,
    starts: i64,
}

impl Store {
    /// What a message proposes and how that stands, or `None` if it proposes nothing.
    pub fn proposal(&self, message: i64) -> Result<Option<Standing>> {
        let Some((p, account, date, sender)) = self.r().prepare_cached(
            "SELECT p.data, m.account, m.date, coalesce(m.sender, '') FROM proposal p JOIN message m ON m.id = p.message WHERE p.message = ?",
        )?
        .query_row([message], |r| {
            Ok((super::store::unjson::<Proposal>(0, &r.get::<_, String>(0)?)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?))
        })
        .optional()?
        else {
            return Ok(None);
        };
        let sender = addresses(&sender).into_iter().next().unwrap_or_else(|| Address::new(&sender, ""));
        let by = p.by.as_ref().map_or_else(|| sender.clone(), |(n, a)| Address::new(if n.is_empty() { &sender.name } else { n }, a));
        let mut s = Standing {
            own: self.is_own(account, &by.address)?,
            by,
            mine: false,
            original: p.original.clone(),
            proposed: p.proposed.clone(),
            now: None,
            outcome: Outcome::NotOnCalendar,
            as_of: None,
        };
        let status = self.calendar_status(account)?;
        let found = self.meeting(&p, account)?;
        let item = match &found {
            Some(f) if !f.removed => self.item(&f.at, "UTC")?,
            _ => None,
        };
        s.as_of = status.problem.and(status.last_ok).filter(|_| found.is_some());
        s.outcome = match (&found, item) {
            (Some(f), _) if f.removed => Outcome::Cancelled,
            (_, Some(i)) => {
                s.mine = i.mine;
                let now = (i.fields.start.clone(), i.fields.end.clone());
                let before = p.original.as_ref().unwrap_or(&now);
                let out = if i.called_off {
                    Outcome::Cancelled
                } else if same(&now, &p.proposed) {
                    Outcome::Accepted
                } else if self.replaced(message, &p, date)? {
                    Outcome::Replaced
                } else if !same(&now, before) {
                    Outcome::Moved
                } else if before.0.index().min(p.proposed.0.index()) <= now_ms() {
                    Outcome::NotAccepted
                } else {
                    Outcome::Waiting
                };
                s.now = Some(now);
                out
            }
            _ if status.incomplete => Outcome::NoCalendar,
            _ => Outcome::NotOnCalendar,
        };
        Ok(Some(s))
    }
    fn is_own(&self, account: i64, address: &str) -> Result<bool> {
        let q = "SELECT EXISTS(SELECT 1 FROM account WHERE id = ?1 AND address = ?2 COLLATE NOCASE)
            OR EXISTS(SELECT 1 FROM identity WHERE account = ?1 AND address = ?2 COLLATE NOCASE)";
        Ok(self.r().prepare_cached(q)?.query_row(params![account, address], |r| r.get(0))?)
    }
    /// Whether the same person proposed another time for the same meeting later.
    fn replaced(&self, message: i64, p: &Proposal, date: i64) -> Result<bool> {
        let db = self.r();
        let mut q = db.prepare_cached(
            "SELECT p.data, m.sender FROM proposal p JOIN message m ON m.id = p.message JOIN message o ON o.id = ?1
             WHERE p.uid = ?2 AND p.uid <> '' AND m.account = o.account AND m.date > ?3 AND m.sender IS o.sender",
        )?;
        let l = q.query_map(params![message, p.uid, date], |r| super::store::unjson::<Proposal>(0, &r.get::<_, String>(0)?))?;
        for n in l {
            let n = n?;
            // Another time of the same series is another matter.
            let apart = |a: &Option<When>, b: &Option<When>| matches!((a, b), (Some(a), Some(b)) if a.index() != b.index());
            let start = |p: &Proposal| p.original.as_ref().map(|o| o.0.clone());
            let other = if p.day != n.day {
                true
            } else if p.recurrence.is_some() {
                apart(&p.recurrence, &n.recurrence)
            } else {
                apart(&start(p), &start(&n))
            };
            if n.by == p.by && !other && !same(&n.proposed, &p.proposed) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Finds the meeting on the calendars, first on those of this account.
    fn meeting(&self, p: &Proposal, account: i64) -> Result<Option<Found>> {
        if p.uid.is_empty() {
            return Ok(None);
        }
        let mut l: Vec<Found> = {
            let db = self.r();
            let mut q = db.prepare_cached(
                "SELECT e.id, e.kind, coalesce(e.original, e.starts), c.account, c.id, e.removed, e.starts, json_extract(e.data, '$.uid')
                 FROM event e JOIN calendar c ON c.id = e.calendar JOIN account a ON a.id = c.account
                 WHERE c.gone = 0 AND c.own = 1 AND a.leaving = 0 ORDER BY c.account <> ?, c.main DESC, c.id, e.id",
            )?;
            let mut rows = q.query([account])?;
            let mut l = vec![];
            while let Some(r) = rows.next()? {
                let uid: String = r.get(7)?;
                if meeting(&uid) == p.uid {
                    let kind = r.get(1)?;
                    let original = if kind == 0 { None } else { Some(r.get::<_, rusqlite::types::Value>(2)?) };
                    let original = original.map(|v| match v {
                        rusqlite::types::Value::Text(t) => t,
                        rusqlite::types::Value::Integer(n) => n.to_string(),
                        _ => String::new(),
                    });
                    l.push(Found {
                        at: EventRef { event: Some(r.get(0)?), original, change: None },
                        kind,
                        account: r.get(3)?,
                        calendar: r.get(4)?,
                        removed: r.get(5)?,
                        starts: r.get(6)?,
                        uid,
                    });
                }
            }
            l
        };
        let Some((a, c)) = l.first().map(|f| (f.account, f.calendar)) else { return Ok(None) };
        l.retain(|f| f.account == a && f.calendar == c);
        if let Some(i) = l.iter().position(|f| f.kind == 0) {
            return Ok(Some(l.swap_remove(i)));
        }
        // One time of a series. The rule's time names it, and usually that is the original time as well.
        let first = p.recurrence.as_ref().or(p.original.as_ref().map(|o| &o.0));
        let key = first.map(When::key);
        let part = |f: &Found| f.kind == 2 || f.kind == 3;
        let i = p.day.and_then(|d| l.iter().position(|f| part(f) && day_in(&f.uid) == Some(d)));
        let i = i.or_else(|| l.iter().position(|f| part(f) && f.at.original == key && key.is_some()));
        // It had been moved before. Then only its place in the calendar at that time says which it is.
        let i = i.or_else(|| l.iter().position(|f| part(f) && first.is_some_and(|w| w.index() == f.starts)));
        if let Some(i) = i {
            return Ok(Some(l.swap_remove(i)));
        }
        let Some(i) = l.iter().position(|f| f.kind == 1).filter(|_| key.is_some()) else { return Ok(None) };
        let mut f = l.swap_remove(i);
        f.at.original = key;
        Ok(Some(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> When {
        When::local(s.parse().unwrap(), "UTC")
    }
    fn file(more: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nMETHOD:COUNTER\r\nBEGIN:VEVENT\r\nDTSTART:20260624T170000Z\r\nDTEND:20260624T173000Z\r\nUID:m1@example.com\r\n{more}END:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    #[test]
    fn calendar_files() {
        let p = from_file(file("ATTENDEE;CN=Kim Lee;PARTSTAT=TENTATIVE:MAILTO:kim@example.org\r\n").as_bytes()).unwrap();
        assert_eq!((p.uid.as_str(), p.original.clone()), ("m1@example.com", None));
        assert_eq!(p.proposed, (utc("2026-06-24T17:00"), utc("2026-06-24T17:30")));
        assert_eq!(p.by, Some(("Kim Lee".into(), "kim@example.org".into())));
        let p = from_file(file("X-MS-OLK-ORIGINALSTART;TZID=Eastern Standard Time:20260624T120000\r\nX-MS-OLK-ORIGINALEND;TZID=Eastern Standard Time:20260624T123000\r\nRECURRENCE-ID:20260624T150000Z\r\n").as_bytes()).unwrap();
        assert_eq!(p.original.unwrap().0.index(), utc("2026-06-24T16:00").index());
        assert_eq!(p.recurrence, Some(utc("2026-06-24T15:00")));
        // An invitation, a proposal without a time, and one that ends before it starts.
        for f in [
            file("").replace("COUNTER", "REQUEST"),
            file("").replace("DTSTART", "X"),
            file("").replace("DTEND:2026", "DTEND:2025"),
            "nonsense".into(),
        ] {
            assert_eq!(from_file(f.as_bytes()), None, "{f}");
        }
    }

    #[test]
    fn google_subjects() {
        let of = |s: &str| original_in(&format!("Proposed new time: Plan @ home @ {s}"));
        let day = |s: &str| When::Day(s.parse().unwrap());
        let is = |s: &str, a: &str, b: &str| assert_eq!(of(s), Some((utc(a), utc(b))), "{s}");
        is("Wed Jun 24, 2026 12pm - 12:30pm (EDT) (me@example.com)", "2026-06-24T16:00", "2026-06-24T16:30");
        is("Wed Jun 24, 2026 12am \u{2013} 11:30am (GMT+5:30) (A (b))", "2026-06-23T18:30", "2026-06-24T06:00");
        is("Wed 24 Jun 2026 14:00 - 15:00 (BST) (x)", "2026-06-24T13:00", "2026-06-24T14:00");
        is("Wed Jun 24, 2026 11pm - Thu Jun 25, 2026 1am (PDT) (x)", "2026-06-25T06:00", "2026-06-25T08:00");
        assert_eq!(of("Wed Jun 24, 2026 (x)"), Some((day("2026-06-24"), day("2026-06-25"))));
        assert_eq!(of("Wed Jun 24, 2026 - Fri Jun 26, 2026 (x)"), Some((day("2026-06-24"), day("2026-06-27"))));
        for s in [
            "",
            "Wed Jun 24, 2026 12pm - 12:30pm",
            "Wed Jun 24, 2026 12pm - 12:30pm (IST) (x)",
            "Weekly from 12pm to 12:30pm on Wednesday (EDT) (x)",
            "Wed Jun 24, 2026 13pm - 14pm (EDT) (x)",
            "Wed Jun 24, 2026 2pm - 1pm (EDT) (x)",
            "mer. 24 juin 2026 12:00 - 12:30 (CEST) (x)",
            "Wed Jun 24, 2026 12pm (EDT) (x)",
            "Wed Jun 32, 2026 12pm - 1pm (EDT) (x)",
        ] {
            assert_eq!(of(s), None, "{s}");
        }
        assert_eq!(original_in("Lunch @ Wed Jun 24, 2026 12pm - 12:30pm (EDT) (x)"), None);
    }

    #[test]
    fn names_of_meetings() {
        let id = |day: &str, data: &str| format!("040000008200E00074C5B7101A82E008{day}{}{}", "0".repeat(40), data);
        assert_eq!(meeting(&id("07EA0618", "AB12")), meeting(&id("00000000", "ab12")));
        assert_ne!(meeting(&id("00000000", "AB12")), meeting(&id("00000000", "AB13")));
        assert_eq!(day_in(&id("07EA0618", "AB12")), Some("2026-06-24".parse().unwrap()));
        assert_eq!(day_in(&id("00000000", "AB12")), None);
        let hex = |s: &[u8]| s.iter().map(|b| format!("{b:02X}")).collect::<String>();
        assert_eq!(meeting(&id("00000000", &hex(b"vCal-Uid\x01\0\0\0m1@example.com\0"))), "m1@example.com");
        assert_eq!(meeting(" m1@example.com "), "m1@example.com");
        assert_eq!(meeting("\u{e9}4000"), "\u{e9}4000");
    }

    /// Proposals that were here before InWatch could read them are read again, and nothing else is.
    #[test]
    fn older_messages_get_another_look() {
        let d = std::env::temp_dir().join(format!("inwatch-proposal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = Store::open(&d.join("mail.db"), &crate::store::Key([1; 32])).unwrap();
        let a = st.add_account("google", "me@example.com").unwrap();
        for (i, subject) in ["Proposed new time: Plan", "New Time Proposed: Plan", "Re: Proposed new time: Plan", "Plan"].iter().enumerate()
        {
            let q = "INSERT INTO message(account, remote_id, stage, date, subject) VALUES(?, ?, 2, 1, ?)";
            st.w().execute(q, params![a, i.to_string(), subject]).unwrap();
        }
        st.w().execute_batch(&format!("DROP TABLE proposal; {TABLES}")).unwrap();
        let stages: Vec<i64> =
            st.with_reader(|db| db.prepare("SELECT stage FROM message ORDER BY id")?.query_map([], |r| r.get(0))?.collect()).unwrap();
        assert_eq!(stages, [1, 1, 2, 2]);
        assert_eq!(st.status(a).unwrap().content_left, 2);
        drop(st);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn graph_answers() {
        let t = |h: u8| serde_json::json!({"dateTime": format!("2026-06-24T{h:02}:00:00.0000000"), "timeZone": "UTC"});
        let v = serde_json::json!({"startDateTime": t(16), "endDateTime": t(17), "proposedNewTime": {"start": t(18), "end": t(19)}});
        let p = from_graph(&v, "x").unwrap();
        assert_eq!(p.original, Some((utc("2026-06-24T16:00"), utc("2026-06-24T17:00"))));
        assert_eq!(p.proposed, (utc("2026-06-24T18:00"), utc("2026-06-24T19:00")));
        assert_eq!(from_graph(&serde_json::json!({"startDateTime": t(16), "proposedNewTime": null}), "x"), None);
    }
}
