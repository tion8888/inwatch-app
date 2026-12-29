import Bridge
import SwiftUI

typealias CalendarInfo = Bridge.Calendar

extension CalendarEvent {
    var time: Block { Block(start: starts, end: ends) }
    /// Shown above the hours: whole days, and anything that lasts a day or longer.
    var isLong: Bool { firstDay != nil || ends - starts >= 86_400_000 }
    var title: String { fields.title.isEmpty ? "No title" : fields.title }
    var waiting: Bool { myAnswer == .waiting }
    var off: Bool { calledOff || myAnswer == .declined }
    var unsaved: Bool { if case .notSaved = saved { true } else { false } }
}

/// What the calendar window shows. It reads everything from this Mac, and a slow server only changes a line of text.
@Observable final class Planner {
    enum View: String, CaseIterable {
        case day, workWeek, week, month
        var words: String { switch self { case .day: "Day"; case .workWeek: "Work Week"; case .week: "Week"; case .month: "Month" } }
    }
    /// Something only the person can decide before a change is saved.
    enum Question {
        case guests(alwaysTells: Bool, removing: Bool, run: (TellGuests) -> Void)
        case scope(String, one: Bool, run: (EventScope) -> Void)
        case delete(String, run: () -> Void)
    }
    /// One event on one day, and its place among those at the same time.
    struct Piece: Identifiable {
        let event: CalendarEvent
        let day, lane, lanes: Int
        var id: String { "\(event.at.hashValue) \(day)" }
    }
    /// One event above the hours, from one day of the view to another.
    struct Bar: Identifiable {
        let event: CalendarEvent
        let from, to, row: Int
        var id: Int { event.at.hashValue }
    }

    /// What a phone shows at once. It is swiped through day by day, so the days around are read with it.
    enum Span: Hashable { case days(Int), week, workWeek, month }
    /// Every day that was read, with its events.
    struct Laid {
        let days: [Date]
        private(set) var short: [Date: [Piece]] = [:]
        let bars: [Bar]
        /// Another one each time something changed.
        let id = UUID()
        init(_ days: [Date], _ pieces: [Piece], _ bars: [Bar]) {
            (self.days, self.bars) = (days, bars)
            for p in pieces { short[days[p.day], default: []].append(p) }
        }
    }

    private unowned let mail: Mail
    private var core: Core { mail.core }

    var view = View.workWeek { didSet { if view != oldValue { mail.set("calendar.view", view.rawValue); if ahead || worksOnly && calendar.isDateInToday(day) { today() } else { reload() } } } }
    /// Only on a phone, where it stands for `view`.
    var span: Span? { didSet { if span != oldValue { if ahead || worksOnly && calendar.isDateInToday(day) { today() } else { show(day) } } } }
    private var worksOnly: Bool { span.map { $0 == .workWeek } ?? (view == .workWeek) }
    /// On a weekend, the working week to come stands for today. The other views show today itself.
    @ObservationIgnored private var ahead = false
    /// A day in the view, at its first moment.
    private(set) var day: Date
    private(set) var zone: TimeZone
    /// Up to two more columns of hours.
    private(set) var others: [TimeZone] = []
    private(set) var followsMac = true
    /// From Sunday, which is 1. Nothing here means as this Mac has it.
    private(set) var firstDay: Int?
    /// In minutes of the day.
    private(set) var working = 540..<1020

    private(set) var calendars: [CalendarInfo] = []
    private(set) var states: [CalendarState] = []
    private(set) var invitations: [CalendarEvent] = []
    private(set) var unsaved: [UnsavedEvent] = []
    private(set) var events: [CalendarEvent] = []
    private(set) var pieces: [Piece] = []
    private(set) var bars: [Bar] = []
    /// On a phone, what is read: more than what is on screen.
    private(set) var laid: Laid?
    @ObservationIgnored private var reach: [Date]?
    /// Some of the days on screen are not on this Mac yet.
    private(set) var arriving = false

    @ObservationIgnored private var chosen: EventRef?
    private(set) var opened: CalendarEvent?
    private(set) var conflicts: [CalendarEvent] = []
    /// A change without a place in the grid, such as a removal that failed.
    var openedChange: Int64?

    var draft: EventDraft?
    /// What was open when macOS closed it, which it does before it asks whether the app may quit. Cancel and Save close it themselves.
    @ObservationIgnored var cutOff: EventDraft?
    var question: Question?

    @ObservationIgnored private var asked = 0
    @ObservationIgnored private var wanted = ""

    init(mail: Mail) {
        self.mail = mail
        let saved = (try? mail.core.setting(name: "calendar.zone")).flatMap { $0 }.flatMap(TimeZone.init(identifier:))
        zone = saved ?? .autoupdatingCurrent
        followsMac = saved == nil
        day = .now
        others = ((try? mail.core.setting(name: "calendar.zones")).flatMap { $0 } ?? "").split(separator: " ").compactMap { TimeZone(identifier: String($0)) }
        view = (try? mail.core.setting(name: "calendar.view")).flatMap { $0 }.flatMap(View.init) ?? .workWeek
        firstDay = mail.setting("calendar.first").flatMap(Int.init).flatMap { (1...7).contains($0) ? $0 : nil }
        working = Self.hours(mail.setting("calendar.hours") ?? "") ?? working
        today()
        NotificationCenter.default.addObserver(forName: .NSSystemTimeZoneDidChange, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { if let self, self.followsMac { self.setZone(nil) } }
        }
    }

    // MARK: Days

    var calendar: Calendar { var c = Calendar.autoupdatingCurrent; c.timeZone = zone; if let firstDay { c.firstWeekday = firstDay }; return c }
    var rule: DayRule { DayRule(calendar: calendar) }
    var days: [Date] { days(at: day) }

    static func days(of v: View, at day: Date, _ c: Calendar) -> [Date] {
        func from(_ d: Date, _ n: Int) -> [Date] { (0..<n).map { c.date(byAdding: .day, value: $0, to: d)! } }
        switch v {
        case .day: return [c.startOfDay(for: day)]
        case .week: return from(c.dateInterval(of: .weekOfYear, for: day)!.start, 7)
        case .workWeek: return from(c.dateInterval(of: .weekOfYear, for: day)!.start, 7).filter { !c.isDateInWeekend($0) }
        case .month:
            let month = c.dateInterval(of: .month, for: day)!
            let first = c.dateInterval(of: .weekOfYear, for: month.start)!.start
            let n = c.dateComponents([.day], from: first, to: month.end).day!
            return from(first, (n + 6) / 7 * 7)
        }
    }
    static func key(_ d: Date, _ c: Calendar) -> String {
        let p = c.dateComponents([.year, .month, .day], from: d)
        return String(format: "%04d-%02d-%02d", p.year!, p.month!, p.day!)
    }
    static func date(_ key: String, _ c: Calendar) -> Date? {
        let p = key.split(separator: "-").compactMap { Int($0) }
        return p.count == 3 ? c.date(from: DateComponents(year: p[0], month: p[1], day: p[2])) : nil
    }
    var title: String {
        let l = days, style = Date.IntervalFormatStyle(timeZone: zone)
        switch view {
        case .day: return day.formatted(Date.FormatStyle(timeZone: zone).weekday(.wide).month(.wide).day().year())
        case .month: return day.formatted(Date.FormatStyle(timeZone: zone).month(.wide).year())
        default: return (l.first!..<l.last!).formatted(style.month(.abbreviated).day().year())
        }
    }
    func today() {
        let now = Date.now, c = calendar
        ahead = worksOnly && c.isDateInWeekend(now) && !days(at: now).contains { $0 > now }
        show(ahead ? c.date(byAdding: .day, value: 7, to: now)! : now)
    }
    private func days(at d: Date) -> [Date] {
        switch span {
        case .days(let n): Self.run(from: d, n, calendar)
        case .week: Self.days(of: .week, at: d, calendar)
        case .workWeek: Self.days(of: .workWeek, at: d, calendar)
        case .month: Self.days(of: .month, at: d, calendar)
        case nil: Self.days(of: view, at: d, calendar)
        }
    }
    static func run(from d: Date, _ n: Int, _ c: Calendar) -> [Date] { (0..<n).map { c.date(byAdding: .day, value: $0, to: c.startOfDay(for: d))! } }
    /// Whether days have to be read that were not. A swipe should find its events there already.
    private func widen() -> Bool {
        let c = calendar
        func off(_ unit: Calendar.Component, _ n: Int) -> Date { c.date(byAdding: unit, value: n, to: day)! }
        let month = span == .month
        let a = month ? Self.days(of: .month, at: off(.month, -1), c).first! : off(.day, -14), b = month ? Self.days(of: .month, at: off(.month, 1), c).last! : off(.day, 28)
        if let r = reach, r.first! <= a, r.last! >= b { return false }
        let first = month ? a : off(.day, -45)
        reach = Self.run(from: first, c.dateComponents([.day], from: first, to: month ? b : off(.day, 75)).day! + 1, c)
        return true
    }
    func step(_ n: Int) {
        let unit: Calendar.Component = view == .day ? .day : view == .month ? .month : .weekOfYear
        go(to: calendar.date(byAdding: unit, value: n, to: day)!)
    }
    func go(to d: Date) { ahead = false; show(d) }
    private func show(_ d: Date) {
        let d = calendar.startOfDay(for: d)
        if day != d { day = d }
        if span == nil || widen() { reload() }
    }

    func setZone(_ z: TimeZone?) {
        let noon = calendar.date(bySettingHour: 12, minute: 0, second: 0, of: day)!, was = calendar.dateComponents([.year, .month, .day], from: noon)
        followsMac = z == nil
        zone = z ?? .autoupdatingCurrent
        mail.set("calendar.zone", z?.identifier ?? "")
        reach = nil
        others.removeAll { $0.identifier == zone.identifier }
        show(calendar.date(from: was)!)
    }
    func toggle(_ z: TimeZone) {
        if let i = others.firstIndex(where: { $0.identifier == z.identifier }) { others.remove(at: i) } else { others = others.suffix(1) + [z] }
        mail.set("calendar.zones", others.map(\.identifier).joined(separator: " "))
    }

    func setFirstDay(_ d: Int?) { firstDay = d; mail.set("calendar.first", d.map(String.init) ?? ""); reach = nil; show(day) }
    func setWorking(from: Int, to: Int) {
        guard let r = Self.hours("\(from) \(to)") else { return }
        working = r
        mail.set("calendar.hours", "\(from) \(to)")
    }
    static func hours(_ s: String) -> Range<Int>? {
        let p = s.split(separator: " ").compactMap { Int($0) }
        return p.count == 2 && p[0] >= 0 && p[0] < p[1] && p[1] <= 1440 ? p[0]..<p[1] : nil
    }
    /// The calendar chosen for new events. Nothing means the one used last.
    var newIn: Int64? { mail.setting("calendar.default").flatMap(Int64.init) }

    // MARK: Reading

    func reload() { Task { await load() } }

    /// Called whenever the database changed. The grid is read only while it is on screen.
    func load() async {
        asked += 1
        let mine = asked, core = core, zone = zone.identifier, c = calendar, l = reach ?? days, chosen = chosen, visible = mail.screen == .calendar
        let from = Self.key(l.first!, c), to = Self.key(rule.next(l.last!), c), range = "\(from) \(to) \(zone)"
        let ask = visible && (arriving || range != wanted)
        if visible { wanted = range }
        typealias News = (calendars: [CalendarInfo], states: [CalendarState], invitations: [CalendarEvent], unsaved: [UnsavedEvent], events: [CalendarEvent]?, complete: Bool?, opened: CalendarEvent?, conflicts: [CalendarEvent])
        do {
            let n: News = try await away {
                let e = visible ? try chosen.flatMap { try core.event(at: $0, zone: zone) } : nil
                return (try core.calendars(), try core.calendarStates(), try core.invitations(zone: zone), try core.unsavedEvents(),
                        visible ? try core.calendarEvents(from: from, to: to, zone: zone) : nil,
                        ask ? try core.wantDates(from: from, to: to, zone: zone) : nil,
                        e, try e.map { try core.eventConflicts(at: $0.at, zone: zone) } ?? [])
            }
            guard mine == asked else { return }
            if calendars != n.calendars { calendars = n.calendars }
            let have = n.states.filter { !mail.mailOnly.contains($0.account) }
            if states != have { states = have }
            if invitations != n.invitations { invitations = n.invitations }
            if unsaved != n.unsaved { unsaved = n.unsaved }
            if let c = n.complete { arriving = !c }
            guard let e = n.events else { return }
            let new = events != e
            if new || reach == nil && pieces.isEmpty { events = e }
            if reach == nil { (pieces, bars) = Self.lay(e, on: l, rule) } else if new || laid?.days != l {
                let (p, b) = Self.lay(e, on: l, rule)
                laid = Laid(l, p, b)
            }
            if opened != n.opened { opened = n.opened }
            if conflicts != n.conflicts { conflicts = n.conflicts }
        } catch { mail.problem = error.words }
    }

    static func lay(_ events: [CalendarEvent], on days: [Date], _ rule: DayRule) -> ([Piece], [Bar]) {
        var pieces: [Piece] = [], bars: [Bar] = []
        let short = events.filter { !$0.isLong }
        for (i, d) in days.enumerated() {
            let l = short.filter { rule.holds($0.time, d) }, lanes = DayRule.lanes(l.map(\.time))
            pieces += zip(l, lanes).map { Piece(event: $0, day: i, lane: $1.lane, lanes: $1.of) }
        }
        var rows: [Int] = []
        for e in events.filter(\.isLong).sorted(by: { ($0.starts, $1.ends) < ($1.starts, $0.ends) }) {
            guard let a = days.firstIndex(where: { rule.holds(e.time, $0) }), let b = days.lastIndex(where: { rule.holds(e.time, $0) }) else { continue }
            let row = rows.firstIndex { $0 < a } ?? rows.count
            if row == rows.count { rows.append(b) } else { rows[row] = b }
            bars.append(Bar(event: e, from: a, to: b, row: row))
        }
        return (pieces, bars)
    }

    func choose(_ e: CalendarEvent?) {
        (chosen, opened, conflicts, openedChange) = (e?.at, e, [], nil)
        if e != nil { reload() }
    }
    /// Shows an event wherever it is.
    func find(_ e: CalendarEvent) {
        choose(e)
        if !days.contains(where: { rule.holds(e.time, $0) }) { go(to: e.starts.date) }
    }
    func calendar(_ id: Int64) -> CalendarInfo? { calendars.first { $0.id == id } }
    func show(_ c: CalendarInfo, _ on: Bool) { mail.attempt { try core.showCalendar(calendar: c.id, shown: on) }; reload() }

    // MARK: Changing

    /// Saves a change. When guests are involved the core refuses until the person has chosen.
    private func save(_ calendar: Int64, removing: Bool = false, _ work: @escaping (TellGuests?) throws -> Void) {
        do { try work(nil); reload() } catch CoreError.AskAboutGuests {
            question = .guests(alwaysTells: self.calendar(calendar)?.alwaysTells ?? false, removing: removing) { [weak self] t in
                self?.mail.attempt { try work(t) }
                self?.reload()
            }
        } catch { mail.problem = error.words }
    }
    private func scoped(_ e: CalendarEvent, _ words: String, one: Bool = true, _ run: @escaping (EventScope) -> Void) {
        if e.repeats { question = .scope(words, one: one, run: run) } else { run(.one) }
    }

    func write(on d: Date? = nil, minute: Int? = nil, length: Int = 30) {
        guard let c = home else { mail.problem = "There is no calendar yet that InWatch can add events to."; return }
        let now = calendar.dateComponents([.hour], from: .now).hour!
        let date = d ?? (days.contains { calendar.isDateInToday($0) } ? calendar.startOfDay(for: .now) : days.first!)
        let start = rule.moment(minute ?? min(now + 1, 23) * 60, in: date)
        draft = EventDraft(calendar: c, start: start.date, length: length, zone: zone)
    }
    func writeAllDay(on d: Date) { write(on: d, minute: 540, length: 60); draft?.setAllDay(true) }
    /// Where new events go: the chosen one, else the last one used, else the main one of the first account.
    private var home: CalendarInfo? {
        let l = calendars.filter(\.canEdit), last = mail.setting("calendar.new").flatMap(Int64.init)
        return l.first { $0.id == newIn } ?? l.first { $0.id == last } ?? l.first(where: \.main) ?? l.first
    }
    func edit(_ e: CalendarEvent) { if e.canEdit { draft = EventDraft(e, zone: zone, calendar) } }

    func save(_ d: EventDraft) {
        let f: EventFields
        do { f = try d.fields() } catch { mail.problem = error.words; return }
        guard let e = d.event else {
            mail.set("calendar.new", String(d.calendar))
            return save(d.calendar) { [weak self] t in
                guard let self else { return }
                chosen = try core.newEvent(calendar: d.calendar, fields: f, tell: t)
                draft = nil
                if case let s = d.start, !days.contains(where: { self.calendar.isDate($0, inSameDayAs: s) }) { go(to: s) }
            }
        }
        if f == e.fields { draft = nil; return }
        scoped(e, "Change \"\(e.title)\"", one: f.repeat == e.fields.repeat) { [weak self] s in
            self?.save(e.calendar) { t in
                try self?.core.changeEvent(at: e.at, scope: s, fields: f, tell: t)
                self?.draft = nil
            }
        }
    }
    /// After dragging: some days and minutes on the clock later, or only the end.
    func move(_ e: CalendarEvent, days n: Int, minutes: Int, endOnly: Bool) {
        guard e.canEdit, n != 0 || minutes != 0, let f = Self.moved(e.fields, days: n, minutes: minutes, endOnly: endOnly, calendar) else { return }
        scoped(e, "Move \"\(e.title)\"") { [weak self] s in
            self?.save(e.calendar) { t in try self?.core.changeEvent(at: e.at, scope: s, fields: f, tell: t) }
        }
    }
    static func moved(_ f: EventFields, days n: Int, minutes: Int, endOnly: Bool, _ c: Calendar) -> EventFields? {
        var f = f
        func shift(_ d: Date) -> Date { c.date(byAdding: .minute, value: minutes, to: c.date(byAdding: .day, value: n, to: d)!)! }
        switch (f.start, f.end) {
        case (.moment(let a, let za), .moment(let b, let zb)):
            let start = endOnly ? a : Moment(shift(a.date)), end = endOnly ? Moment(shift(b.date)) : start + b - a
            guard end > start else { return nil }
            (f.start, f.end) = (.moment(at: start, zone: za), .moment(at: end, zone: zb))
        case (.day(let a), .day(let b)):
            guard let x = date(a, c), let y = date(b, c) else { return nil }
            f.start = .day(date: key(c.date(byAdding: .day, value: n, to: x)!, c))
            f.end = .day(date: key(c.date(byAdding: .day, value: n, to: y)!, c))
        default: return nil
        }
        return f
    }
    func delete(_ e: CalendarEvent) {
        guard e.canEdit else { return }
        let run = { [weak self] (s: EventScope) in
            guard let self else { return }
            save(e.calendar, removing: true) { t in
                try self.core.deleteEvent(at: e.at, scope: s, tell: t)
                self.choose(nil)
            }
        }
        if e.repeats { question = .scope("Delete \"\(e.title)\"", one: true, run: run) }
        // With guests the next question already asks.
        else if e.mine, !e.fields.guests.isEmpty { run(.one) } else { question = .delete("Delete \"\(e.title)\"?") { run(.one) } }
    }
    /// Microsoft can answer without a message to the organizer, although it always tells guests about changes.
    func canStayQuiet(_ e: CalendarEvent) -> Bool { mail.service(of: e.account) != .other }
    func answer(_ e: CalendarEvent, _ a: InvitationAnswer, tell: Bool) {
        scoped(e, "Answer \"\(e.title)\"") { [weak self] s in
            guard let self else { return }
            mail.attempt { try core.answerInvitation(at: e.at, scope: s, answer: a, comment: "", tell: tell) }
            reload()
        }
    }

    func settle(_ u: UnsavedEvent, _ how: Settle) {
        mail.attempt {
            switch how {
            case .again: try core.tryEventAgain(change: u.id)
            case .mine: try core.keepMine(change: u.id)
            case .new: try core.saveEventAsNew(change: u.id)
            case .discard: if try !core.discardEventChange(change: u.id) { mail.problem = "InWatch is saving this right now. Please try again in a moment." }
            }
        }
        openedChange = nil
        reload()
    }
    enum Settle { case again, mine, new, discard }
}

/// An event being written or changed. What the person leaves alone goes back exactly as it was.
@Observable final class EventDraft: Identifiable {
    let event: CalendarEvent?
    var calendar: Int64
    var title = ""
    private(set) var allDay = false
    /// For whole days, the first moment of the first and of the last day.
    var start: Date { didSet { if start != oldValue { startMoved(oldValue) } } }
    var end: Date
    /// The person's own zone decides which day is meant. Times can be planned in another.
    private let home: Calendar
    private(set) var zone: TimeZone
    var place = ""
    var guests: [Address] = []
    var rule = RepeatRule()
    var notes = ""
    var availability = Availability.busy
    var isPrivate = false
    /// Nothing is the calendar's default.
    var reminders: [Int64]?
    var online = false
    private var before: (start: Date, end: Date, zone: TimeZone, rule: RepeatRule, notes: String, guests: [Address])?

    init(calendar: CalendarInfo, start: Date, length: Int, zone: TimeZone) {
        var c = Calendar.autoupdatingCurrent
        c.timeZone = zone
        (event, self.calendar, self.start, self.zone, home) = (nil, calendar.id, start, zone, c)
        end = start.addingTimeInterval(Double(length) * 60)
        rule.days = [c.component(.weekday, from: start)]
    }
    init(_ e: CalendarEvent, zone: TimeZone, _ c: Calendar) {
        let f = e.fields
        (event, calendar, title, place, home) = (e, e.calendar, f.title, f.place, c)
        switch (f.start, f.end) {
        case (.moment(let a, let z), .moment(let b, _)): (start, end, self.zone) = (a.date, b.date, TimeZone(identifier: z) ?? zone)
        default:
            allDay = true
            (start, end, self.zone) = (e.starts.date, c.date(byAdding: .day, value: -1, to: e.ends.date)!, zone)
        }
        guests = f.guests.filter { !$0.resource }.map { Address(name: $0.name, address: $0.email) }
        (availability, isPrivate, reminders, online, notes) = (f.availability, f.private, f.reminders, f.online, Words.plain(f.notes))
        rule = RepeatRule(f.repeat, weekday: clock.component(.weekday, from: start), monthDay: clock.component(.day, from: start))
        before = (start, end, self.zone, rule, notes, guests)
    }
    /// The calendar in which the times are written.
    var clock: Calendar { var c = home; if !allDay { c.timeZone = zone }; return c }

    private func startMoved(_ old: Date) {
        end = max(end.addingTimeInterval(start.timeIntervalSince(old)), start)
        // An event on Tuesdays that moves to a Thursday is one on Thursdays.
        if rule.days == [clock.component(.weekday, from: old)] { rule.days = [clock.component(.weekday, from: start)] }
    }
    func setAllDay(_ on: Bool) {
        guard on != allDay else { return }
        if on {
            let (a, b) = (home.startOfDay(for: start), home.startOfDay(for: end))
            allDay = true
            (start, end) = (a, b)
            end = b
        } else {
            let a = home.date(bySettingHour: 9, minute: 0, second: 0, of: start)!
            allDay = false
            zone = home.timeZone
            start = a
            end = a.addingTimeInterval(3600)
        }
    }
    /// 9:00 stays 9:00, now in the other zone.
    func setZone(_ z: TimeZone) {
        let parts: Set<Calendar.Component> = [.year, .month, .day, .hour, .minute], a = clock.dateComponents(parts, from: start), length = end.timeIntervalSince(start)
        zone = z
        start = clock.date(from: a) ?? start
        end = start.addingTimeInterval(length)
    }

    func fields() throws -> EventFields {
        let old = event?.fields
        var f = old ?? EventFields(title: "", start: .day(date: ""), end: .day(date: ""), place: "", notes: "", guests: [], repeat: [], availability: .busy, private: false, reminders: nil, online: false)
        (f.title, f.place, f.availability, f.private, f.reminders, f.online) = (title.trimmingCharacters(in: .whitespacesAndNewlines), place, availability, isPrivate, reminders, online)
        let wasAllDay = if case .day = old?.start { true } else { false }
        if before == nil || before!.start != start || before!.end != end || before!.zone != zone || wasAllDay != allDay {
            if allDay {
                guard end >= start else { throw CoreError.Correct(reason: "The event ends before it starts.") }
                f.start = .day(date: Planner.key(start, home))
                f.end = .day(date: Planner.key(home.date(byAdding: .day, value: 1, to: end)!, home))
            } else {
                guard end > start else { throw CoreError.Correct(reason: "The event ends before it starts.") }
                f.start = .moment(at: Moment(start), zone: zone.identifier)
                f.end = .moment(at: Moment(end), zone: zone.identifier)
            }
        }
        if before?.rule != rule { f.repeat = rule.lines(clock, allDay: allDay) }
        if before?.notes != notes { f.notes = Words.escape(notes).replacing("\n", with: "<br>") }
        if before?.guests != guests {
            let known = old?.guests ?? []
            f.guests = known.filter(\.resource) + guests.map { a in
                known.first { $0.email.caseInsensitiveCompare(a.address) == .orderedSame } ?? EventGuest(email: a.address, name: a.name, optional: false, resource: false, answer: .waiting)
            }
        }
        return f
    }
}

/// How often an event repeats, as far as the editor can change it. Anything else is kept as it is.
struct RepeatRule: Equatable {
    enum Every: String, CaseIterable {
        case never, day = "DAILY", week = "WEEKLY", month = "MONTHLY", year = "YEARLY", other
    }
    var every = Every.never
    var interval = 1
    /// For weeks. Sunday is 1.
    var days: Set<Int> = []
    /// The last day on which it may happen.
    var until: Date?
    var count: Int?
    /// Lines the editor does not touch, such as single days that are left out.
    private var rest: [String] = []
    private static let names = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"]

    init() {}
    init(_ lines: [String], weekday: Int, monthDay: Int) {
        days = [weekday]
        guard let r = lines.first(where: { $0.hasPrefix("RRULE:") }) else { if !lines.isEmpty { (every, rest) = (.other, lines) }; return }
        rest = lines.filter { $0 != r }
        for p in r.dropFirst(6).split(separator: ";") {
            let kv = p.split(separator: "=", maxSplits: 1).map(String.init), v = kv.last ?? ""
            switch kv[0] {
            case "FREQ": every = Every(rawValue: v) ?? .other
            case "INTERVAL": interval = Int(v) ?? 1
            case "COUNT": count = Int(v)
            case "UNTIL": until = Self.date(v)
            case "WKST": break
            case "BYDAY" where !v.contains(where: \.isNumber): days = Set(v.split(separator: ",").compactMap { Self.names.firstIndex(of: String($0)).map { $0 + 1 } })
            case "BYMONTHDAY" where Int(v) == monthDay: break
            case "BYMONTH" where Int(v) != nil: break
            default: every = .other
            }
        }
        if every == .other || (every != .week && r.contains("BYDAY")) { (every, rest) = (.other, lines) }
    }
    private static func date(_ s: String) -> Date? {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = s.hasSuffix("Z") ? .gmt : .autoupdatingCurrent
        f.dateFormat = s.count == 8 ? "yyyyMMdd" : s.hasSuffix("Z") ? "yyyyMMdd'T'HHmmss'Z'" : "yyyyMMdd'T'HHmmss"
        return f.date(from: s)
    }
    func lines(_ c: Calendar, allDay: Bool) -> [String] {
        if every == .never { return [] }
        if every == .other { return rest }
        var r = "RRULE:FREQ=\(every.rawValue)"
        if interval > 1 { r += ";INTERVAL=\(interval)" }
        if every == .week, !days.isEmpty { r += ";BYDAY=" + days.sorted().map { Self.names[$0 - 1] }.joined(separator: ",") }
        if let u = until {
            // The whole last day counts.
            let last = c.date(byAdding: .day, value: 1, to: c.startOfDay(for: u))!.addingTimeInterval(-1)
            let f = DateFormatter()
            f.locale = Locale(identifier: "en_US_POSIX")
            f.timeZone = allDay ? c.timeZone : .gmt
            f.dateFormat = allDay ? "yyyyMMdd" : "yyyyMMdd'T'HHmmss'Z'"
            r += ";UNTIL=" + f.string(from: last)
        } else if let n = count { r += ";COUNT=\(n)" }
        return [r] + rest
    }
    var words: String {
        let unit = [Every.day: "day", .week: "week", .month: "month", .year: "year"][every] ?? ""
        var s: String
        switch every {
        case .never: return "Does not repeat"
        case .other: return "Repeats in its own way"
        case .week where interval == 1 && days == [2, 3, 4, 5, 6]: s = "Every weekday"
        default:
            s = interval == 1 ? "Every \(unit)" : "Every \(interval) \(unit)s"
            if every == .week, !days.isEmpty { s += " on " + days.sorted().map { Calendar.autoupdatingCurrent.weekdaySymbols[$0 - 1] }.formatted(.list(type: .and)) }
        }
        if let u = until { s += ", until \(u.formatted(date: .abbreviated, time: .omitted))" } else if let n = count { s += ", \(n) times" }
        return s
    }
}
