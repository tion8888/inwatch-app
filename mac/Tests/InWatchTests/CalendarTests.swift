import Bridge
import Foundation
import Testing
@testable import InWatch

@Suite struct CalendarTests {
    private let calendar: Foundation.Calendar = {
        var c = Foundation.Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "America/New_York")!
        c.firstWeekday = 1
        return c
    }()
    private func date(_ s: String) -> Date { try! Date(s, strategy: .iso8601) }
    private func fields(_ start: EventTime, _ end: EventTime) -> EventFields {
        EventFields(title: "Plan", start: start, end: end, place: "", notes: "One<br>Two", guests: [EventGuest(email: "pat@example.org", name: "Pat", optional: true, resource: false, answer: .accepted), EventGuest(email: "room@example.org", name: "Room", optional: false, resource: true, answer: .waiting)],
                    repeat: ["RRULE:FREQ=WEEKLY;WKST=SU;BYDAY=TU", "EXDATE;TZID=America/New_York:20270105T090000"], availability: .away, private: true, reminders: [5, 60], online: false)
    }
    private func event(_ f: EventFields, _ start: Moment, _ end: Moment, first: String? = nil, after: String? = nil) -> CalendarEvent {
        CalendarEvent(at: EventRef(event: 1, original: "", change: nil), account: 1, calendar: 1, starts: start, ends: end, firstDay: first, dayAfter: after, fields: f, notesHtml: "", repeats: true,
                      organizer: "", mine: true, myAnswer: nil, calledOff: false, canEdit: true, joinService: nil, joinUrl: nil, webLink: "", saved: .yes, change: nil, takesTime: true, conflict: false,
                      alsoElsewhere: false, warning: nil)
    }

    @Test func days() {
        let d = date("2026-12-23T16:00:00Z"), key = { Planner.key($0, calendar) }
        #expect(Planner.days(of: .week, at: d, calendar).map(key) == ["2026-12-20", "2026-12-21", "2026-12-22", "2026-12-23", "2026-12-24", "2026-12-25", "2026-12-26"])
        #expect(Planner.days(of: .workWeek, at: d, calendar).map(key) == ["2026-12-21", "2026-12-22", "2026-12-23", "2026-12-24", "2026-12-25"])
        let m = Planner.days(of: .month, at: d, calendar)
        #expect(m.count == 35 && key(m[0]) == "2026-11-29" && key(m[34]) == "2027-01-02")
        // Across both clock changes every column is still another date.
        #expect(Set(Planner.days(of: .month, at: date("2027-03-20T12:00:00Z"), calendar).map(key)).count == 35)
    }
    /// 9:00 stays 9:00 when an event is dragged past the night the clocks change, and keeps its length.
    @Test func movingAcrossClockChanges() throws {
        let a = Moment(date("2027-03-12T14:00:00Z")), f = fields(.moment(at: a, zone: "Europe/London"), .moment(at: a + 1_800_000, zone: "Europe/London"))
        let m = try #require(Planner.moved(f, days: 3, minutes: 0, endOnly: false, calendar))
        let b = Moment(date("2027-03-15T13:00:00Z"))
        #expect(m.start == .moment(at: b, zone: "Europe/London") && m.end == .moment(at: b + 1_800_000, zone: "Europe/London"))
        #expect(Planner.moved(f, days: 0, minutes: -30, endOnly: true, calendar) == nil)
        let d = try #require(Planner.moved(fields(.day(date: "2026-12-31"), .day(date: "2027-01-02")), days: 1, minutes: 0, endOnly: false, calendar))
        #expect(d.start == .day(date: "2027-01-01") && d.end == .day(date: "2027-01-03"))
    }
    /// Opening an event and saving it must send back exactly what the service sent.
    @Test func untouched() throws {
        let a = Moment(date("2026-12-22T14:00:00Z")), f = fields(.moment(at: a, zone: "Asia/Tokyo"), .moment(at: a + 3_600_000, zone: "Asia/Tokyo"))
        let d = EventDraft(event(f, a, a + 3_600_000), zone: calendar.timeZone, calendar)
        #expect(try d.fields() == f)
        d.title = "New"
        var g = f
        g.title = "New"
        #expect(try d.fields() == g)
        d.guests.append(Address(name: "", address: "sam@example.org"))
        let l = try d.fields().guests
        #expect(Set(l.map(\.email)) == ["pat@example.org", "room@example.org", "sam@example.org"] && l.contains(f.guests[0]) && l.contains(f.guests[1]))

        let s = Moment(date("2026-12-24T05:00:00Z")), w = fields(.day(date: "2026-12-24"), .day(date: "2026-12-26"))
        let e = EventDraft(event(w, s, s + 2 * 86_400_000, first: "2026-12-24", after: "2026-12-26"), zone: calendar.timeZone, calendar)
        #expect(try e.fields() == w)
        e.setAllDay(false)
        e.setAllDay(true)
        #expect(try e.fields().start == .day(date: "2026-12-24"))
    }
    @Test func repeating() {
        func round(_ l: [String]) -> [String] { RepeatRule(l, weekday: 3, monthDay: 22).lines(calendar, allDay: false) }
        #expect(round(["RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE", "EXDATE:20270104T140000Z"]) == ["RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE", "EXDATE:20270104T140000Z"])
        #expect(round(["RRULE:FREQ=DAILY;COUNT=5"]) == ["RRULE:FREQ=DAILY;COUNT=5"])
        // What the editor cannot show it must not simplify.
        for r in ["RRULE:FREQ=MONTHLY;BYDAY=2TU", "RRULE:FREQ=MONTHLY;BYDAY=TU;BYSETPOS=-1", "RRULE:FREQ=MONTHLY;BYMONTHDAY=1,15", "RDATE:20270104T140000Z"] {
            #expect(RepeatRule([r], weekday: 3, monthDay: 22).every == .other)
            #expect(round([r]) == [r])
        }
        #expect(RepeatRule(["RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"], weekday: 3, monthDay: 22).words == "Every weekday")
        var u = RepeatRule()
        (u.every, u.until) = (.day, date("2027-01-05T15:00:00Z"))
        #expect(u.lines(calendar, allDay: false) == ["RRULE:FREQ=DAILY;UNTIL=20270106T045959Z"] && u.lines(calendar, allDay: true) == ["RRULE:FREQ=DAILY;UNTIL=20270105"])
    }
    @Test func layout() {
        let rule = DayRule(calendar: calendar), days = Planner.days(of: .workWeek, at: date("2026-12-23T16:00:00Z"), calendar)
        let a = Moment(date("2026-12-22T03:00:00Z")), f = fields(.moment(at: a, zone: "UTC"), .moment(at: a, zone: "UTC"))
        // From 10 PM on Monday to 2 AM on Tuesday: a piece on each day.
        let (p, b) = Planner.lay([event(f, a, a + 4 * 3_600_000)], on: days, rule)
        #expect(p.map(\.day) == [0, 1] && b.isEmpty)
        let long = Planner.lay([event(f, a, a + 30 * 3_600_000), event(f, a + 1, a + 200 * 3_600_000)], on: days, rule).1
        #expect(long.map { [$0.from, $0.to, $0.row] } == [[0, 2, 0], [0, 4, 1]] || long.map { [$0.from, $0.to, $0.row] } == [[0, 1, 0], [0, 4, 1]])
    }
    @Test func workingHoursMustMakeSense() {
        #expect(Planner.hours("540 1020") == 540..<1020 && Planner.hours("0 1440") == 0..<1440)
        for bad in ["", "540", "1020 540", "540 540", "-30 540", "540 1500", "a b"] { #expect(Planner.hours(bad) == nil) }
    }
}
