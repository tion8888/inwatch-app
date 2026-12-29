//! Calendars: one combined, exact view over every account, and changes that are never lost.
//!
//! The interface reads [`Store::agenda`](crate::store::Store::agenda) and writes with
//! [`Store::new_event`](crate::store::Store::new_event) and its neighbours. [`sync::CalendarEngine`]
//! keeps the local copy matching the server and delivers the changes. A new calendar service is added
//! by implementing [`CalendarProvider`]. IDs such as CAL-1 refer to `docs/reliability.md`.
pub mod agenda;
pub mod caldav;
pub mod changes;
pub mod check;
mod dav;
pub mod google;
mod ics;
pub mod links;
pub mod microsoft;
pub mod proposal;
pub mod repeat;
mod store;
pub mod sync;
pub mod time;
pub mod trial;
mod vevent;

pub use agenda::{EventRef, Item, Saved};
pub use changes::{Notify, SaveError, Scope, Unsaved};
pub use links::Join;
pub use proposal::{Outcome, Proposal, Standing};
pub(crate) use store::TABLES;
pub use store::{Calendar, CalendarStatus};
pub use time::When;

use crate::provider::{Position, Result};
use serde::{Deserialize, Serialize};
use std::future::Future;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Answer {
    #[default]
    Waiting,
    Accepted,
    Tentative,
    Declined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Busy {
    #[default]
    Busy,
    Free,
    Tentative,
    Away,
    Elsewhere,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Guest {
    pub email: String,
    pub name: String,
    pub optional: bool,
    /// A room or equipment.
    pub resource: bool,
    pub answer: Answer,
}

/// Everything about an event that a person can edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fields {
    pub title: String,
    pub start: When,
    /// The first moment, or the first day, after the event.
    pub end: When,
    pub place: String,
    /// HTML. Clean it before showing it.
    pub notes: String,
    /// Without the person themselves, unless the service lists them.
    pub guests: Vec<Guest>,
    /// iCalendar lines such as `RRULE:FREQ=WEEKLY;BYDAY=MO`. Empty for an event that happens once.
    pub repeat: Vec<String>,
    pub busy: Busy,
    pub private: bool,
    /// Minutes before the start. `None` means the calendar's own default.
    pub reminders: Option<Vec<i64>>,
    /// Whether the service's own online meeting (Meet or Teams) belongs to the event.
    pub online: bool,
}
impl Fields {
    pub fn new(title: &str, start: When, end: When) -> Self {
        Fields {
            title: title.into(),
            start,
            end,
            place: String::new(),
            notes: String::new(),
            guests: vec![],
            repeat: vec![],
            busy: Busy::Busy,
            private: false,
            reminders: None,
            online: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Single,
    /// The rule behind a repeating event.
    Series,
    /// One time of a series, listed by a service that works them out itself. Only its times count. The
    /// rest comes from the series.
    Occurrence,
    /// One time of a series that differs from the rest.
    Exception,
}

/// An event as the server has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub remote_id: String,
    pub kind: Kind,
    /// Changes whenever the event does.
    pub version: String,
    /// When it last changed, in milliseconds since 1970. 0 if the service does not say.
    pub updated: i64,
    /// Shared by every copy of a meeting.
    pub uid: String,
    /// The series this belongs to, and the time that the rule gave it.
    pub series: Option<String>,
    pub original: Option<When>,
    /// This time of the series was removed.
    pub removed: bool,
    /// The organizer called it off, and the service kept it on the calendar.
    pub called_off: bool,
    pub fields: Fields,
    pub organizer: String,
    /// The person organizes this, or nobody else is involved.
    pub mine: bool,
    /// `None` when there is nothing to answer.
    pub my_answer: Option<Answer>,
    pub can_edit: bool,
    pub join: Option<Join>,
    pub web_link: String,
    /// The key of the request that created it, where the service says so and it is not part of the ID.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub made_by: String,
}

/// A calendar as the server lists it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteCalendar {
    pub remote_id: String,
    pub name: String,
    pub color: String,
    /// tz database name.
    pub zone: String,
    pub main: bool,
    /// The person's own, not a colleague's. Only these have invitations and conflicts.
    pub own: bool,
    pub can_edit: bool,
    pub reminders: Vec<i64>,
}

/// The calendar a request is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub remote_id: String,
    pub zone: String,
}

#[derive(Debug, Clone)]
pub enum Change {
    Changed(Box<Event>),
    /// Gone, together with every time of it if it was a series.
    Gone(String),
    /// Everything there is of one event or series. Any other part of it is gone.
    Only(String, Vec<String>),
    /// InWatch could not read this one. The others go on (SYNC-3).
    Unreadable(String, String),
}

#[derive(Debug)]
pub struct Changes {
    pub items: Vec<Change>,
    /// Covers exactly the items above.
    pub next: Position,
    pub more: bool,
}

/// What a service does differently from the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Traits {
    /// It lists every single time of a series, but only within a window of dates.
    pub lists_times: bool,
    /// It always tells guests about a change, whatever the person would like.
    pub always_tells: bool,
    /// A new repeat rule, even one that only ends sooner, brings back every time that was changed or
    /// removed on its own.
    pub forgets_times: bool,
}

/// One account's calendars. Every method must finish within a deadline of its own.
pub trait CalendarProvider: Send + Sync + 'static {
    fn traits(&self) -> Traits;
    fn calendars(&self) -> impl Future<Output = Result<Vec<RemoteCalendar>>> + Send;
    /// What changed since a position, or everything. `window` is in milliseconds and matters only on a
    /// fresh start, for a service that lists times.
    fn changes(&self, c: &Target, since: Option<&Position>, window: (i64, i64)) -> impl Future<Output = Result<Changes>> + Send;
    /// Fails with `NotFound` if the event was deleted.
    fn event(&self, c: &Target, id: &str) -> impl Future<Output = Result<Event>> + Send;
    /// One time of a series, by the time the rule gave it.
    fn instance(&self, c: &Target, series: &str, original: &When) -> impl Future<Output = Result<Event>> + Send;
    /// The times of a series that were changed or removed on their own. Only asked of a service that
    /// forgets them.
    fn changed_times(&self, _c: &Target, _series: &Event) -> impl Future<Output = Result<Vec<Event>>> + Send {
        async { Ok(vec![]) }
    }
    /// The event that an earlier attempt with this key created, if any.
    fn find_created(&self, c: &Target, key: &str) -> impl Future<Output = Result<Option<Event>>> + Send;
    /// Using the same key again must never create a second event (CAL-3).
    fn create(&self, c: &Target, key: &str, f: &Fields, n: Notify) -> impl Future<Output = Result<Event>> + Send;
    /// Writes only the `changed` fields. Fails with `Server(412)` if the event is no longer as in `now`.
    fn update(&self, c: &Target, now: &Event, f: &Fields, changed: &[Field], n: Notify) -> impl Future<Output = Result<Event>> + Send;
    fn delete(&self, c: &Target, now: &Event, n: Notify) -> impl Future<Output = Result<()>> + Send;
    /// Answers an invitation. `tell` lets the organizer know.
    fn answer(&self, c: &Target, now: &Event, a: Answer, comment: &str, tell: bool) -> impl Future<Output = Result<()>> + Send;
}

/// The parts of an event that are compared and saved separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    Title,
    /// Start and end belong together.
    Time,
    Place,
    Notes,
    Guests,
    Repeat,
    Busy,
    Private,
    Reminders,
    Online,
}
impl Field {
    pub const ALL: [Field; 10] = [
        Field::Title,
        Field::Time,
        Field::Place,
        Field::Notes,
        Field::Guests,
        Field::Repeat,
        Field::Busy,
        Field::Private,
        Field::Reminders,
        Field::Online,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Time => "time",
            Field::Place => "place",
            Field::Notes => "notes",
            Field::Guests => "guests",
            Field::Repeat => "repeat",
            Field::Busy => "availability",
            Field::Private => "privacy",
            Field::Reminders => "reminders",
            Field::Online => "online meeting",
        }
    }
    /// Whether this part is the same in both, apart from how a service happens to write it.
    pub fn same(self, a: &Fields, b: &Fields) -> bool {
        match self {
            Field::Title => a.title.trim() == b.title.trim(),
            Field::Time => a.start.same(&b.start) && a.end.same(&b.end),
            Field::Place => a.place.trim() == b.place.trim(),
            Field::Notes => a.notes == b.notes || links::plain(&a.notes) == links::plain(&b.notes),
            Field::Guests => {
                let l = |f: &Fields| {
                    let mut l: Vec<_> = f.guests.iter().map(|g| (g.email.to_lowercase(), g.optional)).collect();
                    l.sort();
                    l
                };
                l(a) == l(b)
            }
            Field::Repeat => repeat::same((&a.start, &a.repeat), (&b.start, &b.repeat)),
            Field::Busy => a.busy == b.busy,
            Field::Private => a.private == b.private,
            Field::Reminders => a.reminders == b.reminders,
            Field::Online => a.online == b.online,
        }
    }
    pub(crate) fn copy(self, from: &Fields, to: &mut Fields) {
        match self {
            Field::Title => to.title.clone_from(&from.title),
            Field::Time => (to.start, to.end) = (from.start.clone(), from.end.clone()),
            Field::Place => to.place.clone_from(&from.place),
            Field::Notes => to.notes.clone_from(&from.notes),
            Field::Guests => to.guests.clone_from(&from.guests),
            Field::Repeat => to.repeat.clone_from(&from.repeat),
            Field::Busy => to.busy = from.busy,
            Field::Private => to.private = from.private,
            Field::Reminders => to.reminders.clone_from(&from.reminders),
            Field::Online => to.online = from.online,
        }
    }
}
