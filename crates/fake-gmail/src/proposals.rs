//! Messages that suggest another time for a meeting, each in the form its service has: Google's calendar
//! file with only the new time in it, the fields that Microsoft keeps beside a message, and the file that
//! Outlook sends to everyone else.
use super::*;
use jiff::{Timestamp, ToSpan, tz::TimeZone};

const ZONE: &str = "America/New_York";

/// Times are in milliseconds since 1970.
#[derive(Clone)]
pub struct NewTime {
    pub uid: String,
    pub title: String,
    /// As in a header: `Name <address>`.
    pub from: String,
    pub original: (i64, i64),
    pub proposed: (i64, i64),
    pub note: String,
}

fn show(ms: i64, format: &str) -> String {
    let t = TimeZone::get(ZONE).unwrap().to_datetime(Timestamp::from_millisecond(ms).unwrap());
    t.strftime(format).to_string()
}
fn utc(ms: i64, format: &str) -> String {
    Timestamp::from_millisecond(ms).unwrap().strftime(format).to_string()
}
/// "Tue Apr 23, 2024 10am - 10:45am (EDT)"
fn in_words((a, b): (i64, i64)) -> String {
    let clock = |ms| show(ms, "%-I:%M%P").replace(":00", "");
    let zone = TimeZone::get(ZONE).unwrap().to_offset_info(Timestamp::from_millisecond(a).unwrap()).abbreviation().to_string();
    format!("{} {} - {} ({})", show(a, "%a %b %-d, %Y"), clock(a), clock(b), zone)
}

/// The name of a meeting that began at another service, as Exchange packs it into its own.
fn packed(uid: &str) -> Vec<u8> {
    let mut b = vec![4, 0, 0, 0, 0x82, 0, 0xE0, 0, 0x74, 0xC5, 0xB7, 0x10, 0x1A, 0x82, 0xE0, 0x08];
    b.extend([0; 20]);
    b.extend((uid.len() as u32 + 13).to_le_bytes());
    b.extend(b"vCal-Uid\x01\0\0\0");
    b.extend(uid.as_bytes());
    b.push(0);
    b
}

impl Mailbox {
    /// A proposal in the inbox, or among the sent messages if the person made it. Returns its number.
    pub fn propose(&mut self, p: &NewTime) -> u64 {
        let own = p.from.contains(&format!("<{}>", self.address));
        let to = if own { "Pat Example <pat@example.org>" } else { &format!("Me <{}>", self.address) };
        let head = |subject: &str| {
            format!("From: {}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <new-time-{}@example.org>\r\n", p.from, self.total)
        };
        if self.microsoft {
            let i = self.receive(&format!(
                "{}Content-Type: text/plain\r\n\r\n{}\r\n",
                head(&format!("New Time Proposed: {}", p.title)),
                p.note
            ));
            let t = |ms| json!({"dateTime": utc(ms, "%Y-%m-%dT%H:%M:%S.0000000"), "timeZone": "UTC"});
            self.meetings.insert(
                i,
                json!({
                    "@odata.type": "#microsoft.graph.eventMessageResponse", "meetingMessageType": "meetingTenativelyAccepted",
                    "responseType": "tentativelyAccepted", "isAllDay": false, "type": "singleInstance",
                    "startDateTime": t(p.original.0), "endDateTime": t(p.original.1),
                    "proposedNewTime": {"start": t(p.proposed.0), "end": t(p.proposed.1)},
                    "GlobalObjectId": base64::engine::general_purpose::STANDARD.encode(packed(&p.uid))
                }),
            );
            if own {
                self.put(i, "SENT");
            }
            return i;
        }
        let outlook = self.imap.is_some();
        let stamp = |ms| utc(ms, "%Y%m%dT%H%M%SZ");
        let before = format!("X-MS-OLK-ORIGINALSTART:{}\r\nX-MS-OLK-ORIGINALEND:{}\r\n", stamp(p.original.0), stamp(p.original.1));
        let address = p.from.split(['<', '>']).nth(1).unwrap_or("");
        let file = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:COUNTER\r\nBEGIN:VEVENT\r\nDTSTART:{}\r\nDTEND:{}\r\n{}UID:{}\r\nATTENDEE;PARTSTAT=TENTATIVE:mailto:{address}\r\nSUMMARY:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            stamp(p.proposed.0),
            stamp(p.proposed.1),
            if outlook { &before } else { "" },
            p.uid,
            p.title
        );
        let (subject, text) = if outlook {
            (format!("New Time Proposed: {}", p.title), p.note.clone())
        } else {
            let name = p.from.split(" <").next().unwrap_or("");
            let when = in_words(p.proposed);
            (
                format!("Proposed new time: {} @ {} ({})", p.title, in_words(p.original), self.address),
                format!("{name} has replied \"Maybe\" to this invitation and proposed a new time: {when}\r\n\r\n\"{}\"", p.note),
            )
        };
        let i = self.receive(&format!(
            "{}MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"cut\"\r\n\r\n--cut\r\nContent-Type: text/plain; charset=\"utf-8\"\r\n\r\n{text}\r\n--cut\r\nContent-Type: text/calendar; charset=\"utf-8\"; method=COUNTER; name=\"invite.ics\"\r\nContent-Disposition: attachment; filename=\"invite.ics\"\r\n\r\n{file}\r\n--cut--\r\n",
            head(&subject)
        ));
        if own {
            self.put(i, "SENT");
        }
        i
    }

    /// Proposals for the meetings of the same names that `fake-calendar` shows.
    pub fn show_proposals(&mut self) {
        if self.imap.is_some() {
            return; // Its calendar has none of them.
        }
        let zone = TimeZone::get(ZONE).unwrap();
        let today = zone.to_datetime(Timestamp::now()).date();
        let at = |day: i64, h: i8, minutes: i64| {
            let a = zone.to_timestamp((today + day.days()).at(h, 0, 0, 0)).unwrap().as_millisecond();
            (a, a + minutes * 60_000)
        };
        let own = format!("Alex Rivera <{}>", self.address);
        let pat = "Pat Example <pat@example.org>";
        let l = if self.microsoft {
            [
                ("Vendor review", own.as_str(), at(22, 10, 60), at(22, 14, 60), "Could we do the afternoon instead?"),
                ("Budget check", &own, at(23, 9, 30), at(24, 11, 30), "I am travelling that morning."),
                ("Hiring sync", &own, at(23, 13, 30), at(23, 15, 30), "An hour or two later would help."),
            ]
        } else {
            [
                ("Roadmap review", pat, at(22, 15, 30), at(22, 16, 30), "I have a clash at 3."),
                ("Supplier call", pat, at(23, 10, 45), at(24, 11, 45), "Thursday is easier for the supplier."),
                ("Office tour", pat, at(-10, 9, 60), at(-9, 9, 60), "Could we do it a day later?"),
            ]
        };
        for (n, (title, from, original, proposed, note)) in l.into_iter().enumerate() {
            let uid = format!("{}@meetings.example", title.to_lowercase().replace(' ', "-"));
            let p = NewTime { uid, title: title.into(), from: from.into(), original, proposed, note: note.into() };
            let i = self.propose(&p);
            self.dated(i, if title == "Office tour" { 12 } else { 2 + n as u64 });
        }
    }
}
