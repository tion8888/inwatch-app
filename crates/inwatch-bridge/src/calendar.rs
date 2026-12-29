//! Calendars, as the window sees them. The rules are in the core.
use crate::{Core, CoreError, Res, all, failed};
use inwatch_core::{
    calendar::{self as core, SaveError},
    view::clean,
};
use jiff::civil::Date;

impl From<SaveError> for CoreError {
    fn from(e: SaveError) -> Self {
        match e {
            SaveError::AskAboutGuests => CoreError::AskAboutGuests,
            SaveError::Correct(reason) => CoreError::Correct { reason },
            SaveError::Store(e) => e.into(),
        }
    }
}
fn date(s: &str) -> Res<Date> {
    s.parse().map_err(failed)
}

/// Defines an enum that looks the same on both sides.
macro_rules! twin {
    ($(#[$m:meta])* $n:ident = $c:path { $($v:ident),* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
        pub enum $n { $($v),* }
        impl From<$c> for $n {
            fn from(x: $c) -> Self { match x { $(<$c>::$v => $n::$v),* } }
        }
        impl From<$n> for $c {
            fn from(x: $n) -> Self { match x { $($n::$v => <$c>::$v),* } }
        }
    };
}
twin!(InvitationAnswer = core::Answer { Waiting, Accepted, Tentative, Declined });
twin!(Availability = core::Busy { Busy, Free, Tentative, Away, Elsewhere });
twin!(
    /// The person's choice about telling guests. Never choose it for them.
    TellGuests = core::Notify { Everyone, Nobody }
);
twin!(
    /// How much of a repeating event a change is about.
    EventScope = core::Scope { One, Following, All }
);

#[derive(Debug, Clone, uniffi::Record)]
pub struct Calendar {
    pub id: i64,
    pub account: i64,
    pub name: String,
    pub color: String,
    pub zone: String,
    pub main: bool,
    pub can_edit: bool,
    pub shown: bool,
    /// Guests always hear about changes here, so do not offer to save without telling them.
    pub always_tells: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct CalendarState {
    pub account: i64,
    pub checked_at: Option<i64>,
    pub problem: Option<String>,
    /// Some calendars are still being read for the first time.
    pub incomplete: bool,
    pub events: i64,
    pub set_aside: i64,
    pub unsaved: i64,
}

/// The start or end of an event.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EventTime {
    /// A whole day, such as "2026-12-24". It has no time zone.
    Day { date: String },
    /// Milliseconds since 1970, and the tz database zone it was planned in.
    Moment { at: i64, zone: String },
}
impl From<core::When> for EventTime {
    fn from(w: core::When) -> Self {
        match w {
            core::When::Day(d) => EventTime::Day { date: d.to_string() },
            core::When::Time { at, zone } => EventTime::Moment { at, zone },
        }
    }
}
impl TryFrom<EventTime> for core::When {
    type Error = CoreError;
    fn try_from(t: EventTime) -> Res<Self> {
        Ok(match t {
            EventTime::Day { date: d } => core::When::Day(date(&d)?),
            EventTime::Moment { at, zone } => core::When::Time { at, zone },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EventGuest {
    pub email: String,
    pub name: String,
    pub optional: bool,
    pub resource: bool,
    pub answer: InvitationAnswer,
}
impl From<core::Guest> for EventGuest {
    fn from(g: core::Guest) -> Self {
        EventGuest { email: g.email, name: g.name, optional: g.optional, resource: g.resource, answer: g.answer.into() }
    }
}
impl From<EventGuest> for core::Guest {
    fn from(g: EventGuest) -> Self {
        core::Guest { email: g.email, name: g.name, optional: g.optional, resource: g.resource, answer: g.answer.into() }
    }
}

/// Everything about an event that the person can edit. Pass back what they left alone unchanged.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EventFields {
    pub title: String,
    pub start: EventTime,
    /// The first moment, or the first day, after the event.
    pub end: EventTime,
    pub place: String,
    /// As the service has it. To show it, use the clean copy in [`CalendarEvent`].
    pub notes: String,
    pub guests: Vec<EventGuest>,
    /// iCalendar lines such as `RRULE:FREQ=WEEKLY;BYDAY=MO`. Empty for an event that happens once.
    pub repeat: Vec<String>,
    pub availability: Availability,
    pub private: bool,
    /// Minutes before the start. Nothing means the calendar's own default.
    pub reminders: Option<Vec<i64>>,
    /// Whether the event has the service's own online meeting (Meet or Teams).
    pub online: bool,
}
impl From<core::Fields> for EventFields {
    fn from(f: core::Fields) -> Self {
        EventFields {
            title: f.title,
            start: f.start.into(),
            end: f.end.into(),
            place: f.place,
            notes: f.notes,
            guests: all(f.guests),
            repeat: f.repeat,
            availability: f.busy.into(),
            private: f.private,
            reminders: f.reminders,
            online: f.online,
        }
    }
}
impl TryFrom<EventFields> for core::Fields {
    type Error = CoreError;
    fn try_from(f: EventFields) -> Res<Self> {
        Ok(core::Fields {
            title: f.title,
            start: f.start.try_into()?,
            end: f.end.try_into()?,
            place: f.place,
            notes: f.notes,
            guests: all(f.guests),
            repeat: f.repeat,
            busy: f.availability.into(),
            private: f.private,
            reminders: f.reminders,
            online: f.online,
        })
    }
}

/// Points at one thing on the calendar. Keep it as it is. It stays valid while the event is saved.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct EventRef {
    pub event: Option<i64>,
    pub original: Option<String>,
    pub change: Option<i64>,
}
impl From<core::EventRef> for EventRef {
    fn from(r: core::EventRef) -> Self {
        EventRef { event: r.event, original: r.original, change: r.change }
    }
}
impl From<EventRef> for core::EventRef {
    fn from(r: EventRef) -> Self {
        core::EventRef { event: r.event, original: r.original, change: r.change }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EventSaved {
    /// The service has it.
    Yes,
    /// On its way, which normally takes a moment.
    Saving,
    /// Only on this computer. Show the reason. Nothing the person entered is lost.
    NotSaved { reason: String, next_step: String },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct CalendarEvent {
    pub at: EventRef,
    pub account: i64,
    pub calendar: i64,
    /// Milliseconds since 1970. For whole days, midnight in the zone that was asked for.
    pub starts: i64,
    pub ends: i64,
    /// The first day, and the day after the last one, for an event that takes whole days.
    pub first_day: Option<String>,
    pub day_after: Option<String>,
    pub fields: EventFields,
    /// The notes, safe to show as HTML.
    pub notes_html: String,
    pub repeats: bool,
    pub organizer: String,
    pub mine: bool,
    /// Nothing when there is nothing to answer.
    pub my_answer: Option<InvitationAnswer>,
    pub called_off: bool,
    pub can_edit: bool,
    pub join_service: Option<String>,
    pub join_url: Option<String>,
    pub web_link: String,
    pub saved: EventSaved,
    /// The change that `saved` is about, for trying again or discarding.
    pub change: Option<i64>,
    /// The person is busy with this. Free, declined and called off events do not count.
    pub takes_time: bool,
    /// Something else that takes time overlaps this.
    pub conflict: bool,
    /// Another calendar shows the same meeting.
    pub also_elsewhere: bool,
    pub warning: Option<String>,
}
impl From<core::Item> for CalendarEvent {
    fn from(i: core::Item) -> Self {
        let takes_time = i.takes_time();
        let (join_service, join_url) = i.join.map(|j| (j.service, j.url)).unzip();
        let (first_day, day_after) = i.days.map(|(a, b)| (a.to_string(), b.to_string())).unzip();
        CalendarEvent {
            at: i.at.into(),
            account: i.account,
            calendar: i.calendar,
            starts: i.starts,
            ends: i.ends,
            first_day,
            day_after,
            notes_html: shown(&i.fields.notes),
            fields: i.fields.into(),
            repeats: i.repeats,
            organizer: i.organizer,
            mine: i.mine,
            my_answer: i.my_answer.map(Into::into),
            called_off: i.called_off,
            can_edit: i.can_edit,
            join_service,
            join_url,
            web_link: i.web_link,
            saved: match i.saved {
                core::Saved::Yes => EventSaved::Yes,
                core::Saved::Saving => EventSaved::Saving,
                core::Saved::NotSaved(n) => EventSaved::NotSaved { reason: n.reason, next_step: n.next_step.into() },
            },
            change: i.change,
            takes_time,
            conflict: i.conflict,
            also_elsewhere: i.also_elsewhere,
            warning: i.warning,
        }
    }
}
/// Google's notes often break lines like plain text, even around links and bold words.
fn shown(notes: &str) -> String {
    let plain = !["<br", "<p", "<div", "<html"].iter().any(|t| notes.contains(t));
    clean(&if plain { notes.replace('\n', "<br>") } else { notes.into() })
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct UnsavedEvent {
    pub id: i64,
    pub account: i64,
    pub calendar: i64,
    /// "New event", "Change", "Removal" or "Answer".
    pub what: String,
    pub fields: EventFields,
    /// Nothing while everything goes as it should.
    pub reason: Option<String>,
    pub next_step: Option<String>,
    /// Someone else's version. The person chooses: `keep_mine`, or `discard_event_change` to use theirs.
    pub theirs: Option<EventFields>,
    /// The event was deleted elsewhere: `save_event_as_new`, or `discard_event_change`.
    pub only_as_new: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EventReminder {
    pub due: i64,
    pub event: CalendarEvent,
}

/// What came of a proposed new time. No service says so. It is worked out from the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ProposalOutcome {
    /// The meeting is at the proposed time.
    Accepted,
    Waiting,
    /// The time went by and the meeting had not moved.
    NotAccepted,
    /// The meeting moved to another time than either.
    Moved,
    Cancelled,
    /// The same person proposed something else later.
    Replaced,
    /// Cannot be known, because the meeting is not on the calendar.
    NotOnCalendar,
    /// Cannot be known, because this account's calendar is not here, or not completely.
    NoCalendar,
}

/// A message that suggests another time for a meeting.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MeetingProposal {
    /// The person using the app proposed it.
    pub own: bool,
    /// Who else did, by name if there is one.
    pub by: String,
    /// The person organizes the meeting, so the answer is up to them.
    pub mine: bool,
    /// Nothing if the message does not say.
    pub original: Option<MeetingTime>,
    pub proposed: MeetingTime,
    /// When the calendar has the meeting now.
    pub now: Option<MeetingTime>,
    pub outcome: ProposalOutcome,
    /// The calendar cannot be checked at the moment, and this is what it said then.
    pub as_of: Option<i64>,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MeetingTime {
    pub start: EventTime,
    /// The first moment, or the first day, after the meeting.
    pub end: EventTime,
}
impl From<(core::When, core::When)> for MeetingTime {
    fn from((a, b): (core::When, core::When)) -> Self {
        MeetingTime { start: a.into(), end: b.into() }
    }
}

/// Dates are written as "2026-12-24", and zones by their tz database names.
#[uniffi::export]
impl Core {
    /// What a message proposes and how that stands, or nothing if it proposes no new time. Ask again when
    /// something changed.
    pub fn proposal(&self, message: i64) -> Res<Option<MeetingProposal>> {
        use core::Outcome as O;
        Ok(self.store.proposal(message)?.map(|p| MeetingProposal {
            own: p.own,
            by: if p.by.name.is_empty() { p.by.address } else { p.by.name },
            mine: p.mine,
            original: p.original.map(Into::into),
            proposed: p.proposed.into(),
            now: p.now.map(Into::into),
            outcome: match p.outcome {
                O::Accepted => ProposalOutcome::Accepted,
                O::Waiting => ProposalOutcome::Waiting,
                O::NotAccepted => ProposalOutcome::NotAccepted,
                O::Moved => ProposalOutcome::Moved,
                O::Cancelled => ProposalOutcome::Cancelled,
                O::Replaced => ProposalOutcome::Replaced,
                O::NotOnCalendar => ProposalOutcome::NotOnCalendar,
                O::NoCalendar => ProposalOutcome::NoCalendar,
            },
            as_of: p.as_of,
        }))
    }
    pub fn calendars(&self) -> Res<Vec<Calendar>> {
        let l = self.store.calendars()?.into_iter();
        Ok(l.map(|c| Calendar {
            id: c.id,
            account: c.account,
            name: c.name,
            color: c.color,
            zone: c.zone,
            main: c.main,
            can_edit: c.can_edit,
            shown: c.shown,
            always_tells: c.always_tells,
        })
        .collect())
    }
    pub fn show_calendar(&self, calendar: i64, shown: bool) -> Res<()> {
        Ok(self.store.show_calendar(calendar, shown)?)
    }
    pub fn calendar_states(&self) -> Res<Vec<CalendarState>> {
        let mut out = vec![];
        for (account, ..) in self.store.accounts()? {
            let s = self.store.calendar_status(account)?;
            out.push(CalendarState {
                account,
                checked_at: s.last_ok,
                problem: s.problem,
                incomplete: s.incomplete,
                events: s.events,
                set_aside: s.set_aside,
                unsaved: s.unsaved,
            });
        }
        Ok(out)
    }

    /// Everything on the shown calendars from the start of `from` up to the start of `to`.
    pub fn calendar_events(&self, from: String, to: String, zone: String) -> Res<Vec<CalendarEvent>> {
        Ok(all(self.store.agenda(date(&from)?, date(&to)?, &zone)?))
    }
    /// Asks for dates that may be far away. Returns false while some are still on their way. Say so then.
    pub fn want_dates(&self, from: String, to: String, zone: String) -> Res<bool> {
        let z = core::time::tz(&zone);
        Ok(self.store.want_dates(core::time::midnight(date(&from)?, &z), core::time::midnight(date(&to)?, &z))?)
    }
    /// One event as it is now. Nothing if it is gone.
    pub fn event(&self, at: EventRef, zone: String) -> Res<Option<CalendarEvent>> {
        Ok(self.store.item(&at.into(), &zone)?.map(Into::into))
    }
    /// What else the person is busy with during an event, on every account.
    pub fn event_conflicts(&self, at: EventRef, zone: String) -> Res<Vec<CalendarEvent>> {
        let Some(i) = self.store.item(&at.into(), &zone)? else { return Ok(vec![]) };
        Ok(all(self.store.conflicts(&i, &zone)?))
    }
    /// Invitations that still need an answer.
    pub fn invitations(&self, zone: String) -> Res<Vec<CalendarEvent>> {
        Ok(all(self.store.invitations(&zone)?))
    }
    /// Reminders due from one moment up to another.
    pub fn event_reminders(&self, from: i64, to: i64, zone: String) -> Res<Vec<EventReminder>> {
        let l = self.store.reminders(from, to, &zone)?.into_iter();
        Ok(l.map(|(due, i)| EventReminder { due, event: i.into() }).collect())
    }

    /// These four show their result at once and save it in the background. When guests are involved and
    /// `tell` is missing, they fail with `AskAboutGuests`: ask the person, then call again.
    pub fn new_event(&self, calendar: i64, fields: EventFields, tell: Option<TellGuests>) -> Res<EventRef> {
        let change = self.store.new_event(calendar, &fields.try_into()?, tell.map(Into::into))?;
        Ok(EventRef { event: None, original: None, change: Some(change) })
    }
    pub fn change_event(&self, at: EventRef, scope: EventScope, fields: EventFields, tell: Option<TellGuests>) -> Res<()> {
        Ok(self.store.change_event(&at.into(), scope.into(), &fields.try_into()?, tell.map(Into::into))?)
    }
    pub fn delete_event(&self, at: EventRef, scope: EventScope, tell: Option<TellGuests>) -> Res<()> {
        Ok(self.store.delete_event(&at.into(), scope.into(), tell.map(Into::into))?)
    }
    /// `tell` lets the organizer know, with the comment.
    pub fn answer_invitation(&self, at: EventRef, scope: EventScope, answer: InvitationAnswer, comment: String, tell: bool) -> Res<()> {
        Ok(self.store.answer_invitation(&at.into(), scope.into(), answer.into(), &comment, tell)?)
    }

    /// Every change that the services have not confirmed.
    pub fn unsaved_events(&self) -> Res<Vec<UnsavedEvent>> {
        let mut out = vec![];
        for (account, ..) in self.store.accounts()? {
            out.extend(self.store.unsaved_events(account)?.into_iter().map(|u| {
                let (reason, next_step) = u.notice.map(|n| (n.reason, n.next_step.to_string())).unzip();
                UnsavedEvent {
                    id: u.id,
                    account: u.account,
                    calendar: u.calendar,
                    what: u.what.into(),
                    fields: u.fields.into(),
                    reason,
                    next_step,
                    theirs: u.theirs.map(Into::into),
                    only_as_new: u.only_as_new,
                }
            }));
        }
        Ok(out)
    }
    pub fn try_event_again(&self, change: i64) -> Res<()> {
        Ok(self.store.try_change_again(change)?)
    }
    /// Goes back to what the service has. Returns false while a request about it is under way.
    pub fn discard_event_change(&self, change: i64) -> Res<bool> {
        Ok(self.store.discard_change(change)?)
    }
    pub fn keep_mine(&self, change: i64) -> Res<()> {
        Ok(self.store.keep_mine(change)?)
    }
    pub fn save_event_as_new(&self, change: i64) -> Res<()> {
        Ok(self.store.save_as_new(change)?)
    }
}
