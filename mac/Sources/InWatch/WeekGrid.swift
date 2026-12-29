import Bridge
import SwiftUI

extension Booked {
    /// One ending as the other starts is fine.
    func clashes(with b: Block) -> Bool { takesTime && time.start < b.end && b.start < time.end }
}

/// Where times sit in a day. Positions follow the clock on the wall, also on days when the clocks change.
struct DayRule {
    var calendar: Calendar
    static let step = 15

    /// Minutes on the clock since midnight, kept inside the day.
    func minute(of m: Moment, in day: Date) -> Int {
        if m <= Moment(day) { return 0 }
        if m >= Moment(next(day)) { return 1440 }
        let c = calendar.dateComponents([.hour, .minute], from: m.date)
        return c.hour! * 60 + c.minute!
    }
    func moment(_ minute: Int, in day: Date) -> Moment {
        if minute <= 0 { return Moment(day) }
        if minute >= 1440 { return Moment(next(day)) }
        // An hour that the clocks skip becomes the next one that exists.
        return Moment(calendar.date(bySettingHour: minute / 60, minute: minute % 60, second: 0, of: day) ?? next(day))
    }
    func next(_ day: Date) -> Date { calendar.date(byAdding: .day, value: 1, to: day)! }
    func holds(_ b: Block, _ day: Date) -> Bool { b.start < Moment(next(day)) && b.end > Moment(day) }

    static func snapped(_ m: Double) -> Int { min(1440, max(0, Int((m / Double(step)).rounded()) * step)) }
    /// Whether a zone and the person's own drift apart within these days, so that one label cannot fit all.
    func apart(_ z: TimeZone, _ days: [Date]) -> Bool {
        Set(days.map { z.secondsFromGMT(for: $0.addingTimeInterval(43200)) - calendar.timeZone.secondsFromGMT(for: $0.addingTimeInterval(43200)) }).count > 1
    }
    /// An hour as another zone has it, such as "1 AM +1" for one on the next day.
    func label(_ t: Date, _ z: TimeZone) -> String {
        var c = calendar
        c.timeZone = z
        let style = Date.FormatStyle(date: .omitted, time: .omitted, timeZone: z)
        let time = t.formatted(c.component(.minute, from: t) == 0 ? style.hour() : style.hour().minute())
        // One label serves several days, so it says how many days away it is.
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: t), to: calendar.date(from: c.dateComponents([.year, .month, .day], from: t))!).day!
        return days == 0 ? time : "\(time) \(days > 0 ? "+" : "\u{2212}")\(abs(days))"
    }
    /// The first moment that can still be offered.
    static func soonest(_ now: Moment) -> Moment { let s = Moment(step) * 60_000; return (now + s - 1) / s * s }

    /// Events that overlap share the width: for each, its place from the left and how many stand side by side.
    static func lanes(_ l: [Block]) -> [(lane: Int, of: Int)] {
        var out = Array(repeating: (lane: 0, of: 1), count: l.count)
        var group: [Int] = [], ends: [Moment] = [], last = Moment.min
        func close() { for i in group { out[i].of = ends.count }; group = []; ends = [] }
        for i in l.indices.sorted(by: { (l[$0].start, l[$1].end) < (l[$1].start, l[$0].end) }) {
            if l[i].start >= last { close() }
            let lane = ends.firstIndex { $0 <= l[i].start } ?? ends.count
            if lane == ends.count { ends.append(l[i].end) } else { ends[lane] = l[i].end }
            out[i].lane = lane
            group.append(i)
            last = max(last, l[i].end)
        }
        close()
        return out
    }
}

#if os(macOS)
/// Days side by side with the calendar's events, on which times can be drawn.
struct WeekGrid: View {
    let days: [Date]
    let rule: DayRule
    let events: [Booked]
    /// The person's own zone is nearest the grid.
    let zones: [TimeZone]
    let look: (Int64) -> Theme.Tint
    @Binding var times: [Block]
    let now: Moment

    static let hour: CGFloat = 44
    private let gutter: CGFloat = 66
    @State private var drag: Drag?

    /// `original` is the time being changed, if it is not a new one.
    private struct Drag { let day: Date; let original: Block?; let edge: Edge; let from: Double; var now: Block? }
    private enum Edge { case new, top, bottom, whole }

    var body: some View {
        VStack(spacing: 0) {
            heading
            Divider()
            ScrollViewReader { p in
                ScrollView {
                    HStack(alignment: .top, spacing: 0) {
                        ForEach(zones, id: \.identifier) { hours($0) }
                        ForEach(days, id: \.self) { d in column(d).frame(maxWidth: .infinity) }
                    }
                    .frame(height: 24 * Self.hour)
                    .background(alignment: .topLeading) {
                        VStack(spacing: 0) { ForEach(0..<48, id: \.self) { Color.clear.frame(width: 1, height: Self.hour / 2).id($0) } }
                    }
                }
                // A visible scroll bar would push the days out of line with their names.
                .scrollIndicators(.never)
                // Half an hour before 8 AM, so that the name of that hour is whole.
                .onAppear { p.scrollTo(15, anchor: .top) }
            }
        }
    }

    private var heading: some View {
        HStack(spacing: 0) {
            ForEach(zones, id: \.identifier) { z in
                Text(rule.apart(z, days) ? "Clocks change" : Zones.city(z)).font(.system(size: 11)).foregroundStyle(Color.ink2)
                    .lineLimit(2).multilineTextAlignment(.trailing).frame(width: gutter - 6, alignment: .trailing).padding(.trailing, 6)
            }
            ForEach(days, id: \.self) { d in
                let today = rule.calendar.isDate(d, inSameDayAs: now.date), whole = events.filter { $0.allDay && rule.holds($0.time, d) }
                VStack(spacing: 3) {
                    Text(d.formatted(.dateTime.weekday(.abbreviated).day())).font(.system(size: 13, weight: today ? .bold : .medium))
                    ForEach(whole.indices, id: \.self) { i in
                        Text(whole[i].title).font(.system(size: 11)).lineLimit(1).padding(.horizontal, 5).frame(maxWidth: .infinity, alignment: .leading)
                            .foregroundStyle(Color(nsColor: look(whole[i].account).text)).background(Color(nsColor: look(whole[i].account).fill), in: .rect(cornerRadius: 4))
                    }
                }
                .padding(.horizontal, 3).frame(maxWidth: .infinity)
                .accessibilityLabel("\(d.formatted(date: .complete, time: .omitted))\(today ? ", today" : "")")
            }
        }
        .padding(.vertical, 7)
    }

    private func hours(_ z: TimeZone) -> some View {
        ZStack(alignment: .topTrailing) {
            Color.clear
            if !rule.apart(z, days), let d = days.first {
                ForEach(1..<24, id: \.self) { h in
                    Text(rule.label(rule.moment(h * 60, in: d).date, z)).font(.system(size: 11)).foregroundStyle(Color.ink2).monospacedDigit()
                        .offset(y: CGFloat(h) * Self.hour - 7)
                }
            }
        }
        .padding(.trailing, 6).frame(width: gutter).accessibilityHidden(true)
    }
    private func y(_ m: Moment, _ d: Date) -> CGFloat { CGFloat(rule.minute(of: m, in: d)) / 60 * Self.hour }

    private func column(_ d: Date) -> some View {
        let l = events.filter { !$0.allDay && rule.holds($0.time, d) }, lanes = DayRule.lanes(l.map(\.time))
        let shown = drag.map { g in times.filter { $0 != g.original } + (g.now.map { [$0] } ?? []) } ?? times
        return GeometryReader { g in
            ZStack(alignment: .topLeading) {
                Canvas { c, size in
                    for h in 0..<24 {
                        let y = CGFloat(h) * Self.hour
                        c.fill(Path(CGRect(x: 0, y: y, width: size.width, height: 1)), with: .color(.line))
                    }
                    c.fill(Path(CGRect(x: 0, y: 0, width: 1, height: size.height)), with: .color(.line))
                    // What is over cannot be offered.
                    c.fill(Path(CGRect(x: 1, y: 0, width: size.width, height: y(now, d))), with: .color(.ink3.opacity(0.1)))
                }
                ForEach(l.indices, id: \.self) { i in
                    let w = (g.size.width - 5) / CGFloat(lanes[i].of)
                    event(l[i], height: y(l[i].time.end, d) - y(l[i].time.start, d))
                        .frame(width: max(8, w - 2), height: max(14, y(l[i].time.end, d) - y(l[i].time.start, d) - 1))
                        .offset(x: 3 + w * CGFloat(lanes[i].lane), y: y(l[i].time.start, d))
                }
                ForEach(shown.filter { rule.holds($0, d) }, id: \.self) { b in
                    offered(b, height: y(b.end, d) - y(b.start, d))
                        .frame(width: g.size.width - 4, height: max(8, y(b.end, d) - y(b.start, d) - 1))
                        .offset(x: 2, y: y(b.start, d))
                }
            }
            .contentShape(.rect)
            .gesture(DragGesture(minimumDistance: 0).onChanged { move($0, d) }.onEnded { finish($0, d) })
        }
        .accessibilityElement(children: .contain).accessibilityLabel(d.formatted(date: .complete, time: .omitted))
    }
    private func event(_ e: Booked, height: CGFloat) -> some View {
        let tint = look(e.account)
        return Text(e.title).font(.system(size: 11, weight: .medium)).lineLimit(height > 30 ? 2 : 1).strikethrough(e.off)
            .foregroundStyle(Color(nsColor: tint.text)).padding(.horizontal, 5).padding(.vertical, 1)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(Color(nsColor: tint.fill).opacity(e.takesTime && !e.tentative ? 1 : 0.35), in: .rect(cornerRadius: 5))
            .overlay { if e.tentative { RoundedRectangle(cornerRadius: 5).strokeBorder(Color(nsColor: tint.dot), style: StrokeStyle(lineWidth: 1, dash: [4, 3])) } }
            .help(e.title).accessibilityLabel("\(e.title), \(Words.span(e.time))\(e.takesTime ? "" : ", free")")
    }
    /// Drawn in the neutral main color, because the others mean accounts. Events stay visible under it.
    private func offered(_ b: Block, height: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: 6).fill(Color(nsColor: Theme.main).opacity(0.16))
            .strokeBorder(Color(nsColor: Theme.main), lineWidth: 2)
            .overlay(alignment: .bottomTrailing) {
                if height > 18 {
                    Text(Words.span(b)).font(.system(size: 11, weight: .semibold)).lineLimit(height > 40 ? 2 : 1).minimumScaleFactor(0.8).multilineTextAlignment(.trailing)
                        .foregroundStyle(Color(nsColor: Theme.mainText)).padding(.horizontal, 5).padding(.vertical, 1)
                        .background(Color(nsColor: Theme.main), in: .rect(cornerRadius: 4)).padding(4)
                }
            }
            .accessibilityElement().accessibilityLabel("Offered, \(Words.span(b))").accessibilityAddTraits(.isButton)
            .accessibilityAction(named: "Remove") { times.removeAll { $0 == b } }
    }

    // MARK: Drawing times

    private func move(_ v: DragGesture.Value, _ d: Date) {
        let at = { (y: CGFloat) in Double(y / Self.hour * 60) }
        if drag == nil {
            let y0 = v.startLocation.y, hit = times.first { rule.holds($0, d) && y0 >= y($0.start, d) && y0 < y($0.end, d) }
            let edge: Edge = hit.map { b in
                let tall = y(b.end, d) - y(b.start, d) >= 20
                return tall && y0 - y(b.start, d) < 6 ? .top : tall && y(b.end, d) - y0 < 6 ? .bottom : .whole
            } ?? .new
            drag = Drag(day: d, original: hit, edge: edge, from: at(y0), now: hit)
        }
        guard let g = drag, abs(v.translation.height) > 3 else { return }
        let here = at(v.location.y)
        var (a, b) = (0, 0)
        switch (g.edge, g.original) {
        case (.top, let o?): (a, b) = (DayRule.snapped(here), rule.minute(of: o.end, in: d))
        case (.bottom, let o?): (a, b) = (rule.minute(of: o.start, in: d), DayRule.snapped(here))
        case (.whole, let o?):
            let (s, e) = (rule.minute(of: o.start, in: d), rule.minute(of: o.end, in: d))
            let by = min(1440 - e, max(-s, Int(((here - g.from) / Double(DayRule.step)).rounded()) * DayRule.step))
            (a, b) = (s + by, e + by)
        default: (a, b) = (DayRule.snapped(g.from), DayRule.snapped(here))
        }
        if a > b { swap(&a, &b) }
        let start = max(rule.moment(a, in: d), DayRule.soonest(now)), end = rule.moment(b, in: d)
        drag?.now = start < end ? Block(start: start, end: end) : g.original
    }
    private func finish(_ v: DragGesture.Value, _ d: Date) {
        defer { drag = nil }
        guard let g = drag else { return }
        if hypot(v.translation.width, v.translation.height) <= 3 {
            // A click takes a time away, or offers the half hour under it.
            if let o = g.original { times.removeAll { $0 == o }; return }
            let a = Int(g.from) / 30 * 30, start = max(rule.moment(a, in: d), DayRule.soonest(now)), end = rule.moment(a + 30, in: d)
            if start < end { times = tidyTimes(times: times + [Block(start: start, end: end)], now: now) }
        } else if let n = g.now {
            times = tidyTimes(times: times.filter { $0 != g.original } + [n], now: now)
        }
    }
}
#endif
