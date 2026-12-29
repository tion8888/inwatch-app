import Bridge
import SwiftUI

/// A whole month with what is on every day. A swipe goes to the next one, and a tap opens a day.
struct MonthPages: View {
    let plan: Planner
    let open: (Date) -> Void
    @State private var base = Date.now
    private let limit = 36

    private func first(_ d: Date) -> Date { plan.calendar.dateInterval(of: .month, for: d)!.start }
    private var at: Int { plan.calendar.dateComponents([.month], from: first(base), to: first(plan.day)).month! }

    var body: some View {
        let c = plan.calendar
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(0..<7, id: \.self) { i in Text(c.veryShortStandaloneWeekdaySymbols[(c.firstWeekday - 1 + i) % 7]).font(.caption2.weight(.bold)).foregroundStyle(Color.ink2).frame(maxWidth: .infinity) }
            }
            .padding(.vertical, 5).background(Color(nsColor: Theme.list)).accessibilityHidden(true)
            Divider()
            Swipes(limit: limit, at: Binding { at } set: { plan.go(to: c.date(byAdding: .month, value: $0 - at, to: plan.day)!) }) { i in
                MonthGrid(plan: plan, month: c.date(byAdding: .month, value: i, to: first(base))!, open: open)
            }
            // Sideways, the next month would show beside the camera.
            .id(base).accessibilityIdentifier("months").clipped()
        }
        .dynamicTypeSize(...DynamicTypeSize.large)
        .onChange(of: plan.day, initial: true) { if abs(at) > limit - 2 { base = plan.day } }
    }
}

private struct MonthGrid: View {
    let plan: Planner
    let month: Date
    let open: (Date) -> Void
    var body: some View {
        let days = Planner.days(of: .month, at: month, plan.calendar)
        VStack(spacing: 0) {
            ForEach(Array(stride(from: 0, to: days.count, by: 7)), id: \.self) { i in MonthWeek(plan: plan, month: month, days: Array(days[i..<i + 7]), open: open) }
        }
    }
}

private struct MonthWeek: View {
    let plan: Planner
    let month: Date
    let days: [Date]
    let open: (Date) -> Void
    @Environment(Mail.self) private var mail
    private let head: CGFloat = 22, line: CGFloat = 17

    var body: some View {
        let c = plan.calendar, l = plan.laid, short = days.map { (l?.short[$0] ?? []).map(\.event).sorted { $0.starts < $1.starts } }
        let long = l.map { l in l.bars.filter { l.days[$0.from] <= days[6] && l.days[$0.to] >= days[0] }.map(\.event) } ?? []
        let bars = Planner.lay(long, on: days, plan.rule).1
        GeometryReader { g in
            let w = g.size.width / 7, room = max(0, Int((g.size.height - head - 2) / line))
            let fit = MonthFit(bars: bars, short: short.map(\.count), room: room)
            ZStack(alignment: .topLeading) {
                ForEach(0..<7, id: \.self) { i in
                    let d = days[i], now = c.isDateInToday(d), n = short[i].count + bars.filter { $0.from <= i && i <= $0.to }.count
                    Button { open(d) } label: {
                        number(d, now).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                            .background(now ? Color(nsColor: Theme.selection).opacity(0.45) : plan.rule.next(d) <= .now ? Color.off : .clear)
                            .overlay(alignment: .leading) { if i > 0 { Rectangle().fill(Color.line).frame(width: 0.7) } }.contentShape(.rect)
                    }
                    .frame(width: w, height: g.size.height).offset(x: CGFloat(i) * w)
                    .accessibilityLabel(plan.spoken(d) + ", " + Words.count(Int64(n), "event", "events"))
                }
                Group {
                    ForEach(bars.filter { fit.shows($0) }) { b in chip(b.event, w * CGFloat(b.to - b.from + 1)).offset(x: CGFloat(b.from) * w, y: head + CGFloat(b.row) * line) }
                    ForEach(0..<7, id: \.self) { i in
                        let rows = fit.rows(i)
                        ForEach(rows.indices, id: \.self) { k in chip(short[i][k], w).offset(x: CGFloat(i) * w, y: head + CGFloat(rows[k]) * line) }
                        if fit.more(i) > 0 { Text("+\(fit.more(i))").font(.system(size: 10, weight: .semibold)).foregroundStyle(Color.ink2).frame(width: w, height: line).offset(x: CGFloat(i) * w, y: head + CGFloat(max(room - 1, 0)) * line) }
                    }
                }
                .allowsHitTesting(false).accessibilityHidden(true)
            }
        }
        .buttonStyle(.plain).overlay(alignment: .bottom) { Rectangle().fill(Color.line).frame(height: 0.7) }.clipped()
    }
    private func number(_ d: Date, _ now: Bool) -> some View {
        let n = plan.calendar.component(.day, from: d), s = Date.FormatStyle(timeZone: plan.zone)
        return Text(n == 1 ? d.formatted(s.month(.abbreviated).day()) : "\(n)").font(.caption2.weight(now || n == 1 ? .bold : .medium)).lineLimit(1).minimumScaleFactor(0.7)
            .foregroundStyle(now ? Color(nsColor: Theme.mainText) : plan.calendar.isDate(d, equalTo: month, toGranularity: .month) ? Color.ink : Color.ink3)
            .padding(.horizontal, now ? 9 : 0).frame(height: 16).background(now ? Color(nsColor: Theme.main) : .clear, in: .capsule).padding(.top, 3)
    }
    private func chip(_ e: CalendarEvent, _ w: CGFloat) -> some View {
        Text(e.title).font(.system(size: 10, weight: .medium)).lineLimit(1).truncationMode(.tail).padding(.horizontal, 3).frame(width: max(w - 2, 0), height: line - 1.5, alignment: .leading)
            .modifier(EventLook(event: e, tint: mail.look(e.account).tint, edge: 0)).padding(.leading, 1)
    }
}

/// What fits into a week of the month. A day with more than that says how many are left out.
struct MonthFit {
    let bars: [Planner.Bar]
    let short: [Int]
    let room: Int
    private func on(_ i: Int) -> [Planner.Bar] { bars.filter { $0.from <= i && i <= $0.to } }
    private func full(_ i: Int) -> Bool { on(i).count + short[i] > room || on(i).contains { $0.row >= room } }
    func shows(_ b: Planner.Bar) -> Bool { b.row < room - 1 || b.row < room && !(b.from...b.to).contains(where: full) }
    /// The lines that the short events of a day stand on, the first events first.
    func rows(_ i: Int) -> [Int] {
        let taken = Set(on(i).filter(shows).map(\.row))
        return Array((0..<max(full(i) ? room - 1 : room, 0)).filter { !taken.contains($0) }.prefix(short[i]))
    }
    func more(_ i: Int) -> Int { on(i).count + short[i] - on(i).count(where: shows) - rows(i).count }
}
