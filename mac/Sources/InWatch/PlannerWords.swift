import Bridge
import SwiftUI

extension Planner {
    private func style(_ z: TimeZone) -> Date.FormatStyle { Date.FormatStyle(timeZone: z) }
    func clock(_ m: Moment) -> String { m.date.formatted(style(zone).hour().minute()) }
    func span(_ b: Block) -> String { (b.start.date..<max(b.end, b.start).date).formatted(Date.IntervalFormatStyle(timeZone: zone).hour().minute()) }
    func when(_ e: CalendarEvent, _ z: TimeZone) -> String {
        if e.firstDay != nil { return when(e.fields) }
        return (e.starts.date..<e.ends.date).formatted(Date.IntervalFormatStyle(timeZone: z).weekday(.abbreviated).month(.abbreviated).day().hour().minute())
    }
    /// Its time on a day that is already named.
    func time(_ e: CalendarEvent) -> String { e.firstDay != nil ? "all day" : e.isLong ? when(e, zone) : span(e.time) }
    func when(_ f: EventFields) -> String { when(f.start, f.end) }
    func when(_ start: EventTime, _ end: EventTime) -> String {
        switch (start, end) {
        case (.moment(let a, _), .moment(let b, _)):
            return (a.date..<max(a, b).date).formatted(Date.IntervalFormatStyle(timeZone: zone).weekday(.abbreviated).month(.abbreviated).day().hour().minute())
        case (.day(let a), .day(let b)):
            guard let x = Self.date(a, calendar), let y = Self.date(b, calendar).flatMap({ calendar.date(byAdding: .day, value: -1, to: $0) }) else { return "" }
            let s = style(zone).weekday(.abbreviated).month(.abbreviated).day()
            return y > x ? "\(x.formatted(s)) to \(y.formatted(s))" : "\(x.formatted(s)), all day"
        default: return ""
        }
    }
    func repeats(_ e: CalendarEvent) -> String {
        RepeatRule(e.fields.repeat, weekday: calendar.component(.weekday, from: e.starts.date), monthDay: calendar.component(.day, from: e.starts.date)).words
    }
    /// The days on the calendar between two columns. A work week leaves some out.
    func apart(_ column: Int, _ n: Int) -> Int { let l = days; guard column < l.count else { return 0 }; return calendar.dateComponents([.day], from: l[column], to: l[min(max(column + n, 0), l.count - 1)]).day! }
}

extension CalendarEvent {
    /// For VoiceOver, with everything that color and outline say.
    func spoken(_ account: String) -> String {
        var l = [title, isLong ? "all day" : Words.span(time), account]
        if waiting { l.append("waiting for your answer") }
        if unsaved { l.append("not saved") }
        if off { l.append(calledOff ? "called off" : "declined") }
        if conflict { l.append("overlaps another event") }
        return l.joined(separator: ", ")
    }
}

extension InvitationAnswer {
    var words: String { switch self { case .waiting: "no answer yet"; case .accepted: "yes"; case .tentative: "maybe"; case .declined: "no" } }
}

/// What has to be decided before a change is saved.
struct Questions: ViewModifier {
    let plan: Planner
    /// A sheet asks on its own, because nothing can appear behind it.
    let on: Bool
    func body(content: Content) -> some View {
        content.confirmationDialog(title, isPresented: Binding { on && plan.question != nil } set: { if !$0 { plan.question = nil } }, titleVisibility: .visible) {
            switch plan.question {
            case .guests(let always, let removing, let run):
                Button(removing ? "Delete and Tell Guests" : "Save and Send Update") { run(.everyone) }
                if !always { Button(removing ? "Delete Without Telling Them" : "Save Without Telling Them") { run(.nobody) } }
                Button(removing ? "Keep Event" : "Keep Editing", role: .cancel) {}
            case .scope(_, let one, let run):
                // The next question can only appear once this one is gone.
                if one { Button("Only This One") { later { run(.one) } } }
                Button("This and Later Ones") { later { run(.following) } }
                Button("All of Them") { later { run(.all) } }
                Button("Cancel", role: .cancel) {}
            case .delete(_, let run):
                Button("Delete", role: .destructive, action: run)
                Button("Cancel", role: .cancel) {}
            case nil: EmptyView()
            }
        } message: {
            switch plan.question {
            case .guests(true, _, _): Text("This calendar's service always tells guests about changes to a meeting.")
            case .guests: Text("Other people are invited to this event.")
            case .scope: Text("This event repeats.")
            case .delete: Text("It is removed from every device.")
            case nil: EmptyView()
            }
        }
    }
    private var title: String {
        switch plan.question {
        case .guests(_, let removing, _): removing ? "Tell the guests that it is cancelled?" : "Send an update to the guests?"
        case .scope(let t, _, _), .delete(let t, _): t
        case nil: ""
        }
    }
    private func later(_ run: @escaping () -> Void) { Task { try? await Task.sleep(for: .milliseconds(80)); run() } }
}
extension View {
    func asking(_ plan: Planner) -> some View { modifier(Questions(plan: plan, on: true)) }
}
