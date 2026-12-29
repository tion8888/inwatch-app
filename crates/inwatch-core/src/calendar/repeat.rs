//! Repeating events. A rule is worked out on the clock of the zone it was planned in, so 9:00 stays
//! 9:00 when the clocks change.
use super::time::{DAY, When, known, moment, tz, wall};
use jiff::{
    ToSpan,
    civil::{Date, DateTime, Weekday},
    tz::TimeZone,
};
use std::collections::{BTreeSet, HashSet};

/// One time of a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Time {
    pub start: When,
    pub end: When,
}

type Utc = rrule::Tz;

/// The most times one series is worked out to, more than 250 years of every day. Rules come from other people's
/// invitations, and without an end to the work a single one could use up the memory.
const MOST: usize = 100_000;
const TOO_MANY: &str = "it repeats too many times";

/// Clock times go through the rule library as if they were UTC. Zones are applied afterwards.
fn to_chrono(t: DateTime) -> chrono::DateTime<Utc> {
    let ms = moment(t, &TimeZone::UTC);
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().with_timezone(&Utc::UTC)
}
fn from_chrono(t: chrono::DateTime<Utc>) -> DateTime {
    wall(t.timestamp_millis(), &TimeZone::UTC)
}

fn parts(rule: &str) -> impl Iterator<Item = (String, String)> + '_ {
    let r = rule.split_once(':').map_or(rule, |(_, r)| r);
    r.split(';').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().to_uppercase(), v.trim().to_uppercase()))
}
fn is(line: &str, name: &str) -> bool {
    line.get(..name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name)) && matches!(line.as_bytes().get(name.len()), Some(b':' | b';'))
}
fn write(name: &str, parts: &[(String, String)]) -> String {
    let l: Vec<String> = parts.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}:{}", l.join(";"))
}

/// Whether both repeat in the same way, however a service writes it, so that either rule could take the
/// place of the other. Ends are compared by the last time that really happens: "until the 21st" and
/// "until just before 9:00 on the 21st" look alike, but one of them has a time more.
pub fn same(a: (&When, &[String]), b: (&When, &[String])) -> bool {
    let ends = |lines: &[String]| lines.iter().any(|l| is(l, "RRULE") && parts(l).any(|(k, _)| k == "UNTIL"));
    let fits = |start: &When| last(start, a.1) == last(start, b.1);
    a.1 == b.1 || (normal(a.1) == normal(b.1) && (!ends(a.1) || (fits(a.0) && fits(b.0))))
}
/// Rules in a form that can be compared, apart from when they end. Services reorder the parts and add
/// defaults.
fn normal(lines: &[String]) -> BTreeSet<String> {
    let one = |l: &String| {
        if !is(l, "RRULE") {
            return l.trim().to_uppercase();
        }
        let mut p: Vec<_> = parts(l)
            .filter(|(k, v)| !(k == "INTERVAL" && v == "1") && k != "WKST")
            .map(|(k, v)| {
                let mut v: Vec<_> = v.split(',').map(str::to_string).collect();
                v.sort();
                let mut v = v.join(",");
                if k == "UNTIL" {
                    v.clear();
                }
                (k, v)
            })
            .collect();
        // "The last of 28, 29, 30" is how Microsoft's day 30 is written, which means the same to a person.
        let day =
            p.iter().find(|(k, v)| k == "BYMONTHDAY" && v.starts_with("28,")).and_then(|(_, v)| v.rsplit(',').next().map(str::to_string));
        if let Some(d) = day.filter(|_| p.iter().any(|(k, v)| k == "BYSETPOS" && v == "-1")) {
            p.retain(|(k, _)| k != "BYSETPOS");
            p.iter_mut().filter(|(k, _)| k == "BYMONTHDAY").for_each(|(_, v)| v.clone_from(&d));
        }
        p.sort();
        write("RRULE", &p)
    };
    lines.iter().map(one).collect()
}

/// A date or time as iCalendar writes it: `20261224`, `20261224T090000` or `20261224T090000Z`.
fn read(v: &str, zone: Option<&str>, like: &When) -> Option<When> {
    let n = |a: usize, b: usize| v.get(a..b)?.parse::<i16>().ok();
    let d = Date::new(n(0, 4)?, n(4, 6)? as i8, n(6, 8)? as i8).ok()?;
    let own = match like {
        When::Day(_) => return Some(When::Day(d)),
        When::Time { zone, .. } => zone,
    };
    let t = if v.len() > 8 {
        d.at(n(9, 11)? as i8, n(11, 13)? as i8, n(13, 15).unwrap_or(0) as i8, 0)
    } else {
        d.to_datetime(like.wall().time())
    };
    let z = if v.ends_with('Z') { TimeZone::UTC } else { zone.and_then(known).unwrap_or_else(|| tz(own)) };
    Some(When::Time { at: moment(t, &z), zone: own.clone() })
}
fn dates(line: &str, like: &When) -> Result<Vec<When>, String> {
    let (head, list) = line.split_once(':').ok_or("a repeat line without a value")?;
    let zone = head.split(';').find_map(|p| p.strip_prefix("TZID="));
    list.split(',').map(|v| read(v.trim(), zone, like).ok_or_else(|| format!("an unreadable date in a repeat rule: {v}"))).collect()
}

/// The last moment a rule allows.
fn until(rule: &str, like: &When) -> Result<Option<i64>, String> {
    let Some((_, v)) = parts(rule).find(|(k, _)| k == "UNTIL") else { return Ok(None) };
    // The last year there is stands for no end, and its last hours are past what a moment can say.
    if v.starts_with("9999") {
        return Ok(Some(i64::MAX));
    }
    let w = read(&v, None, like).ok_or_else(|| format!("an unreadable end of a repeat rule: {v}"))?;
    // Only a date: the whole of that day counts.
    Ok(Some(match (&w, like) {
        (When::Time { .. }, When::Time { zone, .. }) if v.len() == 8 => {
            let z = tz(zone);
            super::time::midnight(w.wall().date().saturating_add(1.day()), &z) - 1
        }
        _ => w.index(),
    }))
}

/// Every start that one rule gives, in order, for as long as `keep` allows. Each one is taken off `left`.
fn run(rule: &str, start: &When, left: &mut usize, mut keep: impl FnMut(&When) -> bool) -> Result<(), String> {
    // No calendar offers these, and finding the next time can take very long.
    if parts(rule).any(|(k, v)| k == "FREQ" && matches!(v.as_str(), "SECONDLY" | "MINUTELY")) {
        return Err("it repeats more often than every hour".into());
    }
    let last = until(rule, start)?;
    let text: Vec<_> = parts(rule).filter(|(k, _)| k != "UNTIL").collect();
    let text = write("RRULE", &text);
    let first = start.wall();
    let r: rrule::RRule<rrule::Unvalidated> =
        text["RRULE:".len()..].parse().map_err(|e| format!("a repeat rule InWatch cannot read: {e}"))?;
    let set = r.build(to_chrono(first)).map_err(|e| format!("a repeat rule InWatch cannot read: {e}"))?;
    let zone = match start {
        When::Day(_) => None,
        When::Time { zone, .. } => Some((tz(zone), zone)),
    };
    for t in &set {
        *left = left.checked_sub(1).ok_or(TOO_MANY)?;
        let t = from_chrono(t);
        let w = match &zone {
            None => When::Day(t.date()),
            Some((z, name)) => When::Time { at: moment(t, z), zone: (*name).clone() },
        };
        if last.is_some_and(|l| w.index() > l) || !keep(&w) {
            break;
        }
    }
    Ok(())
}

/// Every start of a series up to a moment, in order and without repeats.
fn starts(start: &When, lines: &[String], before: i64) -> Result<Vec<When>, String> {
    let mut all: Vec<When> = vec![];
    let mut not: HashSet<i64> = HashSet::new();
    let (mut rules, mut left) = (0, MOST);
    for l in lines.iter().map(|l| l.trim()) {
        if is(l, "RRULE") {
            rules += 1;
            run(l, start, &mut left, |w| {
                let ok = w.index() < before;
                if ok {
                    all.push(w.clone());
                }
                ok
            })?;
        } else if is(l, "EXRULE") {
            run(l, start, &mut left, |w| {
                not.insert(w.index());
                w.index() < before
            })?;
        } else if is(l, "RDATE") {
            all.extend(dates(l, start)?.into_iter().filter(|w| w.index() < before));
        } else if is(l, "EXDATE") {
            not.extend(dates(l, start)?.iter().map(When::index));
        } else if !l.is_empty() {
            return Err(format!("a repeat line InWatch does not know: {l}"));
        }
    }
    if rules == 0 && start.index() < before {
        all.push(start.clone());
    }
    all.retain(|w| !not.contains(&w.index()));
    all.sort_by_key(When::index);
    all.dedup_by_key(|w| w.index());
    Ok(all)
}

fn length(start: &When, end: &When) -> i64 {
    (end.index() - start.index()).max(0)
}
/// The end of an event of a given length. An 8 hour night shift stays 8 hours when the clocks change.
fn after(start: &When, end: &When, length: i64) -> When {
    match (start, end) {
        (When::Day(d), _) => When::Day(d.saturating_add((length / DAY).days())),
        (When::Time { at, zone }, When::Time { zone: z, .. }) => {
            When::Time { at: at + length, zone: if z.is_empty() { zone.clone() } else { z.clone() } }
        }
        (When::Time { at, zone }, _) => When::Time { at: at + length, zone: zone.clone() },
    }
}

/// The times of a series that touch the span from `from` up to `to`. Whole days count as in UTC, so
/// leave a day of room for them.
pub fn between(start: &When, end: &When, lines: &[String], from: i64, to: i64) -> Result<Vec<Time>, String> {
    let l = length(start, end);
    let all = starts(start, lines, to)?;
    let touches = |w: &When| w.index() + l > from || w.index() >= from;
    Ok(all.into_iter().filter(touches).map(|s| Time { end: after(&s, end, l), start: s }).collect())
}

/// Whether a series has a time that starts at this moment.
pub(super) fn gives(f: &super::Fields, original: &When) -> bool {
    let at = original.index();
    between(&f.start, &f.start, &f.repeat, at, at + 1).is_ok_and(|l| !l.is_empty())
}

/// When a series is over, or `None` if it never ends.
pub(crate) fn finish(start: &When, end: &When, lines: &[String]) -> Result<Option<i64>, String> {
    let endless = |l: &String| is(l, "RRULE") && !parts(l).any(|(k, _)| k == "UNTIL" || k == "COUNT");
    if lines.iter().any(endless) {
        run_check(start, lines)?;
        return Ok(None);
    }
    Ok(Some(starts(start, lines, i64::MAX)?.last().map_or(0, |w| w.index() + length(start, end))))
}
/// The start of the last time of a series that ends.
pub(crate) fn last(start: &When, lines: &[String]) -> Result<Option<When>, String> {
    Ok(starts(start, lines, i64::MAX)?.pop())
}
/// Fails if a line cannot be read, without working out more than the first time.
fn run_check(start: &When, lines: &[String]) -> Result<(), String> {
    starts(start, lines, start.index() + 1).map(drop)
}
/// Whether the lines form a rule that InWatch can work out.
pub fn check(start: &When, lines: &[String]) -> Result<(), String> {
    run_check(start, lines)
}

/// The rules before and after a cut.
type Halves = (Vec<String>, Vec<String>);

/// Splits a series: the lines for everything before `at`, and those for everything from then on.
/// `None` if nothing comes before.
pub(crate) fn split(start: &When, lines: &[String], at: &When) -> Result<Option<Halves>, String> {
    if at.index() <= start.index() {
        return Ok(None);
    }
    let (mut head, mut tail) = (vec![], vec![]);
    for l in lines {
        if !is(l, "RRULE") {
            // Dates outside a half have no effect there, except for added ones.
            if is(l, "RDATE") {
                let (a, b): (Vec<_>, Vec<_>) = dates(l, start)?.into_iter().partition(|w| w.index() < at.index());
                head.extend(added(&a));
                tail.extend(added(&b));
            } else {
                head.push(l.clone());
                tail.push(l.clone());
            }
            continue;
        }
        let mut p: Vec<_> = parts(l).collect();
        let count = p.iter().find(|(k, _)| k == "COUNT").and_then(|(_, v)| v.parse::<usize>().ok());
        let mut before = 0;
        run(l, start, &mut MOST.clone(), |w| {
            before += usize::from(w.index() < at.index());
            w.index() < at.index()
        })?;
        if let Some(c) = count {
            let mut t = p.clone();
            t.iter_mut().filter(|(k, _)| k == "COUNT").for_each(|(_, v)| *v = c.saturating_sub(before).max(1).to_string());
            tail.push(write("RRULE", &t));
        } else {
            tail.push(write("RRULE", &p));
        }
        p.retain(|(k, _)| k != "COUNT" && k != "UNTIL");
        p.push(("UNTIL".into(), end_before(at)));
        head.push(write("RRULE", &p));
    }
    Ok(Some((head, tail)))
}
fn end_before(at: &When) -> String {
    match at {
        When::Day(d) => d.saturating_sub(1.day()).strftime("%Y%m%d").to_string(),
        When::Time { at, .. } => wall(at - 1000, &TimeZone::UTC).strftime("%Y%m%dT%H%M%SZ").to_string(),
    }
}
pub(super) fn added(l: &[When]) -> Option<String> {
    list("RDATE", l)
}
fn list(name: &str, l: &[When]) -> Option<String> {
    let first = l.first()?;
    let v: Vec<String> = l
        .iter()
        .map(|w| match w {
            When::Day(d) => d.strftime("%Y%m%d").to_string(),
            When::Time { at, .. } => wall(*at, &TimeZone::UTC).strftime("%Y%m%dT%H%M%SZ").to_string(),
        })
        .collect();
    Some(format!("{name}{}:{}", if first.is_day() { ";VALUE=DATE" } else { "" }, v.join(",")))
}

const DAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
pub(crate) fn code(d: Weekday) -> &'static str {
    DAYS[d.to_monday_zero_offset() as usize]
}

/// Moves a whole series: the person dragged one time of it from `from` to `to` and chose all of them.
/// Returns the new start of the series and its new lines.
pub(crate) fn shift(start: &When, lines: &[String], from: &When, to: &When) -> Result<(When, Vec<String>), String> {
    let (a, b) = (from.wall(), to.wall());
    let days = a.date().until(b.date()).map_err(|e| e.to_string())?.get_days();
    let move_one = |w: &When| {
        let d = w.wall().date().saturating_add(days.days());
        match to {
            When::Day(_) => When::Day(d),
            When::Time { zone, .. } => When::local(d.to_datetime(b.time()), zone),
        }
    };
    let new = move_one(start);
    if days == 0 && from.is_day() == to.is_day() && from.same(to) {
        return Ok((new, lines.to_vec()));
    }
    let first = new.wall().date();
    let mut out = vec![];
    for l in lines {
        if is(l, "RDATE") || is(l, "EXDATE") {
            let name = if is(l, "RDATE") { "RDATE" } else { "EXDATE" };
            out.extend(list(name, &dates(l, start)?.iter().map(move_one).collect::<Vec<_>>()));
            continue;
        }
        if !is(l, "RRULE") {
            return Err("Change how often this repeats as well, because its rule is too unusual to move".into());
        }
        let mut p: Vec<_> = parts(l).collect();
        let freq = p.iter().find(|(k, _)| k == "FREQ").map_or(String::new(), |(_, v)| v.clone());
        for (k, v) in &mut p {
            match (k.as_str(), freq.as_str()) {
                ("UNTIL", _) => {
                    // What counts is the last time that really happens. The end itself may be on a later day.
                    let last = match last(start, std::slice::from_ref(l)) {
                        // Some services write the year 9999 for a series without an end.
                        Err(e) if e == TOO_MANY => continue,
                        l => l?.ok_or("This repeating event would never happen")?,
                    };
                    let d = last.wall().date().saturating_add(days.days());
                    *v = match &new {
                        When::Day(_) => d.strftime("%Y%m%d").to_string(),
                        When::Time { zone, .. } => {
                            let end = When::local(d.at(23, 59, 59, 0), zone).index();
                            wall(end, &TimeZone::UTC).strftime("%Y%m%dT%H%M%SZ").to_string()
                        }
                    };
                }
                _ if days == 0 => {}
                ("BYDAY", "WEEKLY") => {
                    let turned = v.split(',').map(|d| {
                        let i = DAYS.iter().position(|x| *x == d).ok_or("a weekday InWatch cannot read")?;
                        Ok(DAYS[(i as i32 + days).rem_euclid(7) as usize])
                    });
                    *v = turned.collect::<Result<Vec<_>, String>>()?.join(",");
                }
                ("BYMONTHDAY", "MONTHLY" | "YEARLY") if !v.contains([',', '-']) => *v = first.day().to_string(),
                ("BYMONTH", "YEARLY") if !v.contains(',') => *v = first.month().to_string(),
                // "The second Tuesday" becomes the same turn of the new weekday.
                ("BYDAY", "MONTHLY" | "YEARLY") if v.len() > 2 && !v.contains(',') => {
                    let last = v.starts_with('-') && first.day() + 7 > first.days_in_month();
                    let n = if last { -1 } else { (first.day() - 1) / 7 + 1 };
                    *v = format!("{n}{}", code(first.weekday()));
                }
                ("FREQ" | "INTERVAL" | "COUNT" | "WKST", _) => {}
                _ => return Err("Change how often this repeats as well, because its rule is too unusual to move".into()),
            }
        }
        out.push(write("RRULE", &p));
    }
    Ok((new, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: &str) -> When {
        When::local(t.parse().unwrap(), "America/New_York")
    }
    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }
    fn show(start: &When, l: &[String], n: usize) -> Vec<String> {
        let all = starts(start, l, start.index() + 4000 * DAY).unwrap();
        all.iter().take(n).map(|w| w.wall().strftime("%Y-%m-%d %H:%M").to_string()).collect()
    }

    /// Worked out with python-dateutil and Python's own time zones. See `tests/data/repeat.py`.
    #[test]
    fn matches_an_independent_calculation() {
        let cases: serde_json::Value = serde_json::from_str(include_str!("../../tests/data/repeat.json")).unwrap();
        let mut times = 0;
        for c in cases.as_array().unwrap() {
            let l: Vec<String> = serde_json::from_value(c["lines"].clone()).unwrap();
            let zone = c["zone"].as_str();
            let first = c["start"].as_str().unwrap();
            let start = match zone {
                Some(z) => When::local(first.parse().unwrap(), z),
                None => When::Day(first.parse().unwrap()),
            };
            let want: Vec<i64> = serde_json::from_value(c["times"].clone()).unwrap();
            let before = c["before"].as_i64().unwrap();
            let got: Vec<i64> = starts(&start, &l, before).unwrap_or_else(|e| panic!("{l:?}: {e}")).iter().map(When::index).collect();
            assert_eq!(got, want, "{l:?} from {first} in {zone:?}");
            times += got.len();
        }
        println!("{} rules, {times} times", cases.as_array().unwrap().len());
        assert!(times > 5000);
    }

    #[test]
    fn a_series_keeps_its_clock_time_and_skips_removed_dates() {
        let s = at("2026-03-02T09:00");
        let l = lines(&["RRULE:FREQ=WEEKLY;COUNT=4", "EXDATE;TZID=America/New_York:20260309T090000", "RDATE:20260310T130000Z"]);
        assert_eq!(show(&s, &l, 9), ["2026-03-02 09:00", "2026-03-10 09:00", "2026-03-16 09:00", "2026-03-23 09:00"]);
        // Removed by a time written in another zone.
        let l = lines(&["RRULE:FREQ=WEEKLY;COUNT=3", "EXDATE;TZID=Europe/London:20260309T130000"]);
        assert_eq!(show(&s, &l, 9), ["2026-03-02 09:00", "2026-03-16 09:00"]);
        assert!(starts(&s, &lines(&["RRULE:FREQ=SOMETIMES"]), i64::MAX).is_err());
        assert!(starts(&s, &lines(&["HELLO:1"]), i64::MAX).is_err());
    }

    /// An invitation can hold any rule, so none may take long or fill the memory.
    #[test]
    fn extreme_rules_end_quickly() {
        let s = at("1970-01-01T00:00");
        let sixty = (0..60).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let (from, to) = (s.index() + 20_100 * DAY, s.index() + 20_131 * DAY);
        let begun = std::time::Instant::now();
        for l in [
            "RRULE:FREQ=SECONDLY".into(),
            "RRULE:FREQ=SECONDLY;COUNT=2000000000".into(),
            "RRULE:FREQ=MINUTELY;UNTIL=99991231T000000Z".into(),
            "RRULE:FREQ=HOURLY;COUNT=2000000000".into(),
            format!("RRULE:FREQ=HOURLY;BYMINUTE={sixty};BYSECOND={sixty}"),
            format!("RRULE:FREQ=YEARLY;BYHOUR=0,1,2,3,4,5,6,7,8,9;BYMINUTE={sixty};BYSECOND={sixty};COUNT=2000000000"),
            format!("RRULE:FREQ=DAILY\nEXRULE:FREQ=HOURLY;BYMINUTE={sixty};BYSECOND={sixty}"),
            "RRULE:FREQ=HOURLY;BYMONTH=2;BYMONTHDAY=29;BYHOUR=3".into(),
            "RRULE:FREQ=HOURLY;BYMONTH=2;BYMONTHDAY=30".into(),
            "RRULE:FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30;COUNT=2000000000".into(),
        ] {
            let l: Vec<String> = l.lines().map(Into::into).collect();
            let one = std::time::Instant::now();
            let n = [between(&s, &s, &l, from, to).map(|t| t.len()), finish(&s, &s, &l).map(|_| 0), check(&s, &l).map(|_| 0)];
            println!("{:.60} {n:?} {:?}", l[l.len() - 1], one.elapsed());
        }
        assert!(begun.elapsed().as_secs() < 20, "{:?}", begun.elapsed());
        assert!(check(&s, &lines(&["RRULE:FREQ=SECONDLY"])).is_err());
        // An end so far away that it means none does not stop a series from showing, or from being moved.
        let far = lines(&["RRULE:FREQ=DAILY;UNTIL=99991231T000000Z"]);
        assert_eq!(between(&s, &s, &far, from, to).unwrap().len(), 31);
        assert!(shift(&s, &far, &s, &at("1970-01-02T10:00")).is_ok());
    }

    #[test]
    fn an_end_date_includes_that_whole_day() {
        let s = at("2026-03-02T21:00"); // Already the next day in UTC.
        assert_eq!(show(&s, &lines(&["RRULE:FREQ=DAILY;UNTIL=20260304"]), 9).len(), 3);
        assert_eq!(show(&s, &lines(&["RRULE:FREQ=DAILY;UNTIL=20260305T020000Z"]), 9).len(), 3);
        assert_eq!(show(&s, &lines(&["RRULE:FREQ=DAILY;UNTIL=20260305T015959Z"]), 9).len(), 2);
        let d = When::Day("2026-03-02".parse().unwrap());
        assert_eq!(show(&d, &lines(&["RRULE:FREQ=DAILY;UNTIL=20260304"]), 9).len(), 3);
    }

    #[test]
    fn splitting_loses_and_repeats_nothing() {
        let s = at("2026-03-02T09:00");
        for l in
            ["RRULE:FREQ=WEEKLY;BYDAY=MO,TH;COUNT=20", "RRULE:FREQ=DAILY;INTERVAL=3;UNTIL=20260601T120000Z", "RRULE:FREQ=MONTHLY;BYDAY=1MO"]
        {
            let l = lines(&[l]);
            let whole = starts(&s, &l, s.index() + 400 * DAY).unwrap();
            let n = whole.len() / 2;
            let (head, tail) = split(&s, &l, &whole[n]).unwrap().unwrap();
            let mut both = starts(&s, &head, i64::MAX).unwrap();
            assert_eq!(both.len(), n);
            both.extend(starts(&whole[n], &tail, s.index() + 400 * DAY).unwrap());
            assert_eq!(both, whole, "{l:?}");
        }
        assert!(split(&s, &lines(&["RRULE:FREQ=DAILY"]), &s).unwrap().is_none());
    }

    #[test]
    fn moving_a_series_that_was_cut_brings_no_time_back() {
        let s = at("2026-06-01T09:00");
        let (head, _) = split(&s, &lines(&["RRULE:FREQ=DAILY"]), &at("2026-06-04T09:00")).unwrap().unwrap();
        for hour in ["07:00", "15:00"] {
            let (s, l) = shift(&s, &head, &s, &at(&format!("2026-06-01T{hour}"))).unwrap();
            assert_eq!(show(&s, &l, 9), ["01", "02", "03"].map(|d| format!("2026-06-{d} {hour}")));
        }
    }

    #[test]
    fn moving_a_series_moves_its_rule() {
        let s = at("2026-03-02T09:00"); // A Monday.
        let go = |l: &[&str], from: &str, to: &str| {
            let (s, l) = shift(&s, &lines(l), &at(from), &at(to)).unwrap();
            show(&s, &l, 3)
        };
        let weekly = ["RRULE:FREQ=WEEKLY;BYDAY=MO,WE"];
        assert_eq!(go(&weekly, "2026-03-09T09:00", "2026-03-10T14:00"), ["2026-03-03 14:00", "2026-03-05 14:00", "2026-03-10 14:00"]);
        assert_eq!(go(&["RRULE:FREQ=WEEKLY;BYDAY=MO,WE"], "2026-03-09T09:00", "2026-03-09T10:00")[0], "2026-03-02 10:00");
        assert_eq!(go(&["RRULE:FREQ=MONTHLY;BYDAY=1MO"], "2026-04-06T09:00", "2026-04-07T09:00")[1], "2026-04-07 09:00");
        assert_eq!(go(&["RRULE:FREQ=MONTHLY;BYMONTHDAY=2"], "2026-04-02T09:00", "2026-04-05T09:00")[1], "2026-04-05 09:00");
        // The removed date stays removed, and the last one stays in.
        let l = ["RRULE:FREQ=DAILY;UNTIL=20260304T140000Z", "EXDATE:20260303T140000Z"];
        assert_eq!(go(&l, "2026-03-02T09:00", "2026-03-03T16:00"), ["2026-03-03 16:00", "2026-03-05 16:00"]);
        assert!(shift(&s, &lines(&["RRULE:FREQ=YEARLY;BYWEEKNO=10"]), &s, &at("2026-03-03T09:00")).is_err());
    }

    #[test]
    fn finds_the_end_and_compares_rules() {
        let (s, e) = (at("2026-03-02T09:00"), at("2026-03-02T10:00"));
        assert_eq!(finish(&s, &e, &lines(&["RRULE:FREQ=DAILY"])).unwrap(), None);
        assert_eq!(finish(&s, &e, &lines(&["RRULE:FREQ=DAILY;COUNT=2"])).unwrap(), Some(at("2026-03-03T10:00").index()));
        let n = |s: &str| normal(&lines(&[s]));
        assert_eq!(n("RRULE:FREQ=WEEKLY;INTERVAL=1;BYDAY=WE,MO;WKST=SU"), n("rrule:byday=MO,WE;freq=weekly"));
        assert_ne!(n("RRULE:FREQ=WEEKLY"), n("RRULE:FREQ=DAILY"));
    }

    #[test]
    fn two_ends_are_the_same_if_the_last_time_is() {
        let like = |start: &str, a: &str, b: &str| {
            let (s, l) = (at(start), |u: &str| lines(&[&format!("RRULE:FREQ=DAILY;UNTIL={u}")]));
            same((&s, &l(a)), (&s, &l(b)))
        };
        assert!(like("2026-06-02T09:00", "20260604", "20260604T130000Z")); // 9:00 in New York.
        assert!(!like("2026-06-02T09:00", "20260604", "20260604T125959Z"));
        // An evening there is already the next day in UTC.
        assert!(like("2026-06-02T21:00", "20260604", "20260605T010000Z"));
        assert!(!like("2026-06-02T21:00", "20260605", "20260605T010000Z"));
        let s = at("2026-06-02T09:00");
        assert!(!same((&s, &lines(&["RRULE:FREQ=DAILY"])), (&s, &lines(&["RRULE:FREQ=DAILY;UNTIL=20260604"]))));
    }

    #[test]
    fn a_long_running_series_is_quick_to_work_out() {
        let s = at("2010-01-04T09:00");
        let e = at("2010-01-04T10:00");
        let from = at("2026-12-21T00:00").index();
        let t = std::time::Instant::now();
        for _ in 0..100 {
            let r = between(&s, &e, &lines(&["RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"]), from, from + 7 * DAY).unwrap();
            assert_eq!(r.len(), 5);
        }
        println!("{:?} for each", t.elapsed() / 100);
    }
}
