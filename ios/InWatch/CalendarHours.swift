import Bridge
import SwiftUI

/// Where the hours were scrolled to. It stays while the view changes or the phone turns.
final class HourPlace { var minute: CGFloat? }

/// Days by the hour, one, three or a week side by side. A tap on a free time starts an event there. A held event can be moved.
struct HourPages: View {
    let plan: Planner
    let spread: Spread
    let wide: Bool
    let asked: Int
    let place: HourPlace
    @State private var base = Date.now
    @State private var slide = Slide()
    @State private var spot = ScrollPosition(edge: .top)
    @State private var held: Held?
    /// All events of the whole day are shown, not only the first few.
    @State private var all = false
    static let hour: CGFloat = 60
    private let side: CGFloat = 54

    /// The event being moved, from which day, and by how much.
    struct Held: Equatable { let event: CalendarEvent; let from: Date; var days, minutes: Int }

    init(plan: Planner, spread: Spread, wide: Bool, asked: Int, place: HourPlace) {
        (self.plan, self.spread, self.wide, self.asked, self.place) = (plan, spread, wide, asked, place)
        _spot = State(initialValue: ScrollPosition(y: place.minute.map { $0 / 60 * Self.hour } ?? Self.start(plan, wide)))
    }
    private var weekly: Bool { spread == .week || spread == .workWeek }
    private var limit: Int { weekly ? 60 : 400 }
    /// The days of one page.
    private func days(_ i: Int) -> [Date] {
        if !weekly { return [plan.day(i, after: plan.calendar.startOfDay(for: base))] }
        return Planner.days(of: spread == .week ? .week : .workWeek, at: plan.day(7 * i, after: base), plan.calendar)
    }
    private var at: Int { weekly ? plan.weeks(from: base, to: plan.day) : plan.days(from: plan.calendar.startOfDay(for: base), to: plan.day) }
    private var across: Int { spread == .threeDays ? 3 : 1 }

    var body: some View {
        VStack(spacing: 0) {
            DayNames(plan: plan, slide: slide, across: across, limit: limit, side: side, wide: wide, all: $all, days: days).zIndex(1)
            ScrollView {
                HStack(alignment: .top, spacing: 0) {
                    HourNames(plan: plan, now: plan.days.contains { plan.calendar.isDateInToday($0) }).frame(width: side)
                    Swipes(limit: limit, across: across, at: Binding { at } set: { i in plan.go(to: weekly ? plan.day(7 * (i - at), after: plan.day) : days(i)[0]) }, slide: slide) { i in
                        HStack(spacing: 0) { ForEach(days(i), id: \.self) { DayColumn(plan: plan, day: $0, compact: weekly, held: $held) } }
                            .zIndex(held.map { days(i).contains($0.from) } == true ? 1 : 0)
                    }
                    .id(base)
                    .overlay(alignment: .topLeading) { if plan.days.contains(where: { plan.calendar.isDateInToday($0) }) { NowLine(plan: plan, strong: false) } }
                    // Sideways, the next page would show beside the camera.
                    .clipped()
                }
                .frame(height: 24 * Self.hour)
            }
            .contentMargins(.top, 8, for: .scrollContent).contentMargins(.bottom, 70, for: .scrollContent)
            .scrollPosition($spot)
            .onScrollGeometryChange(for: CGFloat.self) { $0.contentOffset.y } action: { _, y in place.minute = y / Self.hour * 60 }
            .accessibilityIdentifier("hours")
        }
        .sensoryFeedback(.impact, trigger: held != nil) { _, now in now }
        .sensoryFeedback(.selection, trigger: held)
        .onChange(of: asked) { if plan.days.contains(where: { plan.calendar.isDateInToday($0) }) { withAnimation(.snappy) { spot.scrollTo(y: Self.start(plan, wide)) } } }
        .onChange(of: plan.day, initial: true) { if abs(at) > limit - 5 { base = plan.day } }
    }
    /// A while before now, or before the working hours of another day.
    private static func start(_ plan: Planner, _ wide: Bool) -> CGFloat {
        let c = plan.calendar.dateComponents([.hour, .minute], from: .now)
        let minute = plan.calendar.isDateInToday(plan.day) ? c.hour! * 60 + c.minute! - (wide ? 60 : 180) : plan.working.lowerBound - 60
        return CGFloat(max(0, minute)) / 60 * hour
    }
}

/// The names of the days, and above the hours what lasts all day. Moves along with the days below.
private struct DayNames: View {
    let plan: Planner
    let slide: Slide
    let across, limit: Int
    let side: CGFloat
    let wide: Bool
    @Binding var all: Bool
    let days: (Int) -> [Date]
    @Environment(Mail.self) private var mail
    private let line: CGFloat = 24

    var body: some View {
        let few = wide ? 1 : 2
        GeometryReader { g in
            let page = max(slide.page > 0 ? slide.page : (g.size.width - side) / CGFloat(across), 1)
            let first = Int((slide.x / page).rounded(.down)), l = plan.laid
            let pages = (first...first + across).filter { abs($0 - limit) <= limit }
            let most = pages.filter { CGFloat($0) * page < slide.x + page * CGFloat(across) - 1 }.flatMap { days($0 - limit) }.map { d in rows(d, l) }.max() ?? 0
            let shown = all ? min(most, 6) : min(most, few)
            VStack(spacing: 0) {
                ZStack(alignment: .topLeading) {
                    ForEach(pages, id: \.self) { p in
                        let ds = days(p - limit), w = page / CGFloat(ds.count)
                        ForEach(ds.indices, id: \.self) { i in name(ds[i], hidden: rows(ds[i], l) - shown).frame(width: w, alignment: .leading).offset(x: side + CGFloat(p) * page - slide.x + CGFloat(i) * w) }
                    }
                    if let l {
                        ForEach(l.bars.filter { $0.row < shown }) { b in
                            if let r = place(b, l, pages, page) {
                                Button { plan.choose(b.event) } label: {
                                    Text(b.event.title).font(.caption.weight(.semibold)).lineLimit(1).padding(.leading, 8 + max(0, -r.lowerBound)).padding(.trailing, 4)
                                        .frame(width: r.upperBound - r.lowerBound - 3, height: line - 3, alignment: .leading).modifier(EventLook(event: b.event, tint: mail.look(b.event.account).tint))
                                }
                                .buttonStyle(.plain).accessibilityLabel(b.event.spoken(mail.look(b.event.account).name))
                                .offset(x: side + r.lowerBound + 1, y: top + CGFloat(b.row) * line)
                            }
                        }
                    }
                }
                .frame(width: g.size.width, height: top + CGFloat(shown) * line + 3, alignment: .topLeading)
                .mask(alignment: .trailing) { Rectangle().frame(width: g.size.width - side) }
                .overlay(alignment: .topLeading) {
                    VStack(spacing: 0) {
                        Text(plan.zone.abbreviation(for: plan.day) ?? "").frame(height: top)
                        if most > few {
                            Button(all ? "Show Fewer" : "Show All", systemImage: all ? "chevron.up" : "chevron.down") { withAnimation(.snappy(duration: 0.2)) { all.toggle() } }.labelStyle(.iconOnly).frame(width: side, height: line)
                        } else if shown > 0 { Text("All day").frame(height: line) }
                    }
                    .font(.caption2).foregroundStyle(Color.ink2).lineLimit(1).minimumScaleFactor(0.7).frame(width: side)
                }
                Rectangle().fill(Color.line).frame(height: 1)
            }
            .background(Color(nsColor: Theme.reading))
            .preference(key: Tall.self, value: top + CGFloat(shown) * line + 4)
        }
        .dynamicTypeSize(...DynamicTypeSize.xxLarge).buttonStyle(.plain)
        .modifier(FitsTall(least: top + 4))
    }
    private var top: CGFloat { wide ? 26 : 42 }
    private func rows(_ d: Date, _ l: Planner.Laid?) -> Int {
        guard let l, let i = l.days.firstIndex(of: d) else { return 0 }
        return l.bars.filter { $0.from <= i && i <= $0.to }.map { $0.row + 1 }.max() ?? 0
    }
    /// From where to where a bar reaches, in points from the first day on screen.
    private func place(_ b: Planner.Bar, _ l: Planner.Laid, _ pages: [Int], _ page: CGFloat) -> Range<CGFloat>? {
        var r: Range<CGFloat>?
        for p in pages {
            let ds = days(p - limit), w = page / CGFloat(ds.count)
            for (i, d) in ds.enumerated() where l.days[b.from] <= d && d <= l.days[b.to] {
                let x = CGFloat(p) * page - slide.x + CGFloat(i) * w
                r = (r?.lowerBound ?? x)..<(x + w)
            }
        }
        return r
    }
    private func name(_ d: Date, hidden: Int) -> some View {
        let now = plan.calendar.isDateInToday(d), s = Date.FormatStyle(timeZone: plan.zone)
        return (wide ? AnyLayout(HStackLayout(spacing: 5)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 0))) {
            Text(d.formatted(s.weekday(.abbreviated))).font(.caption).foregroundStyle(now ? wide ? Color(nsColor: Theme.reading) : .ink : .ink2)
            HStack(spacing: 6) {
                Text("\(plan.calendar.component(.day, from: d))").font(.callout).monospacedDigit().foregroundStyle(now && wide ? Color(nsColor: Theme.reading) : .ink)
                if hidden > 0 { Text("+\(hidden)").font(.caption2).foregroundStyle(Color.ink2) }
            }
        }
        .background { if now && wide { Capsule().fill(Color(nsColor: Theme.main)).padding(.horizontal, -7) } }
        .fontWeight(now ? .bold : .regular).padding(.leading, now && wide ? 11 : 7).frame(maxWidth: .infinity, minHeight: top, maxHeight: top, alignment: .leading)
        .overlay(alignment: .bottom) { if now && !wide { Rectangle().fill(Color(nsColor: Theme.main)).frame(height: 3).padding(.leading, 1) } }
        .overlay(alignment: .leading) { Rectangle().fill(Color.line).frame(width: 1) }
        .accessibilityElement(children: .ignore).accessibilityLabel(plan.spoken(d)).accessibilityAddTraits(.isHeader)
    }
    private struct Tall: PreferenceKey {
        static let defaultValue: CGFloat = 0
        static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
    }
    /// As high as what is inside, which only the inside knows.
    private struct FitsTall: ViewModifier {
        let least: CGFloat
        @State private var h: CGFloat?
        func body(content: Content) -> some View { content.frame(height: max(h ?? least, least)).onPreferenceChange(Tall.self) { v in MainActor.assumeIsolated { h = v } } }
    }
}

private struct HourNames: View {
    let plan: Planner
    let now: Bool
    var body: some View {
        TimelineView(.everyMinute) { t in
            let m = now ? plan.rule.minute(of: Moment(t.date), in: plan.calendar.startOfDay(for: t.date)) : nil
            ZStack(alignment: .topTrailing) {
                Color.clear
                ForEach(1..<24, id: \.self) { h in
                    // The time that it is now stands in place of the hour beside it.
                    if m.map({ abs($0 - h * 60) >= 14 }) ?? true { label(plan.rule.moment(h * 60, in: plan.day).date, plan.rule.label(plan.rule.moment(h * 60, in: plan.day).date, plan.zone), h * 60) }
                }
                if let m { label(t.date, t.date.formatted(Date.FormatStyle(timeZone: plan.zone).hour().minute()), m).fontWeight(.bold).foregroundStyle(Color.ink) }
            }
        }
        .foregroundStyle(Color.ink2).dynamicTypeSize(...DynamicTypeSize.large).accessibilityHidden(true)
    }
    private func label(_ d: Date, _ s: String, _ minute: Int) -> some View {
        Text(s).font(.caption2).monospacedDigit().lineLimit(1).minimumScaleFactor(0.6).frame(maxWidth: .infinity, alignment: .trailing).padding(.trailing, 5).padding(.leading, 2)
            .frame(height: 14).offset(y: CGFloat(minute) / 60 * HourPages.hour - 7)
    }
}

private struct NowLine: View {
    let plan: Planner
    let strong: Bool
    var body: some View {
        TimelineView(.everyMinute) { t in
            // Strong on today, and faint on the days beside it.
            HStack(spacing: 0) { Circle().frame(width: 7, height: 7).opacity(strong ? 1 : 0); Rectangle().frame(height: strong ? 1.5 : 1) }
                .foregroundStyle(Color(nsColor: Theme.main).opacity(strong ? 1 : 0.25)).offset(x: 0, y: CGFloat(plan.rule.minute(of: Moment(t.date), in: plan.calendar.startOfDay(for: t.date))) / 60 * HourPages.hour - 3.5)
        }
        .allowsHitTesting(false).accessibilityHidden(true)
    }
}

/// One day from midnight to midnight.
private struct DayColumn: View {
    let plan: Planner
    let day: Date
    /// Seven days leave little room for words.
    let compact: Bool
    @Binding var held: HourPages.Held?
    @Environment(Mail.self) private var mail
    private let hour = HourPages.hour

    var body: some View {
        let over = plan.rule.next(day) <= .now, today = plan.calendar.isDateInToday(day)
        GeometryReader { g in
            ZStack(alignment: .topLeading) {
                Canvas { c, size in
                    if over { c.fill(Path(CGRect(origin: .zero, size: size)), with: .color(.off)) } else if today && compact { c.fill(Path(CGRect(origin: .zero, size: size)), with: .color(Color(nsColor: Theme.selection).opacity(0.45))) }
                    for h in 0..<24 {
                        let y = CGFloat(h) * hour
                        c.fill(Path(CGRect(x: 0, y: y, width: size.width, height: 1)), with: .color(.line))
                        c.stroke(Path { $0.move(to: CGPoint(x: 0, y: y + hour / 2)); $0.addLine(to: CGPoint(x: size.width, y: y + hour / 2)) }, with: .color(.line), style: StrokeStyle(lineWidth: 0.7, dash: [3, 3]))
                    }
                    c.fill(Path(CGRect(x: 0, y: 0, width: 1, height: size.height)), with: .color(.line))
                }
                .contentShape(.rect).onTapGesture { p in plan.write(on: day, minute: min(Int(p.y / hour * 2), 47) * 30) }
                .accessibilityElement().accessibilityLabel(plan.spoken(day)).accessibilityAddTraits(.isButton).accessibilityHint("Starts an event on this day").accessibilityAction { plan.write(on: day) }
                ForEach(plan.laid?.short[day] ?? []) { piece($0, column: g.size.width) }
                if today { NowLine(plan: plan, strong: true).zIndex(2) }
            }
        }
        .frame(height: 24 * hour).frame(maxWidth: .infinity).zIndex(held?.from == day ? 1 : 0)
    }
    private func piece(_ p: Planner.Piece, column: CGFloat) -> some View {
        let e = p.event, wide = (column - 3) / CGFloat(p.lanes), by = held.flatMap { $0.event.at == e.at ? $0 : nil }
        let a = CGFloat(plan.rule.minute(of: e.starts, in: day)), b = CGFloat(plan.rule.minute(of: e.ends, in: day)), tall = max((b - a) / 60 * hour - 2, 20)
        var words = Text("\(Text(e.title).bold())\(!compact && wide > 200 && !e.fields.place.isEmpty && e.fields.place != e.joinUrl ? "  \(e.fields.place)" : "")")
        if let by, let f = Planner.moved(e.fields, days: by.days, minutes: by.minutes, endOnly: false, plan.calendar), case .moment(let from, _) = f.start, case .moment(let to, _) = f.end {
            words = Text("\(Text(e.title).bold()) \(plan.span(Block(start: from, end: to)))")
        }
        // Not a button, which would keep the touch for itself and could not be held. And always the same view, or the hold would end as it begins.
        return words
        .font(compact ? .caption2 : .caption).lineLimit(max(1, Int((tall - 4) / 15))).padding(.leading, compact ? 7 : 9).padding(.trailing, 2).padding(.vertical, tall < 24 ? 1 : 3)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading).clipped().modifier(EventLook(event: e, tint: mail.look(e.account).tint))
        .frame(width: max(wide - 1.5, 6), height: tall)
        // As one, or the shadow would also fall on the text.
        .compositingGroup().shadow(color: .black.opacity(by == nil ? 0 : 0.25), radius: 6, y: 2)
        .onTapGesture { plan.choose(e) }
        .gesture(Hold(on: e.canEdit) { d in
            let step = CGFloat(DayRule.step)
            held = .init(event: e, from: day, days: Int((d.width / column).rounded()), minutes: Int((d.height / hour * 60 / step).rounded() * step))
        } done: { stays in
            if stays, let h = held { plan.move(h.event, days: h.days, minutes: h.minutes, endOnly: false) }
            held = nil
        })
        .offset(x: 2 + CGFloat(p.lane) * wide + CGFloat(by?.days ?? 0) * column, y: (a + CGFloat(by?.minutes ?? 0)) / 60 * hour + 1).zIndex(by == nil ? 0 : 1)
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .accessibilityElement(children: .ignore).accessibilityLabel(e.spoken(mail.look(e.account).name)).accessibilityAddTraits(.isButton).accessibilityAction { plan.choose(e) }
    }
}

/// Taking hold of something with a long press, and moving it. A quick swipe still scrolls.
private struct Hold: UIGestureRecognizerRepresentable {
    let on: Bool
    /// How far it is from where it was.
    let moved: (CGSize) -> Void
    let done: (_ stays: Bool) -> Void
    final class Coordinator { var start = CGPoint.zero }
    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }
    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let r = UILongPressGestureRecognizer()
        r.minimumPressDuration = 0.4
        r.isEnabled = on
        return r
    }
    func updateUIGestureRecognizer(_ r: UILongPressGestureRecognizer, context: Context) { r.isEnabled = on }
    func handleUIGestureRecognizerAction(_ r: UILongPressGestureRecognizer, context: Context) {
        // In the window, because the event itself moves along. Without a window named, x and y would be those of a phone held upright.
        let p = r.location(in: r.view?.window), from = context.coordinator.start
        switch r.state {
        case .began: context.coordinator.start = p; moved(.zero)
        case .changed: moved(CGSize(width: p.x - from.x, height: p.y - from.y))
        case .ended: done(true)
        default: done(false)
        }
    }
}

/// Filled when it takes time, dashed while it waits for something. The strong edge is in the color of the account.
struct EventLook: ViewModifier {
    let event: CalendarEvent
    let tint: Theme.Tint
    var edge: CGFloat = 4
    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 4), open = event.waiting || event.unsaved, dot = event.unsaved ? Color.needsText : Color(nsColor: tint.dot)
        content.foregroundStyle(event.unsaved ? Color.needsText : Color(nsColor: tint.text)).strikethrough(event.off)
            .background {
                (event.unsaved ? Color.needs : Color(nsColor: tint.fill).opacity(open || event.off || !event.takesTime ? 0.4 : 1))
                    .overlay(alignment: .leading) { dot.opacity(event.off ? 0.4 : 1).frame(width: edge) }
                    .background(Color(nsColor: Theme.reading)).clipShape(shape)
            }
            .overlay {
                if open { shape.strokeBorder(dot, style: StrokeStyle(lineWidth: 1.2, dash: [4, 3])) } else if !event.takesTime || event.off { shape.strokeBorder(dot.opacity(0.4)) }
            }
            .contentShape(shape)
    }
}
