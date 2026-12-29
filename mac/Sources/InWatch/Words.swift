import Bridge
import Foundation

/// Milliseconds since 1970, as the core counts time.
typealias Moment = Int64
/// The system's, for working with dates. The core's own is `Bridge.Calendar`.
typealias Calendar = Foundation.Calendar

extension Moment {
    static var now: Moment { Moment(Foundation.Date.now.timeIntervalSince1970 * 1000) }
    var date: Foundation.Date { Foundation.Date(timeIntervalSince1970: Double(self) / 1000) }
    init(_ d: Foundation.Date) { self = Moment(d.timeIntervalSince1970 * 1000) }
}

/// Dates, sizes and names as the window writes them.
enum Words {
    /// This device, in a sentence.
    #if os(macOS)
    nonisolated static let here = "this Mac"
    #else
    nonisolated static let here = "this iPhone"
    #endif
    private static let calendar = Calendar.autoupdatingCurrent

    /// For a row, whose heading already says roughly which day it was.
    static func short(_ m: Moment, now: Foundation.Date = .now) -> String {
        let d = m.date
        if calendar.isDate(d, inSameDayAs: now) || calendar.isDate(d, inSameDayAs: now.addingTimeInterval(-86400)) {
            return d.formatted(date: .omitted, time: .shortened)
        }
        if d > now.addingTimeInterval(-6 * 86400) { return d.formatted(.dateTime.weekday(.abbreviated).hour().minute()) }
        if calendar.isDate(d, equalTo: now, toGranularity: .year) { return d.formatted(.dateTime.month(.abbreviated).day()) }
        return d.formatted(date: .numeric, time: .omitted)
    }
    static func full(_ m: Moment) -> String {
        m.date.formatted(.dateTime.weekday(.abbreviated).month(.abbreviated).day().year().hour().minute())
    }
    static func ago(_ m: Moment, now: Foundation.Date = .now) -> String {
        let s = Int(now.timeIntervalSince(m.date))
        switch s {
        case ..<2: return "just now"
        case ..<60: return "\(s) seconds ago"
        case ..<120: return "1 minute ago"
        case ..<3600: return "\(s / 60) minutes ago"
        default: return "at \(short(m, now: now))"
        }
    }
    /// A time to come, such as "Tomorrow 8:00 AM".
    static func planned(_ d: Foundation.Date) -> String {
        let time = d.formatted(date: .omitted, time: .shortened)
        if calendar.isDateInToday(d) { return "Today \(time)" }
        if calendar.isDateInTomorrow(d) { return "Tomorrow \(time)" }
        return d.formatted(.dateTime.weekday(.abbreviated).month(.abbreviated).day().hour().minute())
    }
    static func size(_ n: Int64) -> String { n.formatted(.byteCount(style: .file)) }
    static func count(_ n: Int64, _ one: String, _ many: String) -> String { "\(n.formatted()) \(n == 1 ? one : many)" }

    /// The heading a message stands under, and the first moment that belongs to it.
    static func heading(_ m: Moment, now: Foundation.Date = .now) -> (title: String, start: Moment) {
        let d = m.date, today = calendar.startOfDay(for: now)
        func day(_ n: Int) -> Foundation.Date { calendar.date(byAdding: .day, value: n, to: today)! }
        if d >= day(1) { return ("Later", Moment(day(1))) }
        if d >= today { return ("Today", Moment(today)) }
        if d >= day(-1) { return ("Yesterday", Moment(day(-1))) }
        let week = calendar.dateInterval(of: .weekOfYear, for: now)!.start
        if d >= week { return ("Earlier this week", Moment(week)) }
        let last = calendar.date(byAdding: .day, value: -7, to: week)!
        if d >= last { return ("Last week", Moment(last)) }
        let month = calendar.dateInterval(of: .month, for: d)!.start
        let same = calendar.isDate(d, equalTo: now, toGranularity: .year)
        let title = same ? d.formatted(.dateTime.month(.wide)) : d.formatted(.dateTime.month(.wide).year())
        return (title, Moment(month))
    }

    /// The words of a simple formatted text.
    static func plain(_ html: String) -> String {
        html.replacing(#/(?i)<br[^>]*>\s*</(div|p)>/#, with: "\n").replacing(#/(?i)<br[^>]*>|</(div|p)>/#, with: "\n").replacing(#/<[^>]*>/#, with: "")
            .replacing("&nbsp;", with: " ").replacing("&lt;", with: "<").replacing("&gt;", with: ">").replacing("&quot;", with: "\"").replacing("&#39;", with: "'").replacing("&amp;", with: "&")
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }
    static func escape(_ s: String) -> String {
        s.replacing("&", with: "&amp;").replacing("<", with: "&lt;").replacing(">", with: "&gt;").replacing("\"", with: "&quot;")
    }
}

extension Address {
    /// The name, or the address of someone without one.
    var short: String { name.isEmpty ? address : name }
    var long: String { name.isEmpty ? address : "\(name) <\(address)>" }
    var initials: String {
        let parts = short.split { !$0.isLetter && !$0.isNumber }
        return (parts.prefix(1) + (parts.count > 1 && !name.isEmpty ? parts.suffix(1) : [])).compactMap(\.first).map { String($0).uppercased() }.joined()
    }
}
extension [Address] {
    var short: String { map(\.short).formatted(.list(type: .and, width: .narrow)) }
}

extension Error {
    /// The core's errors are written for people. Others get the system's words.
    var words: String {
        switch self as? CoreError {
        case .Correct(let reason), .Failed(let reason): reason
        case .AskAboutGuests: "Choose first whether the guests should be told."
        case .WrongKey: "The key does not fit the mail on \(Words.here)."
        case .TooNew: "A newer version of InWatch has used the mail on \(Words.here). Please update InWatch."
        case nil: localizedDescription
        }
    }
}
