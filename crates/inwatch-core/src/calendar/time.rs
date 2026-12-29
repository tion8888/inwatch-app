//! Moments, days and time zones.
use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::{TimeZone, TimeZoneDatabase},
};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub const DAY: i64 = 24 * 3_600_000;

/// The start or end of an event.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum When {
    /// A whole day. It is the same date everywhere, whatever the time zone.
    Day(Date),
    /// A moment in milliseconds since 1970, and the tz database zone it was planned in. A series
    /// keeps its clock time in that zone when the clocks change.
    Time { at: i64, zone: String },
}

impl When {
    /// A clock time in a zone. A time that the clocks skip moves forward, and one that happens twice
    /// means the first, as iCalendar (RFC 5545) says.
    pub fn local(t: DateTime, zone: &str) -> Self {
        When::Time { at: moment(t, &tz(zone)), zone: zone.into() }
    }
    pub fn is_day(&self) -> bool {
        matches!(self, When::Day(_))
    }
    /// Where this falls for someone in `zone`.
    pub fn at(&self, zone: &TimeZone) -> i64 {
        match self {
            When::Day(d) => midnight(*d, zone),
            When::Time { at, .. } => *at,
        }
    }
    /// The clock time where the event was planned. Midnight for a day.
    pub fn wall(&self) -> DateTime {
        match self {
            When::Day(d) => d.to_datetime(jiff::civil::Time::midnight()),
            When::Time { at, zone } => wall(*at, &tz(zone)),
        }
    }
    /// A number to order and look up events by. For days this is midnight UTC.
    pub(crate) fn index(&self) -> i64 {
        self.at(&TimeZone::UTC)
    }
    /// Tells the times of one series apart.
    pub fn key(&self) -> String {
        match self {
            When::Day(d) => d.to_string(),
            When::Time { at, .. } => at.to_string(),
        }
    }
    pub(crate) fn from_key(key: &str, like: &When) -> Option<When> {
        Some(match like {
            When::Day(_) => When::Day(key.parse().ok()?),
            When::Time { zone, .. } => When::Time { at: key.parse().ok()?, zone: zone.clone() },
        })
    }
    /// The same moment, in zones that agree. Services rename zones, so names alone say little.
    pub fn same(&self, o: &When) -> bool {
        match (self, o) {
            (When::Day(a), When::Day(b)) => a == b,
            (When::Time { at: a, zone: x }, When::Time { at: b, zone: y }) => a == b && (x == y || same_rules(&tz(x), &tz(y), *a)),
            _ => false,
        }
    }
}

/// The zone with this name. Unknown names count as UTC, which providers prevent by checking first.
pub fn tz(name: &str) -> TimeZone {
    known(name).unwrap_or(TimeZone::UTC)
}
pub(crate) fn known(name: &str) -> Option<TimeZone> {
    // The computer's own list is the freshest, but some systems leave out old names that services still use.
    static BUILT_IN: OnceLock<TimeZoneDatabase> = OnceLock::new();
    if name.is_empty() {
        return None;
    }
    TimeZone::get(name).or_else(|_| BUILT_IN.get_or_init(TimeZoneDatabase::bundled).get(name)).ok()
}
pub fn wall(ms: i64, zone: &TimeZone) -> DateTime {
    zone.to_datetime(Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH))
}
pub fn moment(t: DateTime, zone: &TimeZone) -> i64 {
    zone.to_ambiguous_timestamp(t).compatible().map_or(0, |t| t.as_millisecond())
}
pub fn midnight(d: Date, zone: &TimeZone) -> i64 {
    moment(d.to_datetime(jiff::civil::Time::midnight()), zone)
}

/// Whether two zones show the same clock around a moment, over a bit more than a year.
fn same_rules(a: &TimeZone, b: &TimeZone, around: i64) -> bool {
    (-1..=13).all(|m| {
        let t = Timestamp::from_millisecond(around + m * 30 * DAY).unwrap_or(Timestamp::UNIX_EPOCH);
        a.to_offset(t) == b.to_offset(t)
    })
}

/// Windows names, each with the zones it covers.
fn windows() -> &'static [(&'static str, Vec<&'static str>)] {
    static TABLE: OnceLock<Vec<(&str, Vec<&str>)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let lines = include_str!("windows_zones.txt").lines().filter(|l| !l.starts_with('#'));
        lines.filter_map(|l| l.split_once('=')).map(|(w, z)| (w, z.split(' ').collect())).collect()
    })
}

/// Reads a zone name from any service. Microsoft uses its own names.
pub(crate) fn zone_from(name: &str) -> Option<String> {
    if let Some((_, z)) = windows().iter().find(|(w, _)| w.eq_ignore_ascii_case(name)) {
        return Some(z[0].into());
    }
    known(name).map(|_| name.into())
}
/// The main zone of every region.
pub(crate) fn zones() -> impl Iterator<Item = &'static str> {
    windows().iter().map(|(_, z)| z[0])
}
/// Microsoft's name for a zone, or the closest one with the same clock.
pub(crate) fn zone_to_windows(name: &str, around: i64) -> Option<&'static str> {
    let find = |f: &dyn Fn(&Vec<&str>) -> bool| windows().iter().find(|(_, z)| f(z)).map(|(w, _)| *w);
    find(&|z| z.contains(&name)).or_else(|| {
        let t = known(name)?;
        find(&|z| same_rules(&t, &tz(z[0]), around))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_zones_translate_both_ways() {
        for (w, zones) in windows() {
            assert!(known(zones[0]).is_some(), "{w}: {}", zones[0]);
            assert_eq!(zone_to_windows(&zone_from(w).unwrap(), 0), Some(*w));
        }
        assert_eq!(zone_from("eastern standard time").as_deref(), Some("America/New_York"));
        assert_eq!(zone_from("Europe/Paris").as_deref(), Some("Europe/Paris"));
        assert_eq!(zone_from("tzone://Microsoft/Custom"), None);
        let now = 1_798_000_000_000;
        assert_eq!(zone_to_windows("Asia/Kolkata", now), Some("India Standard Time"), "a renamed zone");
        assert_eq!(zone_to_windows("Nowhere/Else", now), None);
    }

    #[test]
    fn clock_changes_follow_the_calendar_standard() {
        let at = |t: &str, z: &str| When::local(t.parse().unwrap(), z).index();
        let utc = |t: &str| t.parse::<Timestamp>().unwrap().as_millisecond();
        // Skipped: 02:30 did not exist. Repeated: 01:30 happened twice.
        assert_eq!(at("2026-03-08T02:30", "America/New_York"), utc("2026-03-08T07:30Z"));
        assert_eq!(at("2026-11-01T01:30", "America/New_York"), utc("2026-11-01T05:30Z"));
        // Midnight itself can be skipped.
        assert_eq!(midnight("2026-09-06".parse().unwrap(), &tz("America/Santiago")), utc("2026-09-06T04:00Z"));
    }

    #[test]
    fn renamed_zones_are_the_same_and_different_rules_are_not() {
        let t = |z: &str| When::Time { at: 1_798_000_000_000, zone: z.into() };
        assert!(t("Asia/Calcutta").same(&t("Asia/Kolkata")));
        assert!(!t("America/Phoenix").same(&t("America/Denver")), "same clock in winter only");
    }
}
