import Bridge
import SwiftUI

/// How far pages were swiped, in points. Read only by what has to move along.
@Observable final class Slide { var x: CGFloat = 0; var page: CGFloat = 0 }

/// Pages side by side, each one step from the next. `at` is the first one on screen.
struct Swipes<Page: View>: View {
    let limit: Int
    var across = 1
    @Binding var at: Int
    var slide: Slide?
    @ViewBuilder let page: (Int) -> Page
    @State private var shown: Int?
    @State private var byHand = false

    init(limit: Int, across: Int = 1, at: Binding<Int>, slide: Slide? = nil, @ViewBuilder page: @escaping (Int) -> Page) {
        (self.limit, self.across, _at, self.slide, self.page) = (limit, across, at, slide, page)
        _shown = State(initialValue: at.wrappedValue)
    }
    var body: some View {
        ScrollView(.horizontal) {
            LazyHStack(spacing: 0) {
                ForEach(-limit...limit, id: \.self) { i in page(i).containerRelativeFrame(.horizontal, count: across, spacing: 0) }
            }
            .scrollTargetLayout()
        }
        .scrollIndicators(.never)
        .scrollTargetBehavior(.viewAligned(limitBehavior: across == 1 ? .alwaysByOne : .automatic))
        .scrollPosition(id: $shown, anchor: .leading)
        .onScrollGeometryChange(for: CGPoint.self) { CGPoint(x: $0.contentOffset.x + $0.contentInsets.leading, y: $0.containerSize.width) } action: { _, p in
            slide?.x = p.x
            slide?.page = p.y / CGFloat(across)
        }
        .onChange(of: at) {
            guard !byHand, shown != at else { return }
            withAnimation(abs(at - (shown ?? at)) <= across ? .snappy : nil) { shown = at }
        }
        .onChange(of: shown) { if byHand, let s = shown, s != at { at = s } }
        .onScrollPhaseChange { _, now in
            if now == .interacting { byHand = true } else if now == .idle, byHand {
                if let s = shown, s != at { at = s }
                byHand = false
            }
        }
    }
}

extension Planner {
    /// Whole days or weeks from one date to another.
    func days(from a: Date, to b: Date) -> Int { calendar.dateComponents([.day], from: a, to: b).day! }
    func day(_ n: Int, after d: Date) -> Date { calendar.date(byAdding: .day, value: n, to: d)! }
    func week(of d: Date) -> Date { calendar.dateInterval(of: .weekOfYear, for: d)!.start }
    func weeks(from a: Date, to b: Date) -> Int { Int((Double(days(from: week(of: a), to: week(of: b))) / 7).rounded()) }
}

/// The week of the chosen day. Pulled down, it becomes five weeks that scroll up and down.
struct WeekStrip: View {
    let plan: Planner
    let chose: () -> Void
    @State private var open = false
    /// Week 0.
    @State private var base = Date.now
    @State private var scrolling = false
    @State private var top: Int?
    @Environment(\.accessibilityReduceMotion) private var still
    private let row: CGFloat = 46, limit = 104

    var body: some View {
        let c = plan.calendar, first = plan.week(of: base)
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(0..<7, id: \.self) { i in
                    Text(c.veryShortStandaloneWeekdaySymbols[(c.firstWeekday - 1 + i) % 7]).font(.caption2.weight(.bold)).foregroundStyle(Color.ink2).frame(maxWidth: .infinity)
                }
            }
            .padding(.vertical, 4).accessibilityHidden(true)
            Group {
                if open { weeks(first) } else {
                    Swipes(limit: limit, at: Binding { plan.weeks(from: base, to: plan.day) } set: { plan.go(to: plan.day(7 * ($0 - plan.weeks(from: base, to: plan.day)), after: plan.day)) }) { w in week(plan.day(7 * w, after: first)) }
                        .id(base).frame(height: row).accessibilityElement(children: .contain).accessibilityIdentifier("week")
                }
            }
            .clipped()
            Button { pull(!open) } label: { Capsule().fill(Color.ink3).frame(width: 30, height: 4).frame(maxWidth: .infinity, minHeight: 22).contentShape(.rect) }
                .buttonStyle(.plain).accessibilityLabel(open ? "Show One Week" : "Show More Weeks")
                .highPriorityGesture(DragGesture(minimumDistance: 8).onEnded { v in if abs(v.translation.height) > 12 { pull(v.translation.height > 0) } })
        }
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
        .background(Color(nsColor: Theme.list), in: .rect(bottomLeadingRadius: 14, bottomTrailingRadius: 14))
        .background(Color(nsColor: Theme.reading))
        .overlay(alignment: .bottom) { UnevenRoundedRectangle(bottomLeadingRadius: 14, bottomTrailingRadius: 14).stroke(Color.line).frame(height: 30).mask(alignment: .bottom) { Rectangle().frame(height: 14) }.allowsHitTesting(false) }
        .onChange(of: plan.day, initial: true) { if abs(plan.weeks(from: base, to: plan.day)) > limit - 8 { base = plan.day } }
    }
    private func pull(_ down: Bool) {
        top = plan.weeks(from: base, to: plan.day)
        withAnimation(still ? nil : .snappy(duration: 0.25)) { open = down }
    }
    private func weeks(_ first: Date) -> some View {
        ScrollView {
            LazyVStack(spacing: 0) { ForEach(-limit...limit, id: \.self) { w in week(plan.day(7 * w, after: first), many: true).frame(height: row) } }.scrollTargetLayout()
        }
        .scrollIndicators(.never).scrollTargetBehavior(.viewAligned).scrollPosition(id: $top, anchor: .top)
        .onScrollPhaseChange { _, now in withAnimation(.easeOut(duration: 0.2)) { scrolling = now == .interacting || now == .decelerating } }
        .opacity(scrolling ? 0.3 : 1)
        .overlay {
            if scrolling, let t = top {
                // The month that most of the rows belong to.
                Text(plan.day(7 * t + 17, after: first).formatted(Date.FormatStyle(timeZone: plan.zone).month(.wide).year())).font(.headline).allowsHitTesting(false)
            }
        }
        .frame(height: row * 5)
        .onChange(of: plan.day) {
            let w = plan.weeks(from: base, to: plan.day)
            if let t = top, !(t..<t + 5).contains(w) { withAnimation { top = w } }
        }
    }
    private func week(_ monday: Date, many: Bool = false) -> some View {
        HStack(spacing: 0) { ForEach(0..<7, id: \.self) { i in day(plan.day(i, after: monday), many) } }
    }
    private func day(_ d: Date, _ many: Bool) -> some View {
        let c = plan.calendar, on = c.isDate(d, inSameDayAs: plan.day), now = c.isDateInToday(d), n = c.component(.day, from: d)
        return Button { plan.go(to: d); chose() } label: {
            VStack(spacing: 0) {
                if many, n == 1 { Text(d.formatted(Date.FormatStyle(timeZone: plan.zone).month(.abbreviated))).font(.caption2.weight(.semibold)) }
                Text("\(n)").font(.callout.weight(now || on ? .bold : .regular))
                    .foregroundStyle(on ? Color(nsColor: Theme.mainText) : Color.ink).frame(width: 34, height: many && n == 1 ? 26 : 34)
                    .background(on ? Color(nsColor: Theme.main) : now ? Color(nsColor: Theme.selection) : .clear, in: .capsule)
            }
            .lineLimit(1).frame(maxWidth: .infinity, maxHeight: .infinity)
            // Every other month is shaded, so that they can be told apart.
            .background { if many, c.component(.month, from: d) % 2 == 0 { Rectangle().fill(Color(nsColor: Theme.reading).opacity(0.8)) } }.contentShape(.rect)
        }
        .buttonStyle(.plain).accessibilityLabel(plan.spoken(d)).accessibilityAddTraits(on ? .isSelected : [])
    }
}
