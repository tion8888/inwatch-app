//! Times a person offers in a message: chosen in the calendar, written as text anyone can read.
//!
//! Nothing here touches the calendar itself. Only the chosen times reach the message, never what the
//! person's other events are called.
use jiff::{Timestamp, ZonedDateTime, civil::Date, tz::TimeZone};
use std::fmt::Write;

/// From `start` up to `end`, in milliseconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub start: i64,
    pub end: i64,
}

/// In order, without the past, and with times that touch or overlap joined into one.
pub fn tidy(blocks: &[Block], now: i64) -> Vec<Block> {
    let mut l: Vec<Block> = blocks.iter().copied().filter(|b| b.start < b.end && b.end > now).collect();
    l.sort_by_key(|b| b.start);
    let mut out: Vec<Block> = vec![];
    for b in l {
        match out.last_mut() {
            Some(last) if b.start <= last.end => last.end = last.end.max(b.end),
            _ => out.push(b),
        }
    }
    out
}

/// `id` is a name such as "Europe/London". `name` is what people call it, from the system.
#[derive(Clone, Debug)]
pub struct Zone {
    pub id: String,
    pub name: String,
}

/// How the person's own system writes times.
#[derive(Clone, Copy, Debug, Default)]
pub struct Style {
    pub clock24: bool,
    pub day_first: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Written {
    pub html: String,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    NoTimes,
    NoZone,
    UnknownZone(String),
    OutOfRange,
}
impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::NoTimes => f.write_str("Choose at least one time that is not over yet."),
            Problem::NoZone => f.write_str("Choose a time zone."),
            Problem::UnknownZone(z) => write!(f, "InWatch does not know the time zone {z}."),
            Problem::OutOfRange => f.write_str("That time is too far away."),
        }
    }
}
impl std::error::Error for Problem {}

/// Writes the times by day, in the first zone. Every other zone follows each time in brackets.
pub fn write(blocks: &[Block], zones: &[Zone], style: Style, now: i64) -> Result<Written, Problem> {
    let blocks = tidy(blocks, now);
    if blocks.is_empty() {
        return Err(Problem::NoTimes);
    }
    let mut read = vec![];
    for z in zones {
        read.push((z, TimeZone::get(&z.id).map_err(|_| Problem::UnknownZone(z.id.clone()))?));
    }
    let ((main, tz), others) = read.split_first().ok_or(Problem::NoZone)?;
    let this_year = at(now, tz)?.year();

    let mut days: Vec<(Date, Vec<String>)> = vec![];
    for b in &blocks {
        let (start, end) = (at(b.start, tz)?, at(b.end, tz)?);
        let mut line = span(&start, &end, start.date(), style);
        for (z, tz) in others {
            let (s, e) = (at(b.start, tz)?, at(b.end, tz)?);
            write!(line, " ({} {})", span(&s, &e, start.date(), style), z.name).expect("a string");
        }
        match days.last_mut() {
            Some((d, l)) if *d == start.date() => l.push(line),
            _ => days.push((start.date(), vec![line])),
        }
    }

    let first = format!("I'm available at these times ({}):", main.name);
    let mut html = format!("<div style=\"margin-top:10px\">{}</div>", escape(&first));
    let mut text = first;
    for (d, lines) in days {
        let mut day = d.strftime(if style.day_first { "%A %-d %B" } else { "%A, %B %-d" }).to_string();
        // Without it, "January 4" written in December could be read as the past.
        if d.year() != this_year {
            write!(day, "{} {}", if style.day_first { "" } else { "," }, d.year()).expect("a string");
        }
        write!(html, "<div style=\"margin-top:10px\"><b>{day}</b></div><ul style=\"margin:2px 0 0;padding-left:22px\">").expect("a string");
        write!(text, "\n\n{day}").expect("a string");
        for l in lines {
            write!(html, "<li>{}</li>", escape(&l)).expect("a string");
            write!(text, "\n• {l}").expect("a string");
        }
        html.push_str("</ul>");
    }
    Ok(Written { html, text })
}

fn at(ms: i64, tz: &TimeZone) -> Result<ZonedDateTime, Problem> {
    Ok(Timestamp::from_millisecond(ms).map_err(|_| Problem::OutOfRange)?.to_zoned_datetime(tz.clone()))
}

/// Such as "9:00 – 10:30 AM". Names the weekday wherever it is not `day`, the one it is listed under.
fn span(start: &ZonedDateTime, end: &ZonedDateTime, day: Date, style: Style) -> String {
    let clock = |z: &ZonedDateTime, half: bool| {
        z.strftime(if style.clock24 {
            "%H:%M"
        } else if half {
            "%-I:%M %p"
        } else {
            "%-I:%M"
        })
        .to_string()
    };
    let weekday = |z: &ZonedDateTime| z.strftime("%a ").to_string();
    // Midnight still belongs to the evening before it.
    let midnight = end.time() == jiff::civil::Time::midnight() && end.date().yesterday().is_ok_and(|d| d == start.date());
    let same_day = start.date() == end.date() || midnight;
    let same_half = start.date() == end.date() && (start.hour() < 12) == (end.hour() < 12);
    let mut s = String::new();
    if start.date() != day {
        s += &weekday(start);
    }
    s += &clock(start, !same_half);
    s += " – ";
    if !same_day {
        s += &weekday(end);
    }
    s + &clock(end, true)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_millisecond()
    }
    fn b(start: &str, end: &str) -> Block {
        Block { start: ms(start), end: ms(end) }
    }
    fn zones(l: &[(&str, &str)]) -> Vec<Zone> {
        l.iter().map(|z| Zone { id: z.0.into(), name: z.1.into() }).collect()
    }
    fn eastern() -> Vec<Zone> {
        zones(&[("America/New_York", "Eastern Time")])
    }
    const NOW: &str = "2026-12-23T16:00:00Z";
    fn text(l: &[Block], z: &[Zone], style: Style) -> String {
        write(l, z, style, ms(NOW)).unwrap().text
    }

    #[test]
    fn joins_what_touches_and_leaves_out_the_past() {
        let l = [
            b("2026-12-28T16:00:00Z", "2026-12-28T17:00:00Z"),
            b("2026-12-28T14:00:00Z", "2026-12-28T15:00:00Z"),
            b("2026-12-28T15:00:00Z", "2026-12-28T15:30:00Z"),
            b("2026-12-22T14:00:00Z", "2026-12-22T15:00:00Z"),
            b("2026-12-29T14:00:00Z", "2026-12-29T14:00:00Z"),
        ];
        let want = [b("2026-12-28T14:00:00Z", "2026-12-28T15:30:00Z"), b("2026-12-28T16:00:00Z", "2026-12-28T17:00:00Z")];
        assert_eq!(tidy(&l, ms(NOW)), want);
        // A longer time swallows a shorter one inside it.
        let l = [b("2026-12-28T14:00:00Z", "2026-12-28T18:00:00Z"), b("2026-12-28T15:00:00Z", "2026-12-28T16:00:00Z")];
        assert_eq!(tidy(&l, 0), [l[0]]);
    }

    #[test]
    fn groups_by_day_and_names_another_year() {
        let l = [
            b("2027-01-04T14:00:00Z", "2027-01-04T15:00:00Z"),
            b("2026-12-28T14:00:00Z", "2026-12-28T15:30:00Z"),
            b("2026-12-28T16:30:00Z", "2026-12-28T18:00:00Z"),
        ];
        assert_eq!(
            text(&l, &eastern(), Style::default()),
            "I'm available at these times (Eastern Time):\n\nMonday, December 28\n• 9:00 – 10:30 AM\n• 11:30 AM – 1:00 PM\n\nMonday, January 4, 2027\n• 9:00 – 10:00 AM"
        );
        let other = text(&l, &eastern(), Style { clock24: true, day_first: true });
        assert!(other.contains("Monday 28 December\n• 09:00 – 10:30\n• 11:30 – 13:00"), "{other}");
        assert!(other.contains("Monday 4 January 2027"), "{other}");
    }

    #[test]
    fn a_second_zone_says_when_it_is_another_day() {
        let z = zones(&[("America/New_York", "Eastern Time"), ("Asia/Tokyo", "Japan Time")]);
        let t = text(
            &[b("2026-12-28T14:30:00Z", "2026-12-28T15:30:00Z"), b("2026-12-28T19:00:00Z", "2026-12-28T20:00:00Z")],
            &z,
            Style::default(),
        );
        assert!(t.contains("• 9:30 – 10:30 AM (11:30 PM – Tue 12:30 AM Japan Time)"), "{t}");
        assert!(t.contains("• 2:00 – 3:00 PM (Tue 4:00 – 5:00 AM Japan Time)"), "{t}");
    }

    #[test]
    fn days_follow_the_first_zone() {
        let l = [b("2026-12-29T02:00:00Z", "2026-12-29T03:00:00Z")];
        assert!(text(&l, &eastern(), Style::default()).contains("Monday, December 28\n• 9:00 – 10:00 PM"));
        assert!(text(&l, &zones(&[("Europe/London", "UK Time")]), Style::default()).contains("Tuesday, December 29\n• 2:00 – 3:00 AM"));
    }

    #[test]
    fn midnight_ends_the_same_evening() {
        let t = text(&[b("2026-12-29T03:00:00Z", "2026-12-29T05:00:00Z")], &eastern(), Style::default());
        assert!(t.contains("Monday, December 28\n• 10:00 PM – 12:00 AM"), "{t}");
    }

    #[test]
    fn clock_changes_keep_the_time_people_see() {
        // New York is on summer time from March 14, 2027. Nine in the morning is an hour earlier in UTC.
        let l = [b("2027-03-12T14:00:00Z", "2027-03-12T15:00:00Z"), b("2027-03-15T13:00:00Z", "2027-03-15T14:00:00Z")];
        // London changes two weeks later, so for those weeks it is four hours ahead, not five.
        let t = text(&l, &zones(&[("America/New_York", "Eastern Time"), ("Europe/London", "UK Time")]), Style::default());
        assert!(t.contains("March 12, 2027\n• 9:00 – 10:00 AM (2:00 – 3:00 PM UK Time)"), "{t}");
        assert!(t.contains("March 15, 2027\n• 9:00 – 10:00 AM (1:00 – 2:00 PM UK Time)"), "{t}");
    }

    #[test]
    fn says_what_is_wrong() {
        let l = [b("2026-12-28T14:00:00Z", "2026-12-28T15:00:00Z")];
        let w = |l: &[Block], z: &[Zone]| write(l, z, Style::default(), ms(NOW)).unwrap_err();
        assert_eq!(w(&[], &eastern()), Problem::NoTimes);
        assert_eq!(w(&l, &[]), Problem::NoZone);
        assert_eq!(w(&l, &zones(&[("Nowhere/Land", "x")])), Problem::UnknownZone("Nowhere/Land".into()));
        assert_eq!(w(&[Block { start: 0, end: i64::MAX }], &eastern()), Problem::OutOfRange);
    }

    #[test]
    fn a_zone_name_cannot_add_markup() {
        let l = [b("2026-12-28T14:00:00Z", "2026-12-28T15:00:00Z")];
        let h = write(&l, &zones(&[("America/New_York", "<img src=x>")]), Style::default(), ms(NOW)).unwrap().html;
        assert!(h.contains("&lt;img") && !h.contains("<img"), "{h}");
    }
}
