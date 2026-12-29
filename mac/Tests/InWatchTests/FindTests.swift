import Bridge
import Foundation
import Testing
@testable import InWatch

struct FindTests {
    private var c: Foundation.Calendar { var c = Foundation.Calendar(identifier: .gregorian); c.timeZone = TimeZone(identifier: "America/New_York")!; return c }
    private func day(_ d: Int, _ h: Int, _ m: Int = 0) -> Date { c.date(from: DateComponents(year: 2026, month: 12, day: d, hour: h, minute: m))! }

    @Test func snoozeChoicesAreAheadAndDifferent() {
        for d in 20...27 {
            for h in 0..<24 {
                let now = day(d, h, 20), l = Snooze.choices(now: now, calendar: c)
                #expect(l.allSatisfy { $0.at > now })
                #expect(Set(l.map(\.at)).count == l.count, "\(now): \(l)")
            }
        }
        // A Wednesday.
        #expect(Snooze.choices(now: day(23, 10, 10), start: 540, calendar: c).map(\.at) == [day(23, 13, 30), day(23, 18), day(24, 9), day(26, 9), day(28, 9)])
        // On Sunday next week is tomorrow.
        #expect(Snooze.choices(now: day(27, 22), calendar: c).map(\.name) == ["Tomorrow"])
    }
    @Test func snoozedMailStandsUnderItsDay() {
        let now = day(23, 10), at = [day(22, 9), day(23, 18), day(24, 9), day(24, 12), day(28, 9)]
        let l = Snooze.listing(at.enumerated().map { SnoozeLine(key: Int64(-$0 - 1), messages: [Int64($0) + 1], until: Moment($1)) }, now: now, calendar: c)
        #expect(l.entries.count == 5)
        #expect(l.sections.map(\.start) == [0, 2, 4])
        #expect(l.sections.prefix(2).map(\.title) == ["Today", "Tomorrow"])
    }
    @Test func gapsSayWhatIsMissing() {
        func gap(unknown: Int64 = 0, text: Int64 = 0, until: Int64? = nil, files: Int64 = 0) -> Unsearched {
            Unsearched(account: 1, complete: false, unknown: unknown, withoutText: text, withoutTextUntil: until, toIndex: 0, toIndexUntil: nil, files: files, filesUntil: files > 0 ? until : nil, unreadableFiles: 0)
        }
        #expect(GapWords.of(gap(until: Moment(day(1, 12)), files: 3), name: "Personal").0.hasPrefix("Attachments in Personal"))
        #expect(GapWords.of(gap(unknown: 1), name: "Personal").1 == "1 older message has not arrived yet.")
        #expect(GapWords.of(gap(text: 5, until: Moment(day(1, 12))), name: "Personal").1.contains("only by its subject"))
    }
    @Test func aRuleReadAndWrittenAgainStaysTheSame() {
        let when = RuleConditions(from: ["a@example.org", "@example.net"], to: ["b"], subject: ["x y"], words: [], withFiles: true)
        let l: [([String], [String])] = [([], ["INBOX"]), (["Label_1"], ["INBOX", "UNREAD"]), (["Label_1"], []), (["Label_1", "Label_2"], ["INBOX"]), (["TRASH"], ["INBOX"]), (["STARRED"], []), (["IMPORTANT", "STARRED"], ["CATEGORY_X"])]
        for (add, remove) in l {
            let r = MailRule(name: "N", enabled: false, when: when, add: add, remove: remove, stop: true)
            let again = RuleDraft(SavedRule(id: 1, account: 1, rule: r, editable: true, runs: .nowhere, problem: nil), own: ["Label_1", "Label_2"]).rule
            #expect(again.when == r.when && again.stop && !again.enabled && again.name == "N")
            #expect(Set(again.add) == Set(add), "\(add) \(remove)")
            #expect(Set(again.remove) == Set(remove), "\(add) \(remove)")
        }
    }
    @Test func aMessageGoesToOnePlace() {
        let d = RuleDraft(account: 1)
        d.add(.move("Label_1"))
        d.add(.read)
        d.add(.trash)
        #expect(d.acts == [.trash, .read])
    }
}
