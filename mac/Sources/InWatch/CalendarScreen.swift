import AppKit
import Bridge
import SwiftUI

/// The grid with the details beside it, in place of the list and the reading pane.
struct CalendarScreen: View {
    @Environment(Mail.self) private var mail
    private var plan: Planner { mail.planner }

    var body: some View {
        @Bindable var plan = mail.planner
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                if let w = warning { Label(w, systemImage: "clock.arrow.circlepath").font(.system(size: 12)).foregroundStyle(Color.ink2).padding(7).frame(maxWidth: .infinity).background(Color(nsColor: Theme.list)) }
                if plan.view == .month { MonthGrid(plan: plan) } else { HourGrid(plan: plan) }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            Divider()
            EventDetails(plan: plan).frame(width: 292)
        }
        .background(Color(nsColor: Theme.reading))
        .navigationTitle(plan.title)
        .modifier(Questions(plan: plan, on: plan.draft == nil))
        .sheet(item: Binding { plan.draft } set: { if $0 == nil { plan.cutOff = plan.draft }; plan.draft = $0 }) { EventEditor(draft: $0, plan: plan).environment(mail) }
        .onAppear { plan.reload() }
    }
    /// The grid never looks complete when it is not.
    private var warning: String? {
        if plan.arriving { return "Events for these dates are still arriving." }
        if let s = plan.states.first(where: { $0.problem != nil }) { return "\(mail.look(s.account).name): \(s.problem!)" }
        if let s = plan.states.first(where: \.incomplete), mail.accounts.contains(where: { $0.id == s.account }) { return "\(mail.look(s.account).name): the calendar is still being read." }
        return nil
    }
}

/// The calendar's part of the window's toolbar.
struct CalendarActions: ToolbarContent {
    @Environment(Mail.self) private var mail
    var body: some ToolbarContent {
        @Bindable var plan = mail.planner
        ToolbarItemGroup {
            Button("Today") { plan.today() }.help("Today (⌘T)")
            Button("Previous", systemImage: "chevron.left") { plan.step(-1) }.help("Previous (⌥⌘←)")
            Button("Next", systemImage: "chevron.right") { plan.step(1) }.help("Next (⌥⌘→)")
        }
        ToolbarSpacer(.flexible)
        ToolbarItem { ZoneMenu(plan: plan) }
        ToolbarItem {
            Picker("View", selection: $plan.view) { ForEach(Planner.View.allCases, id: \.self) { Text($0.words).tag($0) } }.pickerStyle(.segmented)
        }
    }
}

private struct ZoneMenu: View {
    let plan: Planner
    /// Whether the list of all time zones is open to add one, or to change the main one.
    @State private var adds = false
    var body: some View {
        ZoneButton { more in
            Toggle("Follow This Mac When I Travel", isOn: Binding { plan.followsMac } set: { plan.setZone($0 ? nil : plan.zone) })
            Divider()
            Section("Main time zone") {
                Toggle("\(Zones.city(plan.zone)), \(Zones.name(plan.zone))", isOn: .constant(true))
                ForEach(plan.others, id: \.identifier) { z in Button("\(Zones.city(z)), \(Zones.name(z))") { let was = plan.zone; plan.toggle(z); plan.setZone(z); plan.toggle(was) } }
                Button("Other…") { adds = false; more() }
            }
            Section("Also show") {
                ForEach(plan.others, id: \.identifier) { z in Toggle("\(Zones.city(z)), \(Zones.name(z))", isOn: Binding { true } set: { _ in plan.toggle(z) }) }
                if plan.others.count < 2 { Button("Add a Time Zone…") { adds = true; more() } }
            }
        } label: { Label("Time Zones", systemImage: "globe") } choose: { z in
            if !adds { plan.setZone(z) } else if z != plan.zone, !plan.others.contains(z) { plan.toggle(z) }
        }
        .help("Time zones")
    }
}

/// How an event looks everywhere: filled when it is certain, outlined while it needs an answer or is not saved.
private struct EventLook: ViewModifier {
    let event: CalendarEvent
    let tint: Theme.Tint
    let chosen: Bool
    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 5), open = event.waiting || event.unsaved
        content
            .foregroundStyle(event.unsaved ? Color.needsText : Color(nsColor: tint.text)).strikethrough(event.off)
            .background(event.unsaved ? Color.needs : Color(nsColor: tint.fill).opacity(open || event.off || !event.takesTime ? 0.4 : 1), in: shape)
            .background(Color(nsColor: Theme.reading), in: shape)
            .overlay {
                if chosen { shape.strokeBorder(Color.ink, lineWidth: 2) } else if open {
                    shape.strokeBorder(event.unsaved ? Color.needsText : Color(nsColor: tint.dot), style: StrokeStyle(lineWidth: 1.5, dash: [4, 3]))
                } else if !event.takesTime || event.off { shape.strokeBorder(Color(nsColor: tint.dot).opacity(0.4)) }
            }
            .contentShape(shape).help(event.title)
    }
}
private extension CalendarInfo {
    /// Accounts and calendars share one list and both count from 1, so a plain number would stand for two rows.
    var listed: String { "calendar \(id)" }
}
/// Days side by side, with the hours of up to three time zones.
private struct HourGrid: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    private static let hour: CGFloat = 48, gutter: CGFloat = 62, bar: CGFloat = 22
    @State private var drag: Drag?
    /// What is being drawn on empty space: the day, and minutes from and to.
    @State private var drawn: (day: Int, from: Int, to: Int)?

    private struct Drag { let event: CalendarEvent, day: Int, endOnly: Bool; var days = 0, minutes = 0 }

    var body: some View {
        let days = plan.view == .month ? [plan.day] : plan.days, zones = plan.others.reversed() + [plan.zone], rule = plan.rule
        VStack(spacing: 0) {
            HStack(alignment: .bottom, spacing: 0) {
                ForEach(zones, id: \.identifier) { z in
                    Text(rule.apart(z, days) ? "Clocks change" : Zones.city(z)).font(.system(size: 11)).foregroundStyle(Color.ink2)
                        .lineLimit(2).multilineTextAlignment(.trailing).padding(.trailing, 6).frame(width: Self.gutter, alignment: .trailing)
                }
                ForEach(days, id: \.self) { name($0) }
            }
            .padding(.vertical, 7)
            if !plan.bars.isEmpty { long(days, CGFloat(zones.count) * Self.gutter) }
            Divider()
            ScrollViewReader { p in
                ScrollView {
                    HStack(alignment: .top, spacing: 0) {
                        ForEach(zones, id: \.identifier) { hours($0, days, rule) }
                        GeometryReader { g in grid(days, g.size.width / CGFloat(days.count), rule) }
                    }
                    .frame(height: 24 * Self.hour)
                    .background(alignment: .topLeading) {
                        VStack(spacing: 0) { ForEach(0..<48, id: \.self) { Color.clear.frame(width: 1, height: Self.hour / 2).id($0) } }
                    }
                }
                // A visible scroll bar would push the days out of line with their names.
                .scrollIndicators(.never)
                .onAppear { p.scrollTo(min(max(plan.working.lowerBound / 30 - 5, 0), 30), anchor: .top) }
            }
        }
    }
    private func name(_ d: Date) -> some View {
        let c = plan.calendar, today = c.isDateInToday(d), s = Date.FormatStyle(timeZone: plan.zone)
        return Button { plan.view = .day; plan.go(to: d) } label: {
            HStack(spacing: 5) {
                Text(d.formatted(s.weekday(.abbreviated))).foregroundStyle(Color.ink2)
                Text(d.formatted(s.day())).fontWeight(.semibold).padding(.horizontal, 6).padding(.vertical, 2)
                    .foregroundStyle(today ? Color(nsColor: Theme.mainText) : Color.ink).background(today ? Color(nsColor: Theme.main) : .clear, in: .capsule)
            }
            .font(.system(size: 13)).frame(maxWidth: .infinity).contentShape(.rect)
        }
        .buttonStyle(.plain).contextMenu { Button("New All-Day Event") { plan.writeAllDay(on: d) } }
        .accessibilityLabel("\(d.formatted(date: .complete, time: .omitted))\(today ? ", today" : "")")
    }
    private func long(_ days: [Date], _ left: CGFloat) -> some View {
        let rows = (plan.bars.map(\.row).max() ?? 0) + 1
        return ScrollView {
            GeometryReader { g in
                let w = (g.size.width - left) / CGFloat(days.count)
                ForEach(plan.bars.filter { $0.to < days.count }) { b in
                    Text(b.event.title).font(.system(size: 12, weight: .medium)).lineLimit(1).padding(.horizontal, 6)
                        .frame(width: max(8, w * CGFloat(b.to - b.from + 1) - 5), height: Self.bar - 3, alignment: .leading)
                        .modifier(look(b.event)).modifier(Pick(plan: plan, event: b.event, account: mail.look(b.event.account).name))
                        .offset(x: left + w * CGFloat(b.from) + 3, y: CGFloat(b.row) * Self.bar)
                }
            }
            .frame(height: CGFloat(rows) * Self.bar)
        }
        .frame(height: min(CGFloat(rows), 3.5) * Self.bar).padding(.bottom, 4)
    }
    private func hours(_ z: TimeZone, _ days: [Date], _ rule: DayRule) -> some View {
        ZStack(alignment: .topTrailing) {
            Color.clear
            if !rule.apart(z, days), let d = days.first {
                ForEach(1..<24, id: \.self) { h in
                    Text(rule.label(rule.moment(h * 60, in: d).date, z)).font(.system(size: 11)).foregroundStyle(Color.ink2).monospacedDigit()
                        .offset(y: CGFloat(h) * Self.hour - 7)
                }
            }
        }
        .padding(.trailing, 6).frame(width: Self.gutter).accessibilityHidden(true)
    }
    private func look(_ e: CalendarEvent) -> EventLook { EventLook(event: e, tint: mail.look(e.account).tint, chosen: plan.opened?.at == e.at) }
    private func y(_ m: Moment, _ d: Date, _ rule: DayRule) -> CGFloat { CGFloat(rule.minute(of: m, in: d)) / 60 * Self.hour }

    private func grid(_ days: [Date], _ w: CGFloat, _ rule: DayRule) -> some View {
        ZStack(alignment: .topLeading) {
            let free = days.map { plan.calendar.isDateInWeekend($0) }, work = plan.working
            // Plain rectangles. With a Canvas, macOS takes more than 200 MB for graphics each time the view appears, for about a second.
            ZStack(alignment: .topLeading) {
                Color.clear
                // Time outside working hours is a little darker.
                ForEach(days.indices, id: \.self) { i in
                    let a = CGFloat(work.lowerBound) / 60 * Self.hour, b = CGFloat(work.upperBound) / 60 * Self.hour
                    Color.off.frame(width: w, height: free[i] ? 24 * Self.hour : a).offset(x: CGFloat(i) * w)
                    if !free[i] { Color.off.frame(width: w, height: 24 * Self.hour - b).offset(x: CGFloat(i) * w, y: b) }
                }
                ForEach(0..<24, id: \.self) { h in Color.line.frame(height: 1).offset(y: CGFloat(h) * Self.hour) }
                ForEach(days.indices, id: \.self) { i in Color.line.frame(width: 1).offset(x: CGFloat(i) * w) }
            }
            .contentShape(.rect)
            .onTapGesture(count: 2, coordinateSpace: .local) { p in
                let i = min(max(Int(p.x / w), 0), days.count - 1)
                plan.write(on: days[i], minute: Int(p.y / Self.hour * 2) * 30)
            }
            .simultaneousGesture(TapGesture().onEnded { plan.choose(nil) })
            .gesture(DragGesture(minimumDistance: 5).onChanged { v in
                let i = min(max(Int(v.startLocation.x / w), 0), days.count - 1)
                let a = DayRule.snapped(v.startLocation.y / Self.hour * 60), b = DayRule.snapped(v.location.y / Self.hour * 60)
                drawn = (i, min(a, b), max(a, b))
            }.onEnded { _ in
                if let d = drawn, d.to > d.from, d.day < days.count { plan.write(on: days[d.day], minute: d.from, length: d.to - d.from) }
                drawn = nil
            })
            .accessibilityHidden(true)
            ForEach(plan.pieces) { p in if p.day < days.count { piece(p, days[p.day], w, rule) } }
            if let d = drawn, d.day < days.count {
                RoundedRectangle(cornerRadius: 5).fill(Color(nsColor: Theme.main).opacity(0.16)).strokeBorder(Color(nsColor: Theme.main), lineWidth: 2)
                    .frame(width: w - 4, height: max(2, CGFloat(d.to - d.from) / 60 * Self.hour)).offset(x: CGFloat(d.day) * w + 2, y: CGFloat(d.from) / 60 * Self.hour)
            }
            if let i = days.firstIndex(where: { plan.calendar.isDateInToday($0) }) {
                TimelineView(.everyMinute) { t in
                    Rectangle().fill(Color.ink).frame(width: w, height: 2).overlay(alignment: .leading) { Circle().fill(Color.ink).frame(width: 8).offset(x: -4) }
                        .offset(x: CGFloat(i) * w, y: y(Moment(t.date), days[i], rule) - 1)
                }
                .allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }
    private func piece(_ p: Planner.Piece, _ d: Date, _ w: CGFloat, _ rule: DayRule) -> some View {
        let e = p.event, top = y(e.starts, d, rule), high = max(15, y(e.ends, d, rule) - top - 1), one = (w - 6) / CGFloat(p.lanes)
        let g = drag.flatMap { $0.event.at == e.at ? $0 : nil }, by = CGFloat(g?.minutes ?? 0) / 60 * Self.hour
        return VStack(alignment: .leading, spacing: 1) {
            Text(e.title).font(.system(size: 12, weight: .semibold)).lineLimit(high > 50 ? 2 : 1)
            if let g, let f = Planner.moved(e.fields, days: g.days, minutes: g.minutes, endOnly: g.endOnly, plan.calendar), case .moment(let a, _) = f.start, case .moment(let b, _) = f.end {
                Text(plan.span(Block(start: a, end: b))).font(.system(size: 11)).lineLimit(1)
            } else if e.unsaved { Text("Not saved to \(mail.serviceName(e.account))").font(.system(size: 11)).lineLimit(1) } else if high > 32 {
                Text(one > 118 ? plan.span(e.time) : plan.clock(e.starts)).font(.system(size: 11)).lineLimit(1)
            }
            if high > 62, !e.fields.place.isEmpty, e.joinUrl == nil { Text(e.fields.place).font(.system(size: 11)).lineLimit(1) }
        }
        .padding(.horizontal, 6).padding(.vertical, high < 20 ? 0 : 3)
        .frame(width: max(8, one - 2), height: max(15, high + (g?.endOnly == true ? by : 0)), alignment: .topLeading).clipped()
        .modifier(look(e))
        .overlay(alignment: .bottom) { if e.canEdit, high > 24 { Color.clear.frame(height: 7).contentShape(.rect).pointerStyle(.frameResize(position: .bottom)).gesture(moving(e, p.day, w, endOnly: true)) } }
        .modifier(Pick(plan: plan, event: e, account: mail.look(e.account).name))
        .gesture(moving(e, p.day, w, endOnly: false), isEnabled: e.canEdit)
        .offset(x: CGFloat(p.day) * w + 3 + one * CGFloat(p.lane) + (g?.endOnly == false ? CGFloat(g!.days) * w : 0), y: top + (g?.endOnly == false ? by : 0))
        .zIndex(g == nil ? 0 : 1)
    }
    private func moving(_ e: CalendarEvent, _ day: Int, _ w: CGFloat, endOnly: Bool) -> some Gesture {
        DragGesture(minimumDistance: 5, coordinateSpace: .global).onChanged { v in
            let step = Double(DayRule.step), last = plan.days.count - 1
            let n = endOnly ? 0 : min(last - day, max(-day, Int((v.translation.width / w).rounded())))
            drag = Drag(event: e, day: day, endOnly: endOnly, days: plan.apart(day, n), minutes: Int((v.translation.height / Self.hour * 60 / step).rounded() * step))
        }.onEnded { _ in
            if let g = drag { plan.move(e, days: g.days, minutes: g.minutes, endOnly: endOnly) }
            drag = nil
        }
    }
}
/// Choosing with a click, editing with two.
private struct Pick: ViewModifier {
    let plan: Planner, event: CalendarEvent, account: String
    func body(content: Content) -> some View {
        content
            .onTapGesture(count: 2) { plan.choose(event); plan.edit(event) }
            .simultaneousGesture(TapGesture().onEnded { plan.choose(event) })
            .contextMenu {
                if event.canEdit { Button("Edit…") { plan.choose(event); plan.edit(event) }; Button("Delete…") { plan.delete(event) } }
                if let u = event.joinUrl.flatMap(URL.init), u.scheme == "https" { Button("Join") { NSWorkspace.shared.open(u) } }
            }
            .accessibilityElement(children: .ignore).accessibilityLabel(event.spoken(account)).accessibilityAddTraits(.isButton).accessibilityAction { plan.choose(event) }
    }
}

private struct MonthGrid: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    private static let row: CGFloat = 19

    var body: some View {
        // Asks for a month's days itself: while the view changes, this is drawn once more with the new view's days.
        let c = plan.calendar, days = Planner.days(of: .month, at: plan.day, c), month = c.component(.month, from: plan.day), rule = plan.rule
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(days.prefix(7), id: \.self) { Text($0.formatted(Date.FormatStyle(timeZone: plan.zone).weekday(.abbreviated))).font(.system(size: 12)).foregroundStyle(Color.ink2).frame(maxWidth: .infinity) }
            }
            .padding(.vertical, 7)
            Divider()
            GeometryReader { g in
                let w = g.size.width / 7, h = g.size.height / CGFloat(days.count / 7), fits = max(1, Int((h - 28) / Self.row))
                ZStack(alignment: .topLeading) {
                    ForEach(Array(days.enumerated()), id: \.element) { i, d in
                        cell(d, plan.events.filter { rule.holds($0.time, d) }, fits, c.component(.month, from: d) == month, times: w > 120)
                            .frame(width: w, height: h, alignment: .topLeading).overlay(alignment: .topLeading) { Color.line.frame(width: 1) }.overlay(alignment: .top) { Color.line.frame(height: 1) }
                            .offset(x: CGFloat(i % 7) * w, y: CGFloat(i / 7) * h)
                    }
                }
            }
        }
    }
    private func cell(_ d: Date, _ l: [CalendarEvent], _ fits: Int, _ inside: Bool, times: Bool) -> some View {
        let today = plan.calendar.isDateInToday(d), more = l.count > fits, sorted = l.sorted { ($0.isLong ? 0 : 1, $0.starts) < ($1.isLong ? 0 : 1, $1.starts) }
        return VStack(alignment: .leading, spacing: 1) {
            Button { plan.view = .day; plan.go(to: d) } label: {
                Text(d.formatted(Date.FormatStyle(timeZone: plan.zone).day())).font(.system(size: 12, weight: today ? .bold : .medium)).padding(.horizontal, 6).padding(.vertical, 2)
                    .foregroundStyle(today ? Color(nsColor: Theme.mainText) : inside ? Color.ink : Color.ink3).background(today ? Color(nsColor: Theme.main) : .clear, in: .capsule)
            }
            .buttonStyle(.plain).padding(.top, 3).accessibilityLabel("\(d.formatted(date: .complete, time: .omitted)), \(l.count) events")
            ForEach(sorted.prefix(more ? fits - 1 : fits), id: \.at) { e in
                HStack(spacing: 4) {
                    if times, !e.isLong { Text(plan.clock(e.starts)).font(.system(size: 11)).monospacedDigit() }
                    Text(e.title).font(.system(size: 11, weight: .medium))
                }
                .lineLimit(1).padding(.horizontal, 5).frame(maxWidth: .infinity, minHeight: Self.row - 2, maxHeight: Self.row - 2, alignment: .leading)
                .modifier(EventLook(event: e, tint: mail.look(e.account).tint, chosen: plan.opened?.at == e.at)).modifier(Pick(plan: plan, event: e, account: mail.look(e.account).name))
            }
            if more { Button("\(l.count - fits + 1) more") { plan.view = .day; plan.go(to: d) }.buttonStyle(.plain).font(.system(size: 11)).foregroundStyle(Color.ink2).padding(.leading, 5) }
        }
        .padding(.horizontal, 3).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading).clipped()
        .background(inside ? .clear : Color(nsColor: Theme.list)).contentShape(.rect).onTapGesture(count: 2) { plan.write(on: d, minute: 540, length: 60) }
    }
}

/// Everything about the chosen event.
private struct EventDetails: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    @State private var tells = true
    @State private var notes: CGFloat = 20

    var body: some View {
        if let e = plan.opened { ScrollView { event(e).padding(16) } } else if let u = plan.unsaved.first(where: { $0.id == plan.openedChange }) {
            VStack(alignment: .leading, spacing: 12) {
                Text(u.fields.title.isEmpty ? "No title" : u.fields.title).font(.system(size: 17, weight: .bold))
                Unsaved(change: u, plan: plan)
                Spacer()
            }
            .font(.system(size: 13)).padding(16).frame(maxWidth: .infinity, alignment: .leading)
        } else { ContentUnavailableView("No event selected", systemImage: "calendar") }
    }
    private func event(_ e: CalendarEvent) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(e.title).font(.system(size: 17, weight: .bold)).strikethrough(e.off).textSelection(.enabled)
            HStack(spacing: 7) { Dot(tint: mail.look(e.account).tint); Text(mail.accounts.first { $0.id == e.account }?.address ?? "").foregroundStyle(Color.ink2).lineLimit(1).truncationMode(.middle) }
            if e.calledOff { Label("Called off by the organizer", systemImage: "calendar.badge.minus").foregroundStyle(Color.needsText) }
            if let c = e.change, let u = plan.unsaved.first(where: { $0.id == c }), u.reason != nil || u.theirs != nil { Unsaved(change: u, plan: plan) } else if e.saved == .saving {
                Text("Saving to \(mail.serviceName(e.account))").font(.system(size: 12)).foregroundStyle(Color.ink2)
            }
            VStack(alignment: .leading, spacing: 5) {
                ForEach([plan.zone] + (e.firstDay == nil ? plan.others : []), id: \.identifier) { z in
                    VStack(alignment: .leading, spacing: 1) {
                        Text(plan.when(e, z))
                        if !plan.others.isEmpty, e.firstDay == nil { Text(Zones.city(z)).font(.system(size: 12)).foregroundStyle(Color.ink2) }
                    }
                }
                if e.repeats { Label(plan.repeats(e), systemImage: "repeat").font(.system(size: 12)).foregroundStyle(Color.ink2) }
            }
            if let u = e.joinUrl.flatMap(URL.init), u.scheme == "https" {
                Button { NSWorkspace.shared.open(u) } label: { Label("Join \(e.joinService ?? "Meeting")", systemImage: "video").frame(maxWidth: .infinity) }.buttonStyle(MainButton()).help(u.absoluteString)
            }
            if !e.fields.place.isEmpty, e.fields.place != e.joinUrl { Label(e.fields.place, systemImage: "mappin.and.ellipse").textSelection(.enabled) }
            if e.conflict { clashes(e) }
            if let w = e.warning { Label(w, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText) }
            if e.alsoElsewhere { Text("The same meeting is also on another of your calendars.").font(.system(size: 12)).foregroundStyle(Color.ink2) }
            if let a = e.myAnswer, !e.calledOff { answer(e, a) }
            if !e.fields.guests.isEmpty { guests(e) }
            if !e.notesHtml.isEmpty { NotesView(html: Pages.notes(e.notesHtml), height: $notes).frame(height: notes) }
            HStack {
                if e.canEdit { Button("Edit…") { plan.edit(e) }; Button("Delete…") { plan.delete(e) } }
                if let u = URL(string: e.webLink), u.scheme == "https" {
                    Button(mail.service(of: e.account) == .google ? "Open in Google" : mail.service(of: e.account) == .microsoft ? "Open in Outlook" : "Open in Browser", systemImage: "arrow.up.forward.square") { NSWorkspace.shared.open(u) }.labelStyle(.iconOnly).help(mail.service(of: e.account) == .google ? "Open in Google Calendar" : mail.service(of: e.account) == .microsoft ? "Open in Outlook on the web" : "Open in the browser")
                }
            }
        }
        .font(.system(size: 13)).frame(maxWidth: .infinity, alignment: .leading)
    }
    private func clashes(_ e: CalendarEvent) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Label("At the same time", systemImage: "exclamationmark.triangle").fontWeight(.semibold)
            ForEach(plan.conflicts, id: \.at) { o in Button("\(o.title), \(mail.look(o.account).name), \(plan.time(o))") { plan.choose(o) }.buttonStyle(.plain).multilineTextAlignment(.leading) }
        }
        .font(.system(size: 12)).foregroundStyle(Color.needsText).padding(10).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 8))
    }
    private func answer(_ e: CalendarEvent, _ a: InvitationAnswer) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(a == .waiting ? "Will you be there?" : "Your answer: \(a.words)").fontWeight(.semibold)
            HStack {
                ForEach([InvitationAnswer.accepted, .tentative, .declined], id: \.self) { k in
                    Button { plan.answer(e, k, tell: tells || !plan.canStayQuiet(e)) } label: { Label(k == .accepted ? "Yes" : k == .tentative ? "Maybe" : "No", systemImage: k == a ? "checkmark" : "").labelStyle(Ticked(on: k == a)).frame(maxWidth: .infinity) }
                }
            }
            // Where the service always tells, there is nothing to choose.
            if plan.canStayQuiet(e) { Toggle("Tell the organizer", isOn: $tells).font(.system(size: 12)) }
        }
    }
    private func guests(_ e: CalendarEvent) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(Words.count(Int64(e.fields.guests.count), "guest", "guests")).fontWeight(.semibold)
            ForEach(e.fields.guests.prefix(50), id: \.email) { g in
                HStack(alignment: .firstTextBaseline, spacing: 7) {
                    Image(systemName: g.answer == .accepted ? "checkmark.circle" : g.answer == .declined ? "xmark.circle" : "questionmark.circle").foregroundStyle(Color.ink2)
                    VStack(alignment: .leading, spacing: 0) {
                        Text(g.name.isEmpty ? g.email : g.name).lineLimit(1).truncationMode(.middle)
                        Text([g.answer.words, g.email.caseInsensitiveCompare(e.organizer) == .orderedSame ? "organizer" : g.optional ? "optional" : nil].compactMap { $0 }.joined(separator: ", ")).font(.system(size: 12)).foregroundStyle(Color.ink2)
                    }
                }
                .help(g.email).accessibilityElement(children: .combine)
            }
            if e.fields.guests.count > 50 { Text("and \(e.fields.guests.count - 50) more").foregroundStyle(Color.ink2) }
        }
    }
}
private struct Ticked: LabelStyle {
    let on: Bool
    func makeBody(configuration c: Configuration) -> some View { HStack(spacing: 4) { if on { Image(systemName: "checkmark") }; c.title } }
}
/// An event's notes, in the same kind of page that shows mail.
private struct NotesView: NSViewRepresentable {
    let html: String
    @Binding var height: CGFloat
    func makeNSView(context: Context) -> PageView { let v = PagePool.take(); v.growing = true; return v }
    func updateNSView(_ v: PageView, context: Context) {
        v.onHeight = { h in if abs(h - height) > 0.5 { height = max(h, 1) } }
        v.show(html) { _ in nil }
    }
    static func dismantleNSView(_ v: PageView, coordinator: ()) { PagePool.give(v) }
}

/// The calendar's part of the sidebar.
struct CalendarList: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    var body: some View {
        List {
            let failed = plan.unsaved.filter { $0.reason != nil || $0.theirs != nil }
            if !failed.isEmpty {
                Section("Not saved") {
                    ForEach(failed, id: \.id) { u in
                        row(u.fields.title.isEmpty ? "No title" : u.fields.title, "\(u.what), \(plan.when(u.fields))", mail.look(u.account).tint) { plan.choose(nil); plan.openedChange = u.id }.foregroundStyle(Color.needsText)
                    }
                }
            }
            if !plan.invitations.isEmpty {
                Section("Waiting for your reply") { ForEach(plan.invitations.prefix(20), id: \.at) { e in row(e.title, plan.when(e, plan.zone), mail.look(e.account).tint) { plan.find(e) } } }
            }
            ForEach(mail.accounts, id: \.id) { a in
                Section {
                    ForEach(plan.calendars.filter { $0.account == a.id }, id: \.listed) { c in
                        Toggle(c.name, isOn: Binding { c.shown } set: { plan.show(c, $0) }).toggleStyle(.checkbox).tint(Color(nsColor: mail.look(a.id).tint.dot)).lineLimit(1)
                    }
                } header: { HStack(spacing: 7) { Dot(tint: mail.look(a.id).tint); Text(mail.look(a.id).name) }.help(a.address) }
            }
        }
        .listStyle(.sidebar).scrollContentBackground(.hidden)
    }
    private func row(_ title: String, _ more: String, _ tint: Theme.Tint, _ run: @escaping () -> Void) -> some View {
        Button(action: run) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Dot(tint: tint)
                VStack(alignment: .leading, spacing: 1) { Text(title).fontWeight(.medium); Text(more).font(.system(size: 11)).foregroundStyle(Color.ink2) }.lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect)
        }
        .buttonStyle(.plain)
    }
}
