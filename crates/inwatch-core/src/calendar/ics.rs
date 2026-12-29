//! iCalendar text (RFC 5545), as CalDAV servers keep it. A file is read into lines and written back with
//! everything InWatch does not know still in it, so that saving never loses what another program added.
use super::time::{When, known, moment, tz, wall, zone_from, zones};
use jiff::{
    Timestamp, ToSpan,
    civil::{Date, DateTime},
    tz::{Offset, TimeZone},
};

/// One line, such as `DTSTART;TZID=Europe/Paris:20261224T090000`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub name: String,
    /// The values are as written, with their quotes.
    params: Vec<(String, String)>,
    pub value: String,
}
impl Line {
    pub fn new(name: &str, value: impl Into<String>) -> Self {
        Line { name: name.into(), params: vec![], value: value.into() }
    }
    pub fn text(name: &str, value: &str) -> Self {
        Self::new(name, escape(value))
    }
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.set_param(name, value);
        self
    }
    fn read(raw: &str) -> Option<Self> {
        let (mut quoted, mut cuts, mut end) = (false, vec![], None);
        for (i, c) in raw.char_indices() {
            match c {
                '"' => quoted = !quoted,
                ';' if !quoted => cuts.push(i),
                ':' if !quoted => {
                    end = Some(i);
                    break;
                }
                _ => {}
            }
        }
        // Some programs forget to close a quote.
        let end = end.or_else(|| raw.find(':'))?;
        cuts.retain(|c| *c < end);
        cuts.push(end);
        let name = raw[..cuts[0]].trim().to_ascii_uppercase();
        let params = cuts.windows(2).filter_map(|w| raw[w[0] + 1..w[1]].split_once('='));
        let params = params.map(|(k, v)| (k.trim().to_ascii_uppercase(), v.to_string())).collect();
        (!name.is_empty()).then(|| Line { name, params, value: raw[end + 1..].into() })
    }
    pub fn param(&self, name: &str) -> Option<String> {
        let v = &self.params.iter().find(|(k, _)| k == name)?.1;
        let v = v.strip_prefix('"').map_or(v.as_str(), |v| v.trim_end_matches('"'));
        Some(v.replace("^n", "\n").replace("^'", "\"").replace("^^", "^"))
    }
    pub fn is(&self, param: &str, value: &str) -> bool {
        self.param(param).is_some_and(|v| v.eq_ignore_ascii_case(value))
    }
    pub fn set_param(&mut self, name: &str, value: &str) {
        self.params.retain(|(k, _)| k != name);
        let v: String = value.chars().filter(|c| !c.is_control() || *c == '\n').collect();
        let v = v.replace('^', "^^").replace('\n', "^n").replace('"', "^'");
        let v = if v.contains([':', ';', ',']) { format!("\"{v}\"") } else { v };
        self.params.push((name.into(), v));
    }
    pub fn drop_param(&mut self, name: &str) {
        self.params.retain(|(k, _)| k != name);
    }
    pub fn plain(&self) -> String {
        unescape(&self.value)
    }
    /// Lines longer than 75 bytes continue on the next, which starts with a space.
    fn write(&self, out: &mut String) {
        let mut s = self.name.clone();
        for (k, v) in &self.params {
            s.push_str(&format!(";{k}={v}"));
        }
        s.push(':');
        s.push_str(&self.value);
        let mut width = 0;
        for c in s.chars() {
            if width + c.len_utf8() > 75 {
                out.push_str("\r\n ");
                width = 1;
            }
            out.push(c);
            width += c.len_utf8();
        }
        out.push_str("\r\n");
    }
}

fn escape(s: &str) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let s: String = s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    s.replace('\\', "\\\\").replace('\n', "\\n").replace(';', "\\;").replace(',', "\\,")
}
fn unescape(s: &str) -> String {
    let (mut out, mut i) = (String::with_capacity(s.len()), s.chars());
    while let Some(c) = i.next() {
        match c {
            '\\' => match i.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c) => out.push(c),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

/// A block between `BEGIN` and `END`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Block {
    pub name: String,
    pub lines: Vec<Line>,
    pub blocks: Vec<Block>,
}
impl Block {
    pub fn new(name: &str) -> Self {
        Block { name: name.into(), ..Block::default() }
    }
    /// Reads a whole file. Lines that make no sense are left out.
    pub fn read(text: &str) -> Result<Self, String> {
        let mut raw: Vec<String> = vec![];
        for l in text.trim_start_matches('\u{feff}').split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
            match (l.strip_prefix([' ', '\t']), raw.last_mut()) {
                (Some(more), Some(last)) => last.push_str(more),
                _ => raw.push(l.into()),
            }
        }
        let mut open: Vec<Block> = vec![];
        for l in raw.iter().filter_map(|l| Line::read(l)) {
            let deep = open.len();
            match (l.name.as_str(), open.last_mut()) {
                ("BEGIN", _) if deep < 20 => open.push(Block::new(&l.value.trim().to_ascii_uppercase())),
                ("END", _) => {
                    let done = open.pop().ok_or("a calendar file with an END too many")?;
                    match open.last_mut() {
                        Some(o) => o.blocks.push(done),
                        None if done.name == "VCALENDAR" => return Ok(done),
                        None => return Err("not a calendar file".into()),
                    }
                }
                (_, Some(o)) => o.lines.push(l),
                _ => return Err("not a calendar file".into()),
            }
        }
        Err("a calendar file that is cut off".into())
    }
    pub fn write(&self) -> String {
        let mut s = String::new();
        self.write_to(&mut s);
        s
    }
    fn write_to(&self, out: &mut String) {
        Line::new("BEGIN", &*self.name).write(out);
        self.lines.iter().for_each(|l| l.write(out));
        self.blocks.iter().for_each(|b| b.write_to(out));
        Line::new("END", &*self.name).write(out);
    }
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Line> {
        self.lines.iter().filter(move |l| l.name == name)
    }
    pub fn get(&self, name: &str) -> Option<&Line> {
        self.lines.iter().find(|l| l.name == name)
    }
    pub fn text(&self, name: &str) -> String {
        self.get(name).map(Line::plain).unwrap_or_default()
    }
    /// Whether a line has exactly this value.
    pub fn says(&self, name: &str, value: &str) -> bool {
        self.get(name).is_some_and(|l| l.value.trim().eq_ignore_ascii_case(value))
    }
    pub fn remove(&mut self, names: &[&str]) {
        self.lines.retain(|l| !names.contains(&l.name.as_str()));
    }
    /// Replaces every line of that name with this one, in the place of the first.
    pub fn set(&mut self, l: Line) {
        let at = self.lines.iter().position(|x| x.name == l.name);
        self.remove(&[&l.name]);
        self.lines.insert(at.unwrap_or(self.lines.len()), l);
    }
    /// The same, or no such line at all if there is nothing to say.
    pub fn set_text(&mut self, name: &str, value: &str) {
        if value.trim().is_empty() { self.remove(&[name]) } else { self.set(Line::text(name, value)) }
    }
}

// ---- Times ----

/// Reads `20261224`, `20261224T090000` or `20261224T090000Z`.
fn clock(v: &str) -> Option<(Date, Option<DateTime>, bool)> {
    let n = |a: usize, b: usize| v.get(a..b).filter(|s| s.bytes().all(|b| b.is_ascii_digit()))?.parse::<i16>().ok();
    let d = Date::new(n(0, 4)?, n(4, 6)? as i8, n(6, 8)? as i8).ok()?;
    if v.len() == 8 {
        return Some((d, None, false));
    }
    // A leap second counts as the one before.
    let t = jiff::civil::Time::new(n(9, 11)? as i8, n(11, 13)? as i8, (n(13, 15)? as i8).min(59), 0).ok()?;
    Some((d, Some(d.to_datetime(t)), v.ends_with(['Z', 'z'])))
}

/// The zones of one file, for reading its times.
pub(crate) struct Zones<'a> {
    pub file: &'a Block,
    /// Where a time without a zone belongs.
    pub own: &'a str,
}
impl Zones<'_> {
    pub fn when(&self, l: &Line) -> Result<When, String> {
        self.one(l, l.value.trim())
    }
    /// A line with several times, such as EXDATE. A period counts from its start.
    pub fn list(&self, l: &Line) -> Result<Vec<When>, String> {
        l.value.split(',').map(|v| self.one(l, v.trim().split('/').next().unwrap_or(""))).collect()
    }
    fn one(&self, l: &Line, v: &str) -> Result<When, String> {
        let (day, time, utc) = clock(v).ok_or_else(|| format!("an unreadable date: {v}"))?;
        let Some(t) = time else { return Ok(When::Day(day)) };
        if utc {
            return Ok(When::Time { at: moment(t, &TimeZone::UTC), zone: "UTC".into() });
        }
        let zone = match l.param("TZID") {
            None => self.own.to_string(),
            Some(id) => self.named(&id, day).ok_or_else(|| format!("an unknown time zone: {id}"))?,
        };
        Ok(When::local(t, &zone))
    }
    /// Programs give zones all sorts of names, and describe them in the same file.
    fn named(&self, id: &str, near: Date) -> Option<String> {
        let id = id.trim();
        let from = |id: &str| {
            let tail = |n: usize| id.rsplitn(n + 1, '/').take(n).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
            zone_from(id).or_else(|| (id.matches('/').count() > 1).then(|| zone_from(&tail(3)).or_else(|| zone_from(&tail(2))))?)
        };
        from(id).or_else(|| {
            let b = self.file.blocks.iter().find(|b| b.name == "VTIMEZONE" && b.text("TZID").trim() == id)?;
            ["X-LIC-LOCATION", "TZNAME"].iter().find_map(|n| from(&b.text(n))).or_else(|| described(b, near))
        })
    }
}

/// A known zone with the same clock as a description, around a date.
fn described(b: &Block, near: Date) -> Option<String> {
    let offset = |b: &Block| {
        let v = b.text("TZOFFSETTO");
        let v = v.trim();
        let n = |a: usize| v.get(a..a + 2).map_or(Some(0), |s| s.parse::<i32>().ok());
        let s = v.strip_prefix(['+', '-']).filter(|s| s.len() >= 4).and(Some((n(1)?) * 3600 + n(3)? * 60))?;
        Some(if v.starts_with('-') { -s } else { s })
    };
    let month = |b: &Block| b.text("DTSTART").get(4..6)?.parse::<i32>().ok();
    // The newest description of each kind counts.
    let part = |n: &str| b.blocks.iter().filter(|b| b.name == n).max_by_key(|b| b.text("DTSTART"));
    let standard = part("STANDARD").or_else(|| part("DAYLIGHT"))?;
    let normal = offset(standard)?;
    let summer = part("DAYLIGHT").map(|d| Some((offset(d)?, month(d)?))).unwrap_or(Some((normal, 1)))?;
    let north = summer.1 < 7;
    let (january, july) = if north { (normal, summer.0) } else { (summer.0, normal) };
    let at = |z: &str, m: i8| {
        let d = Date::new(near.year(), m, 15).ok()?;
        Some(tz(z).to_offset(Timestamp::from_millisecond(moment(d.at(12, 0, 0, 0), &TimeZone::UTC)).ok()?).seconds())
    };
    let fits = |z: &&str| at(z, 1) == Some(january) && at(z, 7) == Some(july);
    zones().find(fits).map(str::to_string)
}

/// Writes a time. One that falls in the hour that happens twice is written in UTC, which is exact.
pub(crate) fn time(name: &str, w: &When) -> Line {
    match w {
        When::Day(d) => Line::new(name, d.strftime("%Y%m%d").to_string()).with("VALUE", "DATE"),
        When::Time { at, zone } => {
            let local = w.wall();
            if zone != "UTC" && known(zone).is_some() && moment(local, &tz(zone)) == *at {
                Line::new(name, local.strftime("%Y%m%dT%H%M%S").to_string()).with("TZID", zone)
            } else {
                Line::new(name, stamp(*at))
            }
        }
    }
}
/// A moment in UTC.
pub(crate) fn stamp(ms: i64) -> String {
    wall(ms, &TimeZone::UTC).strftime("%Y%m%dT%H%M%SZ").to_string()
}

/// Length of time such as `-PT15M` or `P1DT2H`, in seconds.
pub(crate) fn duration(v: &str) -> Option<i64> {
    let v = v.trim();
    let (sign, v) = match v.strip_prefix('-') {
        Some(v) => (-1, v),
        None => (1, v.strip_prefix('+').unwrap_or(v)),
    };
    let (mut sum, mut n, mut any) = (0i64, None::<i64>, false);
    for c in v.strip_prefix(['P', 'p'])?.chars() {
        let unit = match c.to_ascii_uppercase() {
            'T' => continue,
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            c => {
                let d = i64::from(c.to_digit(10)?);
                n = Some(n.unwrap_or(0).checked_mul(10)?.checked_add(d)?);
                continue;
            }
        };
        sum = sum.checked_add(n.take()?.checked_mul(unit)?)?;
        any = true;
    }
    (any && n.is_none()).then_some(sign * sum)
}

// ---- Describing a zone ----

fn offset(o: Offset) -> String {
    let s = o.seconds();
    let a = s.abs();
    let tail = if a % 60 == 0 { String::new() } else { format!("{:02}", a % 60) };
    format!("{}{:02}{:02}{tail}", if s < 0 { '-' } else { '+' }, a / 3600, a / 60 % 60)
}

/// Describes a zone for the programs that do not know its name, from the year before `from` on.
pub(crate) fn describe(name: &str, from: i64) -> Block {
    let zone = tz(name);
    let mut out = Block::new("VTIMEZONE");
    out.lines.push(Line::new("TZID", name));
    let from = Timestamp::from_millisecond(from).unwrap_or(Timestamp::UNIX_EPOCH);
    let year = TimeZone::UTC.to_datetime(from).year() - 1;
    let start = Date::new(year, 1, 1).map_or(from, |d| TimeZone::UTC.to_timestamp(d.at(0, 0, 0, 0)).unwrap_or(from));
    let part = |t: Timestamp, before: Offset, after: Offset, summer: bool, rule: Option<String>| {
        let mut b = Block::new(if summer { "DAYLIGHT" } else { "STANDARD" });
        // On the clock as it was until then.
        b.lines.push(Line::new("DTSTART", before.to_datetime(t).strftime("%Y%m%dT%H%M%S").to_string()));
        b.lines.push(Line::new("TZOFFSETFROM", offset(before)));
        b.lines.push(Line::new("TZOFFSETTO", offset(after)));
        b.lines.extend(rule.map(|r| Line::new("RRULE", r)));
        b
    };
    let info = zone.to_offset_info(start);
    let mut before = info.offset();
    // Enough for the coming years, where the zone follows no rule.
    let all: Vec<_> = zone
        .following(start)
        .take(24)
        .map(|t| {
            let x = (t.timestamp(), before, t.offset(), t.dst().is_dst());
            before = t.offset();
            x
        })
        .collect();
    if all.is_empty() {
        out.blocks.push(part(Timestamp::UNIX_EPOCH, info.offset(), info.offset(), false, None));
        return out;
    }
    // Two changes a year, each on the same day of the week in the month: that is a rule.
    let rules: Option<Vec<String>> = (all.len() == 24)
        .then(|| {
            let of = |n: usize| {
                let same: Vec<DateTime> = all.iter().skip(n).step_by(2).map(|(t, b, ..)| b.to_datetime(*t)).collect();
                let every_year =
                    same.windows(2).all(|w| w[1].year() == w[0].year() + 1 && w[1].month() == w[0].month() && w[1].time() == w[0].time());
                let day = same[0].weekday();
                let nth = |k: i8| same.iter().all(|t| t.weekday() == day && (t.day() + 6) / 7 == k);
                let last = same.iter().all(|t| t.weekday() == day && t.day() + 7 > t.days_in_month());
                let k = (1..=4).find(|k| nth(*k)).or(last.then_some(-1)).filter(|_| every_year)?;
                Some(format!("FREQ=YEARLY;BYMONTH={};BYDAY={k}{}", same[0].month(), super::repeat::code(day)))
            };
            Some(vec![of(0)?, of(1)?])
        })
        .flatten();
    match rules {
        Some(r) => {
            for ((t, b, a, s), r) in all.into_iter().zip(r) {
                out.blocks.push(part(t, b, a, s, Some(r)));
            }
        }
        None => {
            out.blocks.push(part(start.checked_sub(24.hours()).unwrap_or(start), info.offset(), info.offset(), info.dst().is_dst(), None));
            out.blocks.extend(all.into_iter().map(|(t, b, a, s)| part(t, b, a, s, None)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: &str = "BEGIN:VTIMEZONE\r\nTZID:My Zone\r\nBEGIN:STANDARD\r\nDTSTART:20071104T020000\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:20070311T020000\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";

    #[test]
    fn what_is_not_understood_survives() {
        let t = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nATTENDEE;CN=\"Kim; Lee: x\";X-A=1:mailto:kim@example.com\r\nX-ODD;P=\"a,b\":{}\r\nSUMMARY:Caf\u{e9}\\, tea\\nand \\\\ more\r\nEND:VEVENT\r\n{ZONE}END:VCALENDAR\r\n",
            "y".repeat(40)
        );
        let b = Block::read(&t).unwrap();
        let e = &b.blocks[0];
        assert_eq!(e.get("ATTENDEE").unwrap().param("CN").as_deref(), Some("Kim; Lee: x"));
        assert_eq!(e.text("SUMMARY"), "Caf\u{e9}, tea\nand \\ more");
        assert_eq!(b.write(), t);
        let mut b = b;
        b.blocks[0].set(Line::text("SUMMARY", &"\u{e9}\u{1F600}, ".repeat(60)));
        b.blocks[0].lines[0].set_param("CN", "A \"B\"\r\nX:1");
        let w = b.write();
        assert!(w.split("\r\n").all(|l| l.len() <= 75), "{w}");
        assert_eq!(Block::read(&w).unwrap(), b);
        assert_eq!(b.blocks[0].lines[0].param("CN").as_deref(), Some("A \"B\"\nX:1"));
    }

    #[test]
    fn nonsense_is_an_error_and_never_a_crash() {
        for t in ["", "hello", "BEGIN:VCALENDAR", "END:VCALENDAR", "BEGIN:VEVENT\nEND:VEVENT", "\u{e9}:\nBEGIN:VCALENDAR\n;:\n\"\nX\"Y:1\n"]
        {
            assert!(Block::read(t).is_err(), "{t}");
        }
        assert!(Block::read(&"BEGIN:X\n".repeat(100_000)).is_err());
        for t in ["2026122", "20261324", "20261224T", "20261224T250000", "\u{e9}0261224", "2026-12-24", "20261224T09000"] {
            assert!(clock(t).is_none(), "{t}");
        }
        for t in ["", "P", "PT", "5M", "PT5", "P99999999999999999999D", "PXM"] {
            assert_eq!(duration(t), None, "{t}");
        }
        assert_eq!(
            (duration("-PT15M"), duration("P1DT2H"), duration("+P2W"), duration("PT0S")),
            (Some(-900), Some(93_600), Some(1_209_600), Some(0))
        );
    }

    #[test]
    fn times_are_read_in_any_zone() {
        let b = Block::read(&format!("BEGIN:VCALENDAR\r\n{ZONE}END:VCALENDAR\r\n")).unwrap();
        let z = Zones { file: &b, own: "Europe/Paris" };
        let read = |l: &str| z.when(&Line::read(l).unwrap());
        let ny = |t: &str| When::local(t.parse().unwrap(), "America/New_York");
        for id in [
            "America/New_York",
            "Eastern Standard Time",
            "/freeassociation.sourceforge.net/America/New_York",
            "\"/a/b/America/New_York\"",
            "My Zone",
        ] {
            assert!(read(&format!("DTSTART;TZID={id}:20260701T090000")).unwrap().same(&ny("2026-07-01T09:00")), "{id}");
        }
        assert_eq!(read("DTSTART:20260701T090000").unwrap(), When::local("2026-07-01T09:00".parse().unwrap(), "Europe/Paris"));
        assert_eq!(read("DTSTART:20260701T090000Z").unwrap(), When::local("2026-07-01T09:00".parse().unwrap(), "UTC"));
        assert_eq!(read("DTSTART;VALUE=DATE:20260701").unwrap(), When::Day("2026-07-01".parse().unwrap()));
        assert!(read("DTSTART;TZID=Nowhere:20260701T090000").is_err());
        let twice = When::Time { at: ny("2026-11-01T01:30").index() + 3_600_000, zone: "America/New_York".into() };
        assert_eq!(z.when(&time("DTSTART", &twice)).unwrap().index(), twice.index(), "the second 1:30");
        assert_eq!(time("DTSTART", &ny("2026-07-01T09:00")).value, "20260701T090000");
    }

    #[test]
    fn a_described_zone_is_recognized_again() {
        let from = "2026-06-01T00:00Z".parse::<Timestamp>().unwrap().as_millisecond();
        for (name, parts) in [
            ("America/New_York", 2),
            ("Europe/Berlin", 2),
            ("Australia/Sydney", 2),
            ("Asia/Kolkata", 1),
            ("Pacific/Auckland", 2),
            ("America/Phoenix", 1),
        ] {
            let mut b = describe(name, from);
            assert_eq!(b.blocks.len(), parts, "{name}: {}", b.write());
            b.lines[0].value = "Odd name".into();
            let found = described(&b, "2026-06-01".parse().unwrap()).unwrap();
            let (a, b) = (tz(name), tz(&found));
            for m in 0..12 {
                let t = Timestamp::from_millisecond(from + m * 30 * super::super::time::DAY).unwrap();
                assert_eq!(a.to_offset(t), b.to_offset(t), "{name} and {found}");
            }
        }
        let ny = describe("America/New_York", from).write();
        assert!(ny.contains("RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU") && ny.contains("BYMONTH=11;BYDAY=1SU"), "{ny}");
        assert!(ny.contains("DTSTART:20250309T020000"), "{ny}");
        assert!(describe("Europe/Berlin", from).write().contains("BYMONTH=10;BYDAY=-1SU"));
        assert!(describe("Africa/Casablanca", from).blocks.len() > 2, "no simple rule");
    }
}
