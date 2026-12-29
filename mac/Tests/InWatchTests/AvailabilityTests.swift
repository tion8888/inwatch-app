import Bridge
import Foundation
import Testing
@testable import InWatch

struct AvailabilityTests {
    let calendar: Foundation.Calendar = {
        var c = Foundation.Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "America/New_York")!
        c.locale = Locale(identifier: "en_US")
        return c
    }()
    func date(_ s: String) -> Date { try! Date(s, strategy: .iso8601) }
    var rule: DayRule { DayRule(calendar: calendar) }

    @Test func aTimeUntilMidnightHasNoDates() {
        let c = Foundation.Calendar.autoupdatingCurrent, midnight = c.date(from: DateComponents(year: 2027, month: 1, day: 8))!
        func time(_ d: Date) -> String { d.formatted(date: .omitted, time: .shortened) }
        func span(_ from: Double, _ to: Double) -> String { Words.span(Block(start: Moment(midnight + from * 3600), end: Moment(midnight + to * 3600))) }
        #expect(span(-0.5, 0) == "\(time(midnight - 1800))\u{2009}–\u{2009}\(time(midnight))")
        #expect(!span(-24, 0).contains("2027"))
        #expect(!span(-1, -0.5).contains("2027"))
        // Over midnight the dates matter.
        #expect(span(-1, 1).contains("2027"))
        #expect(span(-25, 0).contains("2027"))
    }
    @Test func minutesFollowTheWallClock() {
        // The clocks go forward on March 14, 2027 and back on November 7.
        for (day, noon) in [("2026-12-28T05:00:00Z", "2026-12-28T17:00:00Z"), ("2027-03-14T05:00:00Z", "2027-03-14T16:00:00Z"), ("2027-11-07T04:00:00Z", "2027-11-07T17:00:00Z")] {
            let d = date(day), n = Moment(date(noon))
            #expect(rule.moment(720, in: d) == n)
            #expect(rule.minute(of: n, in: d) == 720)
            #expect(rule.moment(1440, in: d) == Moment(rule.next(d)))
            #expect(rule.minute(of: Moment(rule.next(d)), in: d) == 1440)
        }
    }
    @Test func overlappingEventsShareTheWidth() {
        let l = [(0, 60), (30, 90), (60, 120), (200, 210)].map { Block(start: $0.0, end: $0.1) }
        #expect(DayRule.lanes(l).map(\.lane) == [0, 1, 0, 0])
        #expect(DayRule.lanes(l).map(\.of) == [2, 2, 2, 1])
    }
    @Test func opensOnAWeekWithDaysToOffer() {
        #expect(Offering(now: Moment(date("2026-12-23T16:00:00Z")), calendar: calendar, schedule: InventedSchedule(calendar: calendar)).days.first == date("2026-12-21T05:00:00Z"))
        // A Saturday.
        #expect(Offering(now: Moment(date("2026-12-26T16:00:00Z")), calendar: calendar, schedule: InventedSchedule(calendar: calendar)).days.first == date("2026-12-28T05:00:00Z"))
        // A Sunday starts the American week.
        #expect(Offering(now: Moment(date("2026-12-27T16:00:00Z")), calendar: calendar, schedule: InventedSchedule(calendar: calendar)).days.first == date("2026-12-28T05:00:00Z"))
    }
    @Test func anOfferIsReadBackAsWritten() {
        let o = Offered(times: [Block(start: 5, end: 9), Block(start: 12, end: 20)], zones: [TimeZone(identifier: "Europe/London")!, calendar.timeZone], at: 3)
        #expect(Offered(o.marks) == o)
        #expect(Offered([:]) == nil)
        #expect(Offered(["times": "5-", "zones": "Europe/London", "at": "3"]) == nil)
    }
    @Test func findsClashesWithTakenTimeOnly() async {
        let o = Offering(now: Moment(date("2026-12-23T16:00:00Z")), calendar: calendar, schedule: InventedSchedule(calendar: calendar))
        o.step(1)
        await o.load()
        let monday = o.days[0], wednesday = o.days[2]
        let at = { (d: Date, a: Int, b: Int) in Block(start: self.rule.moment(a, in: d), end: self.rule.moment(b, in: d)) }
        #expect(o.clashes(at(monday, 660, 690)).map(\.title) == ["Budget review"])
        #expect(o.clashes(at(monday, 600, 660)).isEmpty)
        #expect(o.clashes(at(wednesday, 600, 660)).isEmpty)
    }
}
