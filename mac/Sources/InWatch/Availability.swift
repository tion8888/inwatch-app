import Bridge
import SwiftUI

/// Where a grid gets its events.
protocol Schedule {
    func agenda(_ range: Block) async throws -> Agenda
}
enum Schedules {
    /// Demo mode shows invented events, unless it has a calendar server.
    static func of(_ core: Core) -> any Schedule { Demo().map { $0.calendars.isEmpty } != true ? CoreSchedule(core: core) : InventedSchedule() }
}
struct CoreSchedule: Schedule {
    let core: Core
    var zone = TimeZone.autoupdatingCurrent
    func agenda(_ range: Block) async throws -> Agenda {
        let (core, zone) = (core, zone.identifier)
        return try await away { try core.agenda(time: range, zone: zone) }
    }
}

/// The same invented working week, every week.
struct InventedSchedule: Schedule {
    var calendar = Calendar.autoupdatingCurrent
    func agenda(_ range: Block) async throws -> Agenda {
        // Weekday (Sunday is 1), start and length in minutes, account, title.
        let week: [(Int, Int, Int, Int64, String, String)] = [
            (2, 540, 30, 1, "Team check-in", "busy"), (2, 660, 60, 2, "Budget review", "busy"), (2, 690, 60, 1, "Dentist", "away"),
            (3, 540, 30, 1, "Team check-in", "busy"), (3, 840, 90, 2, "Design workshop", "busy"),
            (4, 540, 30, 1, "Team check-in", "busy"), (4, 600, 60, 1, "Focus time", "free"), (4, 780, 60, 2, "Lunch with Sam", "tentative"),
            (5, 540, 30, 1, "Team check-in", "busy"), (5, 900, 60, 1, "Interview", "busy"), (6, 600, 120, 2, "Quarterly planning", "busy"),
        ]
        var out: [Booked] = [], day = calendar.startOfDay(for: range.start.date)
        let rule = DayRule(calendar: calendar)
        while Moment(day) < range.end {
            let w = calendar.component(.weekday, from: day)
            out += week.filter { $0.0 == w }.map { e in
                Booked(account: e.3, title: e.4, time: Block(start: rule.moment(e.1, in: day), end: rule.moment(e.1 + e.2, in: day)), allDay: false, takesTime: e.5 != "free", tentative: e.5 == "tentative", off: false)
            }
            if w == 6 { out.append(Booked(account: 1, title: "Sam away", time: Block(start: Moment(day), end: Moment(rule.next(day))), allDay: true, takesTime: false, tentative: false, off: false)) }
            day = rule.next(day)
        }
        return Agenda(events: out, missing: [], stale: [], complete: true)
    }
}

enum Zones {
    nonisolated static func city(_ z: TimeZone) -> String { (z.identifier.split(separator: "/").last.map(String.init) ?? z.identifier).replacing("_", with: " ") }
    /// A name that stays true when the clocks change, such as "Eastern Time".
    nonisolated static func name(_ z: TimeZone) -> String { z.localizedName(for: .generic, locale: .autoupdatingCurrent) ?? city(z) }
    static func offer(_ z: TimeZone) -> OfferZone { OfferZone(id: z.identifier, name: name(z)) }
}

extension Words {
    static func span(_ b: Block) -> String {
        let (start, end) = (b.start.date, b.end.date), c = Foundation.Calendar.autoupdatingCurrent
        // Midnight belongs to the next day, and the two dates would be added.
        if start < end, c.startOfDay(for: end) == end, let day = c.date(byAdding: .day, value: -1, to: end), start >= day {
            return [start, end].map { $0.formatted(date: .omitted, time: .shortened) }.joined(separator: "\u{2009}–\u{2009}")
        }
        return (start..<end).formatted(date: .omitted, time: .shortened)
    }
}

/// The times being chosen for one message.
@Observable final class Offering {
    var times: [Block] = []
    var main = TimeZone.autoupdatingCurrent
    var other: TimeZone?
    var weekend = false
    private(set) var first: Date
    private(set) var agenda: Agenda?
    var events: [Booked] { agenda?.events ?? [] }
    private(set) var problem: String?
    /// Times already in the message, which these will replace.
    private(set) var replaces = false
    let now: Moment
    let calendar: Calendar
    let schedule: any Schedule
    var rule: DayRule { DayRule(calendar: calendar) }

    init(now: Moment = .now, calendar: Calendar = .autoupdatingCurrent, schedule: any Schedule) {
        (self.now, self.calendar, self.schedule) = (now, calendar, schedule)
        first = calendar.dateInterval(of: .weekOfYear, for: now.date)!.start
        // On a weekend the working week shown is the one to come.
        if calendar.isDateInWeekend(now.date), !days.contains(where: { rule.next($0) > now.date }) { step(1) }
    }

    var days: [Date] {
        (0..<7).map { calendar.date(byAdding: .day, value: $0, to: first)! }.filter { weekend || !calendar.isDateInWeekend($0) }
    }
    var title: String {
        guard let a = days.first, let b = days.last else { return "" }
        return (a..<b).formatted(.interval.month(.abbreviated).day().year())
    }
    func step(_ weeks: Int) { first = calendar.date(byAdding: .day, value: 7 * weeks, to: first)! }
    func show(_ m: Moment) { first = calendar.dateInterval(of: .weekOfYear, for: m.date)!.start }
    var canGoBack: Bool { first > now.date }

    /// Everything on screen and everything offered, so that a clash is found on other weeks too.
    var range: Block {
        let end = calendar.date(byAdding: .day, value: 7, to: first)!
        return Block(start: min(Moment(first), times.first?.start ?? .max), end: max(Moment(end), times.last?.end ?? .min))
    }
    func load() async {
        let wanted = range
        repeat {
            do {
                let a = try await schedule.agenda(wanted)
                if wanted == range { (agenda, problem) = (a, nil) }
            } catch { problem = "Your calendar could not be read: \(error.words)" }
            if agenda?.complete != false { return }
            // Some dates are still on their way.
            try? await Task.sleep(for: .seconds(1))
        } while !Task.isCancelled
    }
    func clashes(_ b: Block) -> [Booked] { events.filter { $0.clashes(with: b) } }

    /// Anything that could make a busy time look free.
    func notice(_ mail: Mail) -> String? {
        if let p = problem { return p }
        guard let a = agenda else { return nil }
        let names = { (l: [Int64]) in l.map { mail.look($0).name }.formatted(.list(type: .and)) }
        if a.missing.count == mail.accounts.count { return "InWatch can't read your calendar yet, so your events are not shown here." }
        if !a.missing.isEmpty { return "No calendar from \(names(a.missing)), so those events are not shown here." }
        if !a.complete { return "Still loading these dates. Some events may be missing." }
        if !a.stale.isEmpty { return "The calendar from \(names(a.stale)) can't be updated right now, so it may be out of date." }
        return nil
    }

    func offer() throws -> Offer { try Self.write(times, [main] + (other.map { [$0] } ?? []), now: now) }
    static func write(_ times: [Block], _ zones: [TimeZone], now: Moment) throws -> Offer {
        let of = { (t: String) in DateFormatter.dateFormat(fromTemplate: t, options: 0, locale: .autoupdatingCurrent) ?? "" }
        let day = of("MMMMd")
        let first = (day.firstIndex(of: "d") ?? day.endIndex) < (day.firstIndex(of: "M") ?? day.endIndex)
        return try writeTimes(times: times, zones: zones.map(Zones.offer), clock24: !of("j").contains("a"), dayFirst: first, now: now)
    }
    /// Zones used last, other than the person's own.
    func recents(_ mail: Mail) -> [TimeZone] { (mail.setting("times.zones") ?? "").split(separator: " ").compactMap { TimeZone(identifier: String($0)) } }
    func keepZones(_ mail: Mail) {
        let used = [main, other].compactMap { $0?.identifier }.filter { $0 != calendar.timeZone.identifier }
        if !used.isEmpty { mail.set("times.zones", (used + recents(mail).map(\.identifier).filter { !used.contains($0) }).prefix(5).joined(separator: " ")) }
    }
    /// Starts from what the message already offers.
    func resume(_ o: Offered) {
        times = tidyTimes(times: o.times, now: now)
        main = o.zones.first ?? main
        other = o.zones.dropFirst().first
        replaces = true
        if let t = times.first { show(t.start) }
    }
}

/// What a message carries along to know its own offer again. The recipient sees the same times in words.
struct Offered: Equatable {
    var times: [Block], zones: [TimeZone], at: Moment

    var marks: [String: String] {
        ["times": times.map { "\($0.start)-\($0.end)" }.joined(separator: " "), "zones": zones.map(\.identifier).joined(separator: " "), "at": "\(at)"]
    }
    init(times: [Block], zones: [TimeZone], at: Moment) { (self.times, self.zones, self.at) = (times, zones, at) }
    init?(_ m: [String: String]) {
        let t = (m["times"] ?? "").split(separator: " ").compactMap { p -> Block? in
            let l = p.split(separator: "-").compactMap { Moment($0) }
            return l.count == 2 ? Block(start: l[0], end: l[1]) : nil
        }
        let z = (m["zones"] ?? "").split(separator: " ").compactMap { TimeZone(identifier: String($0)) }
        guard !t.isEmpty, !z.isEmpty, let at = Moment(m["at"] ?? "") else { return nil }
        self.init(times: t, zones: z, at: at)
    }
}

extension Writing {
    /// The offer in this message, unless the person has since changed its words. Then it is theirs and stays.
    func offered() async -> Offered? {
        guard let m = await page?.run("return offered()"), let o = Offered(m), let w = try? Offering.write(o.times, o.zones, now: o.at),
              await page?.run("return unchanged(html)", ["html": w.html])?["same"] == "yes" else { return nil }
        return o
    }
    /// Puts the times where the cursor was, or in place of the earlier ones.
    func offer(_ o: Offering) async throws {
        let w = try o.offer(), marks = Offered(times: o.times, zones: [o.main] + (o.other.map { [$0] } ?? []), at: o.now).marks
        page?.takeKeyboard()
        await page?.run("offer(html, marks, replace)", ["html": w.html, "marks": marks, "replace": o.replaces])
        touched()
    }
}

#if os(macOS)
/// Draw the times you are free on your calendar. They go into the message as text.
struct AvailabilityPicker: View {
    let writing: Writing
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var offering: Offering
    @State private var adding = false
    @State private var failed: String?

    init(writing: Writing) {
        self.writing = writing
        _offering = State(initialValue: Offering(schedule: Schedules.of(writing.mail.core)))
    }

    private var gridZones: [TimeZone] {
        let own = offering.calendar.timeZone
        var l: [TimeZone] = []
        for z in [offering.other, offering.main].compactMap(\.self) where z.identifier != own.identifier && !l.contains(where: { $0.identifier == z.identifier }) { l.append(z) }
        return l + [own]
    }

    var body: some View {
        @Bindable var offering = offering
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                bar
                Divider()
                if let s = offering.notice(mail) {
                    Label(s, systemImage: "exclamationmark.triangle").font(.system(size: 13)).foregroundStyle(Color.needsText)
                        .padding(.horizontal, 14).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs)
                }
                WeekGrid(days: offering.days, rule: offering.rule, events: offering.events, zones: gridZones, look: { mail.look($0).tint }, times: $offering.times, now: offering.now)
            }
            .background(Color(nsColor: Theme.reading))
            Divider()
            side.frame(width: 292).background(Color(nsColor: Theme.list))
        }
        .frame(minWidth: 960, idealWidth: 1060, minHeight: 500, idealHeight: 660)
        .foregroundStyle(Color.ink)
        .task(id: offering.range) { await offering.load() }
        .task { if let o = await writing.offered() { offering.resume(o) } }
        .onAppear { writing.offering = offering }
    }
    private var bar: some View {
        HStack(spacing: 8) {
            Text(offering.title).font(.system(size: 15, weight: .semibold)).lineLimit(1)
            Spacer()
            Toggle("Weekend", isOn: Binding { offering.weekend } set: { offering.weekend = $0 }).toggleStyle(.checkbox)
            Button("Previous Week", systemImage: "chevron.left") { offering.step(-1) }.labelStyle(.iconOnly).disabled(!offering.canGoBack)
            Button("Today") { offering.show(offering.now) }
            Button("Next Week", systemImage: "chevron.right") { offering.step(1) }.labelStyle(.iconOnly)
        }
        .font(.system(size: 13)).padding(.horizontal, 14).padding(.vertical, 10)
    }

    private var side: some View {
        VStack(alignment: .leading, spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    HStack {
                        Text("Times to offer").font(.system(size: 15, weight: .semibold))
                        Spacer()
                        Button("Add", systemImage: "plus") { adding = true }.labelStyle(.iconOnly).help("Add a time by typing it")
                            .popover(isPresented: $adding) { TimeAdder(offering: offering) }
                    }
                    if offering.times.isEmpty {
                        Text("Drag on the calendar where you are free. Click a time again to remove it.").foregroundStyle(Color.ink2).fixedSize(horizontal: false, vertical: true)
                    }
                    ForEach(offering.times, id: \.self, content: row)
                    Divider()
                    zoneMenu("Write times in", offering.main) { if let z = $0 { offering.main = z } }
                    zoneMenu("Also show", offering.other, none: true) { offering.other = $0 }
                    if let o = try? offering.offer() {
                        Divider()
                        Text("In your message").font(.system(size: 12, weight: .semibold)).foregroundStyle(Color.ink2)
                        Text(o.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(16).frame(maxWidth: .infinity, alignment: .leading)
            }
            Divider()
            if let failed { Text(failed).foregroundStyle(Color.needsText).padding([.horizontal, .top], 16) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button(offering.replaces ? "Update Message" : "Insert") { insert() }.keyboardShortcut(.defaultAction).disabled(offering.times.isEmpty)
            }
            .controlSize(.large).padding(12)
        }
        .font(.system(size: 13))
    }
    private func row(_ b: Block) -> some View {
        let clash = offering.clashes(b), day = b.start.date.formatted(.dateTime.weekday(.abbreviated).month(.abbreviated).day())
        return VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline) {
                Button { offering.show(b.start) } label: {
                    VStack(alignment: .leading, spacing: 1) { Text(day).fontWeight(.medium); Text(Words.span(b)).foregroundStyle(Color.ink2) }.contentShape(.rect)
                }
                .buttonStyle(.plain).help("Show this day")
                Spacer()
                Button("Remove \(day), \(Words.span(b))", systemImage: "xmark") { offering.times.removeAll { $0 == b } }.labelStyle(.iconOnly).buttonStyle(.plain).help("Remove")
            }
            ForEach(clash.indices, id: \.self) { i in
                Label("\(clash[i].title), \(clash[i].allDay ? "all day" : Words.span(clash[i].time)) (\(mail.look(clash[i].account).name))", systemImage: "exclamationmark.triangle")
                    .font(.system(size: 12)).foregroundStyle(Color.needsText).padding(.horizontal, 7).padding(.vertical, 3).background(Color.needs, in: .rect(cornerRadius: 5))
            }
        }
    }
    private func zoneMenu(_ title: String, _ now: TimeZone?, none: Bool = false, _ choose: @escaping (TimeZone?) -> Void) -> some View {
        let own = offering.calendar.timeZone
        return VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.system(size: 12, weight: .semibold)).foregroundStyle(Color.ink2)
            ZoneButton { more in
                if none { Button("No other time zone") { choose(nil) } }
                Button("\(Zones.name(own)) (yours)") { choose(own) }
                ForEach(offering.recents(mail).filter { $0.identifier != own.identifier }, id: \.identifier) { z in Button("\(Zones.city(z)), \(Zones.name(z))") { choose(z) } }
                Divider()
                Button("Other…") { more() }
            } label: { Text(now.map { "\(Zones.name($0)), \(Zones.city($0))" } ?? "No other time zone") } choose: { choose($0) }
                .accessibilityLabel(title)
        }
    }
    private func insert() {
        Task {
            do {
                try await writing.offer(offering)
                offering.keepZones(mail)
                dismiss()
            } catch { failed = error.words }
        }
    }
}

/// The same without a mouse.
private struct TimeAdder: View {
    let offering: Offering
    @Environment(\.dismiss) private var dismiss
    @State private var start = Date.now
    @State private var minutes = 60
    var body: some View {
        Form {
            DatePicker("Starts", selection: $start, in: offering.now.date...)
            Picker("Lasts", selection: $minutes) {
                ForEach([15, 30, 45, 60, 90, 120, 180, 240], id: \.self) { Text(Duration.seconds($0 * 60).formatted(.units(allowed: [.hours, .minutes], width: .wide))).tag($0) }
            }
            Button("Add Time") {
                let s = Moment(start) / 60_000 * 60_000, b = Block(start: s, end: s + Moment(minutes) * 60_000)
                offering.times = tidyTimes(times: offering.times + [b], now: offering.now)
                offering.show(s)
                dismiss()
            }
            .keyboardShortcut(.defaultAction)
        }
        .padding(16).frame(width: 300)
        .onAppear { start = max(DayRule.soonest(offering.now).date, offering.days.first.map { offering.rule.moment(540, in: $0).date } ?? .now) }
    }
}
#endif
