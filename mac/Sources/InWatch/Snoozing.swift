import Bridge
import SwiftUI

/// Times to send at.
enum Later {
    static func suggestions(now: Date = .now, calendar: Calendar = .autoupdatingCurrent) -> [(String, Date)] {
        let today = calendar.startOfDay(for: now)
        func at(_ days: Int, _ hour: Int) -> Date { calendar.date(bySettingHour: hour, minute: 0, second: 0, of: calendar.date(byAdding: .day, value: days, to: today)!)! }
        // 1 is Sunday.
        let toMonday = (9 - calendar.component(.weekday, from: now)) % 7
        var l = [("This afternoon", at(0, 17)), ("Tomorrow morning", at(1, 8))]
        if toMonday != 1 { l.append(("Monday morning", at(toMonday == 0 ? 7 : toMonday, 8))) }
        return l.filter { $0.1 > now.addingTimeInterval(60) }
    }
}

/// The snoozed messages of one conversation. They come back together.
struct SnoozeLine: Equatable, Sendable {
    var key: Int64
    var messages: [Int64]
    var until: Moment
}

/// Moments to choose from, and the days in the list of snoozed mail.
enum Snooze {
    struct Choice: Identifiable, Equatable { let name: String; let at: Date; var id: String { name } }

    /// `start` is when the working day starts, in minutes.
    static func choices(now: Date = .now, start: Int = 480, calendar c: Calendar = .autoupdatingCurrent) -> [Choice] {
        let today = c.startOfDay(for: now), weekday = c.component(.weekday, from: now), hour = c.component(.hour, from: now)
        func at(_ day: Int, _ minutes: Int) -> Date {
            c.date(bySettingHour: minutes / 60, minute: minutes % 60, second: 0, of: c.date(byAdding: .day, value: day, to: today)!)!
        }
        var l: [Choice] = []
        if hour < 20 {
            // In three hours, on the next half hour.
            let t = now.addingTimeInterval(3 * 3600).timeIntervalSince1970
            l.append(Choice(name: "Later today", at: Date(timeIntervalSince1970: (t / 1800).rounded(.up) * 1800)))
        }
        if hour < 15 { l.append(Choice(name: "This evening", at: at(0, 18 * 60))) }
        l.append(Choice(name: "Tomorrow", at: at(1, start)))
        // Saturday is day 7. On Friday it is tomorrow already.
        if (2...5).contains(weekday) { l.append(Choice(name: "This weekend", at: at(7 - weekday, start))) }
        let monday = (9 - weekday) % 7
        if monday != 1 { l.append(Choice(name: "Next week", at: at(monday == 0 ? 7 : monday, start))) }
        return l
    }
    /// The next to come back first, under the day on which it does.
    static func listing(_ lines: [SnoozeLine], now: Date = .now, calendar c: Calendar = .autoupdatingCurrent) -> Listing {
        var sections: [Listing.Section] = [], last: String?
        for (i, l) in lines.enumerated() {
            let d = l.until.date
            let day = c.isDate(d, inSameDayAs: now) || d < now ? "Today" : c.isDate(d, inSameDayAs: now.addingTimeInterval(86400)) ? "Tomorrow" : d.formatted(.dateTime.weekday(.wide).month(.wide).day())
            if day != last { sections.append(.init(title: day, start: i)); last = day }
        }
        return Listing(entries: lines.map { Entry(message: $0.messages[0], date: $0.until, conversation: $0.key) }, sections: sections)
    }
    /// Snoozed messages by conversation. One that is in the Inbox again, for example after Undo, is no longer snoozed.
    nonisolated static func lines(_ core: Core) throws -> [SnoozeLine] {
        var out: [SnoozeLine] = []
        for s in try core.snoozed(account: nil) {
            if let i = out.firstIndex(where: { $0.messages.contains(s.message) }) { out[i].until = min(out[i].until, s.until); continue }
            let all = try core.conversation(message: s.message)
            guard let m = all.first(where: { $0.id == s.message }), !m.labels.contains("INBOX") else { continue }
            // The core keeps snoozed messages by themselves. Together they are those of the same conversation that wait too.
            let key = -(all.map(\.id).min() ?? s.message)
            if let i = out.firstIndex(where: { $0.key == key }) {
                // The newest first. It stands for the others in the list.
                let age = Dictionary(uniqueKeysWithValues: all.enumerated().map { ($1.id, $0) })
                out[i].messages = (out[i].messages + [s.message]).sorted { age[$0, default: 0] > age[$1, default: 0] }
            } else { out.append(SnoozeLine(key: key, messages: [s.message], until: s.until)) }
        }
        return out
    }
}

#if os(macOS)
/// Choose when the chosen messages come back.
struct SnoozePicker: View {
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var chosen: String?
    @State private var date = Date.now.addingTimeInterval(86400)
    @FocusState private var inList: Bool
    private let choices: [Snooze.Choice]
    init(start: Int) { choices = Snooze.choices(start: start) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Snooze until").font(.headline)
            List(choices, selection: $chosen) { c in
                HStack { Text(c.name); Spacer(); Text(Words.planned(c.at)).foregroundStyle(Color.ink2) }.padding(.vertical, 2).tag(c.name)
            }
            // Not a tap gesture on the row: on macOS 26 that keeps a single click from choosing it.
            .contextMenu(forSelectionType: String.self) { _ in } primaryAction: { l in if let c = choices.first(where: { l.contains($0.name) }) { go(c.at) } }
            .frame(height: 176).clipShape(.rect(cornerRadius: 8)).focused($inList)
            DatePicker("Or at", selection: $date, in: Date.now..., displayedComponents: [.date, .hourAndMinute]).onChange(of: date) { chosen = nil }
            Text("The messages leave the Inbox and come back unread. If InWatch is closed at that time, they come back when it opens.").font(.system(size: 12)).foregroundStyle(Color.ink2).fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Snooze") { go(choices.first { $0.name == chosen }?.at ?? date) }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(20).frame(width: 380).onAppear { chosen = choices.first?.name; inList = true }
    }
    private func go(_ d: Date) { dismiss(); mail.snooze(until: Moment(d)) }
}
#endif
