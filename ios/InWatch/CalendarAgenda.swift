import Bridge
import SwiftUI

/// Every day with its events, one below the other. The day at the top is the chosen one.
/// A table, because it stays where it is when days are added above.
struct AgendaList: UIViewRepresentable {
    let plan: Planner
    let mail: Mail
    let asked: Int

    func makeCoordinator() -> Keeper { Keeper(plan, mail) }
    func makeUIView(context: Context) -> Days {
        let t = Days(frame: .zero, style: .plain)
        t.accessibilityIdentifier = "agenda"
        t.register(UITableViewCell.self, forCellReuseIdentifier: "event")
        t.register(UITableViewHeaderFooterView.self, forHeaderFooterViewReuseIdentifier: "day")
        (t.dataSource, t.delegate) = (context.coordinator, context.coordinator)
        (t.sectionHeaderTopPadding, t.estimatedRowHeight, t.estimatedSectionHeaderHeight) = (0, 60, 32)
        (t.allowsSelection, t.separatorStyle, t.backgroundColor) = (false, .none, Theme.reading)
        t.contentInset.bottom = 60
        return t
    }
    func updateUIView(_ t: Days, context: Context) {
        let k = context.coordinator, l = plan.laid, d = plan.day, n = asked
        // Before it has a size, it cannot scroll to a day.
        if t.bounds.height > 0 { k.update(t, l, d, n) } else { DispatchQueue.main.async { k.update(t, l, d, n) } }
    }

    /// How high rows are is known only once they were laid out, and every row that turns out higher or lower moves
    /// what is below it. So the day is held at the top until somebody scrolls.
    final class Days: UITableView {
        var held: (day: Int, into: CGFloat)? { didSet { setNeedsLayout() } }
        override func layoutSubviews() {
            super.layoutSubviews()
            // Each time, more heights are known. Twice is enough as a rule.
            for _ in 0..<4 {
                guard let held, bounds.height > 0, held.day < numberOfSections else { return }
                let r = rect(forSection: held.day), end = max(contentSize.height + adjustedContentInset.bottom - bounds.height, 0)
                let y = min(r.minY + min(held.into, max(r.height - 1, 0)), end)
                if abs(contentOffset.y - y) < 1 { return }
                contentOffset.y = y
                super.layoutSubviews()
            }
        }
    }

    final class Keeper: NSObject, UITableViewDataSource, UITableViewDelegate {
        private let plan: Planner, mail: Mail
        private var laid: Planner.Laid?
        private var rows: [[CalendarEvent]] = []
        private var asked = -1
        private var top: Date?
        private var byHand = false, gliding = false
        init(_ plan: Planner, _ mail: Mail) { (self.plan, self.mail) = (plan, mail) }

        func update(_ t: Days, _ new: Planner.Laid?, _ day: Date, _ n: Int) {
            if let new, new.id != laid?.id, !byHand { take(new, t) }
            if laid != nil, !byHand, asked != n || top != day {
                // Until its day is there, it is asked for again.
                guard let s = laid!.days.firstIndex(of: day) else { return }
                let near = asked >= 0 && top != nil && t.window != nil && abs((laid!.days.firstIndex(of: top!) ?? 0) - s) < 10
                (asked, top) = (n, day)
                if near, !UIAccessibility.isReduceMotionEnabled { (t.held, gliding) = (nil, true); t.scrollToRow(at: IndexPath(row: 0, section: s), at: .top, animated: true) } else { t.held = (s, 0) }
            }
        }
        private func take(_ new: Planner.Laid, _ t: Days) {
            let day = top, was = day.flatMap { laid?.days.firstIndex(of: $0) }, into = t.held?.into ?? (gliding ? nil : was.map { t.contentOffset.y - t.rect(forSection: $0).minY }) ?? 0
            gliding = false
            laid = new
            var long = Array(repeating: [CalendarEvent](), count: new.days.count)
            for b in new.bars { for i in b.from...b.to { long[i].append(b.event) } }
            rows = new.days.enumerated().map { i, d in long[i] + (new.short[d] ?? []).map(\.event).sorted { $0.starts < $1.starts } }
            t.reloadData()
            guard was != nil, let s = day.flatMap({ new.days.firstIndex(of: $0) }) else { return }
            t.held = (s, max(into, 0))
        }

        func numberOfSections(in _: UITableView) -> Int { rows.count }
        func tableView(_: UITableView, numberOfRowsInSection s: Int) -> Int { max(rows[s].count, 1) }
        func tableView(_ t: UITableView, cellForRowAt p: IndexPath) -> UITableViewCell {
            let cell = t.dequeueReusableCell(withIdentifier: "event", for: p), plan = plan, mail = mail, day = laid!.days[p.section]
            cell.backgroundColor = Theme.reading
            if let e = rows[p.section].indices.contains(p.row) ? rows[p.section][p.row] : nil {
                cell.contentConfiguration = UIHostingConfiguration { AgendaLine(event: e, day: day, plan: plan).environment(mail) }.margins(.all, 0)
            } else {
                cell.contentConfiguration = UIHostingConfiguration { Text(plan.arriving ? "Still being read" : "Nothing planned").font(.subheadline).foregroundStyle(Color.ink3).padding(.horizontal, 16).padding(.vertical, 12) }.margins(.all, 0)
            }
            return cell
        }
        func tableView(_ t: UITableView, viewForHeaderInSection s: Int) -> UIView? {
            let v = t.dequeueReusableHeaderFooterView(withIdentifier: "day"), plan = plan, d = laid!.days[s]
            v?.contentConfiguration = UIHostingConfiguration { AgendaDay(plan: plan, day: d) }.margins(.all, 0)
            return v
        }

        func scrollViewWillBeginDragging(_ v: UIScrollView) { (byHand, gliding) = (true, false); (v as? Days)?.held = nil }
        func scrollViewDidEndScrollingAnimation(_ v: UIScrollView) {
            gliding = false
            guard !byHand, let t = v as? Days, let s = top.flatMap({ laid?.days.firstIndex(of: $0) }) else { return }
            t.held = (s, 0)
        }
        func scrollViewDidScroll(_ v: UIScrollView) {
            guard byHand, let t = v as? UITableView, let l = laid, let s = t.indexPathForRow(at: CGPoint(x: 20, y: t.contentOffset.y + 40))?.section, top != l.days[s] else { return }
            top = l.days[s]
            plan.go(to: l.days[s])
        }
        func scrollViewDidEndDragging(_ v: UIScrollView, willDecelerate on: Bool) { if !on { ended(v) } }
        func scrollViewDidEndDecelerating(_ v: UIScrollView) { ended(v) }
        private func ended(_ v: UIScrollView) {
            byHand = false
            if let t = v as? Days { update(t, plan.laid, plan.day, asked) }
        }
    }
}

private struct AgendaDay: View {
    let plan: Planner
    let day: Date
    var body: some View {
        let c = plan.calendar, near = c.isDateInToday(day) ? "Today" : c.isDateInTomorrow(day) ? "Tomorrow" : c.isDateInYesterday(day) ? "Yesterday" : nil
        HStack(spacing: 8) {
            let date = Text(day.formatted(Date.FormatStyle(timeZone: plan.zone).weekday(near == nil ? .wide : .abbreviated).month(.abbreviated).day())).foregroundStyle(Color.ink2)
            if let near { Text("\(Text(near).bold())  \(date)") } else { date }
            Spacer(minLength: 0)
        }
        .font(.subheadline).padding(.horizontal, 16).padding(.vertical, 7).background(Color(nsColor: Theme.list))
        .accessibilityElement(children: .ignore).accessibilityLabel(plan.spoken(day)).accessibilityAddTraits(.isHeader)
    }
}

/// When and how long, then what, with whom and where.
private struct AgendaLine: View {
    let event: CalendarEvent
    let day: Date
    let plan: Planner
    @Environment(Mail.self) private var mail
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        let look = mail.look(event.account), big = size.isAccessibilitySize
        Button { plan.choose(event) } label: {
            VStack(alignment: .leading, spacing: 0) {
                TimelineView(.everyMinute) { t in
                    if let s = soon(t.date) { Text(s).font(.caption2.weight(.semibold)).foregroundStyle(Color(nsColor: Theme.mainText)).padding(.horizontal, 16).padding(.vertical, 2).background(Color(nsColor: Theme.main), in: .rect(bottomTrailingRadius: 6)) }
                }
                (big ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(from).font(.footnote).foregroundStyle(Color.ink)
                        if let l = length { Text(l).font(.caption).foregroundStyle(Color.ink2) }
                    }
                    .lineLimit(1).fixedSize().frame(width: big ? nil : 68, alignment: .leading)
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        Circle().fill(Color(nsColor: look.tint.dot).opacity(event.waiting || event.off || !event.takesTime ? 0.4 : 1)).frame(width: 10, height: 10).offset(y: 1)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(event.title).font(.subheadline.weight(.medium)).strikethrough(event.off)
                            if let p = people { Text(p).font(.footnote).foregroundStyle(Color.ink2).lineLimit(1) }
                            if !event.fields.place.isEmpty, event.fields.place != event.joinUrl { Label(event.fields.place, systemImage: "mappin").labelIconToTitleSpacing(4).font(.footnote).foregroundStyle(Color.ink2).lineLimit(1) }
                            if let n = note { Text(n).font(.footnote.weight(.medium)).foregroundStyle(Color.needsText) }
                        }
                        Spacer(minLength: 0)
                        if event.repeats { Image(systemName: "repeat").font(.caption).foregroundStyle(Color.ink3) }
                    }
                }
                .padding(.horizontal, 16).padding(.vertical, 12)
                Rectangle().fill(Color.line).frame(height: 0.7).padding(.leading, 16)
            }
            .frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect)
        }
        .buttonStyle(.plain).foregroundStyle(Color.ink)
        .accessibilityElement(children: .ignore).accessibilityLabel(event.spoken(look.name)).accessibilityAddTraits(.isButton).accessibilityAction { plan.choose(event) }
    }
    private var short: Bool { event.firstDay == nil && (!event.isLong || event.starts >= Moment(day)) }
    private var from: String { !short ? "All day" : event.starts < Moment(day) ? "Until \(clock(event.ends))" : clock(event.starts) }
    private func clock(_ m: Moment) -> String { m.date.formatted(Date.FormatStyle(timeZone: plan.zone).hour().minute()) }
    private var length: String? {
        guard event.firstDay == nil else {
            let n = plan.days(from: event.starts.date, to: event.ends.date)
            return n > 1 ? "\(n)d" : nil
        }
        return Duration.milliseconds(event.ends - event.starts).formatted(.units(allowed: [.days, .hours, .minutes], width: .narrow))
    }
    /// Who else is there.
    private var people: String? {
        let l = event.fields.guests.filter { g in !g.resource && !mail.accounts.contains { $0.address.caseInsensitiveCompare(g.email) == .orderedSame } }.map { $0.name.isEmpty ? $0.email : $0.name }
        return l.isEmpty ? nil : l.count > 2 ? "\(l[0]), \(l[1]) and \(l.count - 2) more" : l.joined(separator: ", ")
    }
    private func soon(_ now: Date) -> String? {
        guard short, !event.off, plan.calendar.isDateInToday(day) else { return nil }
        let m = Int((event.starts.date.timeIntervalSince(now) / 60).rounded(.up))
        return m > 0 && m <= 60 ? "in \(m) min" : m <= 0 && event.ends > Moment(now) ? "now" : nil
    }
    private var note: String? {
        let l = [event.unsaved ? "Not saved" : nil, event.waiting ? "Waiting for your answer" : nil, event.conflict ? "Overlaps another event" : nil].compactMap { $0 }
        return l.isEmpty ? nil : l.joined(separator: ", ")
    }
}
