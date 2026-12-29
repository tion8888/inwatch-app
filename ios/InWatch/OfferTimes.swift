import Bridge
import SwiftUI

/// Tap the times you are free, beside your events. They go into the message as text.
struct OfferTimes: View {
    let writing: Writing
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var offering: Offering
    @State private var day: Date
    @State private var failed: String?

    init(writing: Writing) {
        self.writing = writing
        let o = Offering(schedule: Schedules.of(writing.mail.core))
        // On a weekend the working week shown is already the next one.
        let today = o.calendar.startOfDay(for: o.now.date), start = o.days.contains(today) ? today : o.days.first ?? today
        o.weekend = true
        _offering = State(initialValue: o)
        _day = State(initialValue: start)
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                week
                Divider()
                if let s = failed ?? offering.notice(mail) {
                    Label(s, systemImage: "exclamationmark.triangle").font(.footnote).foregroundStyle(Color.needsText)
                        .padding(.horizontal, 16).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs)
                }
                SlotDay(day: day, offering: offering)
                Divider()
                NavigationLink { Offers(offering: offering) { show($0) } } label: {
                    HStack {
                        Text(offering.times.isEmpty ? "Tap when you are free, or add a time" : "\(Words.count(Int64(offering.times.count), "time", "times")) offered").fontWeight(.semibold)
                        Spacer()
                        Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Color.ink3).accessibilityHidden(true)
                    }
                    .font(.subheadline).padding(.horizontal, 16).frame(minHeight: 52).contentShape(.rect)
                }
                .buttonStyle(.plain)
            }
            .foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
            .navigationTitle("Times to offer").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button(offering.replaces ? "Update" : "Insert", action: insert).disabled(offering.times.isEmpty) }
            }
        }
        .tint(Color.ink).interactiveDismissDisabled(!offering.times.isEmpty)
        .task(id: offering.range) { await offering.load() }
        .task { if let o = await writing.offered() { offering.resume(o); if let t = offering.times.first { show(t.start) } } }
        .onAppear { writing.offering = offering }
    }
    private var week: some View {
        let c = offering.calendar, today = c.startOfDay(for: offering.now.date)
        return HStack(spacing: 0) {
            Button("Previous Week", systemImage: "chevron.left") { step(-1) }.labelStyle(.iconOnly).frame(width: 32, height: 52).disabled(!offering.canGoBack)
            ForEach(offering.days, id: \.self) { d in
                let on = d == day, some = offering.times.contains { offering.rule.holds($0, d) }
                Button { day = d } label: {
                    VStack(spacing: 3) {
                        Text(d.formatted(.dateTime.weekday(.abbreviated))).font(.caption2).foregroundStyle(Color.ink2)
                        Text(d.formatted(.dateTime.day())).font(.callout.weight(on || d == today ? .bold : .regular))
                            .foregroundStyle(on ? Color(nsColor: Theme.mainText) : d < today ? Color.ink3 : Color.ink).frame(width: 32, height: 32)
                            .background(on ? Color(nsColor: Theme.main) : .clear, in: .circle)
                        Circle().fill(some ? Color.ink : .clear).frame(width: 5, height: 5)
                    }
                    .lineLimit(1).frame(maxWidth: .infinity, minHeight: 52).contentShape(.rect)
                }
                .buttonStyle(.plain).disabled(d < today)
                .accessibilityLabel(d.formatted(.dateTime.weekday(.wide).month(.wide).day()) + (some ? ", times offered" : "")).accessibilityAddTraits(on ? .isSelected : [])
            }
            Button("Next Week", systemImage: "chevron.right") { step(1) }.labelStyle(.iconOnly).frame(width: 32, height: 52)
        }
        .dynamicTypeSize(...DynamicTypeSize.accessibility1).padding(4)
    }
    private func step(_ n: Int) {
        offering.step(n)
        day = max(offering.calendar.date(byAdding: .day, value: 7 * n, to: day)!, offering.calendar.startOfDay(for: offering.now.date))
    }
    private func show(_ m: Moment) {
        offering.show(m)
        day = offering.calendar.startOfDay(for: m.date)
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

/// One day in half hours. Each is a button, and the events lie beneath.
private struct SlotDay: View {
    let day: Date
    let offering: Offering
    @Environment(Mail.self) private var mail
    private let half: CGFloat = 32, side: CGFloat = 60

    var body: some View {
        let rule = offering.rule, whole = offering.events.filter { $0.allDay && rule.holds($0.time, day) }
        VStack(spacing: 0) {
            ForEach(whole.indices, id: \.self) { i in
                let tint = mail.look(whole[i].account).tint
                Text("\(whole[i].title), all day").font(.footnote.weight(.medium)).lineLimit(1).foregroundStyle(Color(nsColor: tint.text)).padding(.horizontal, 8)
                    .frame(maxWidth: .infinity, minHeight: 28, alignment: .leading).background(Color(nsColor: tint.fill), in: .rect(cornerRadius: 6)).padding(.horizontal, 8).padding(.top, 4)
            }
            ScrollViewReader { p in
                ScrollView {
                    ZStack(alignment: .topLeading) {
                        events
                        VStack(spacing: 0) { ForEach(0..<48, id: \.self) { slot($0).id($0) } }
                        offered
                    }
                    .padding(.vertical, 8)
                }
                .onAppear { p.scrollTo(17, anchor: .top) }
            }
        }
    }
    private func y(_ m: Moment) -> CGFloat { CGFloat(offering.rule.minute(of: m, in: day)) / 30 * half }

    private var events: some View {
        let l = offering.events.filter { !$0.allDay && offering.rule.holds($0.time, day) }, lanes = DayRule.lanes(l.map(\.time))
        return GeometryReader { g in
            ForEach(l.indices, id: \.self) { i in
                let e = l[i], tint = mail.look(e.account).tint, w = (g.size.width - side - 8) / CGFloat(lanes[i].of), tall = max(y(e.time.end) - y(e.time.start) - 2, 14)
                Text(e.title).font(.caption.weight(.medium)).lineLimit(tall > 34 ? 2 : 1).strikethrough(e.off).foregroundStyle(Color(nsColor: tint.text))
                    .padding(.horizontal, 6).padding(.vertical, 1).frame(width: w - 2, height: tall, alignment: .topLeading)
                    .background(Color(nsColor: tint.fill).opacity(e.takesTime && !e.tentative ? 1 : 0.35), in: .rect(cornerRadius: 5))
                    .overlay { if e.tentative { RoundedRectangle(cornerRadius: 5).strokeBorder(Color(nsColor: tint.dot), style: StrokeStyle(lineWidth: 1, dash: [4, 3])) } }
                    .offset(x: side + w * CGFloat(lanes[i].lane), y: y(e.time.start) + 1)
            }
        }
        .allowsHitTesting(false).accessibilityHidden(true)
    }
    private var offered: some View {
        GeometryReader { g in
            ForEach(offering.times.filter { offering.rule.holds($0, day) }, id: \.self) { b in
                RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: Theme.main).opacity(0.16)).strokeBorder(Color(nsColor: Theme.main), lineWidth: 2)
                    .overlay(alignment: .bottomTrailing) {
                        Text(Words.span(b)).font(.caption.weight(.semibold)).lineLimit(1).foregroundStyle(Color(nsColor: Theme.mainText)).padding(.horizontal, 6).padding(.vertical, 1)
                            .background(Color(nsColor: Theme.main), in: .rect(cornerRadius: 5)).padding(5)
                    }
                    .frame(width: g.size.width - side - 6, height: max(y(b.end) - y(b.start) - 1, 24)).offset(x: side - 1, y: y(b.start))
            }
        }
        .allowsHitTesting(false).accessibilityHidden(true)
    }
    private func slot(_ i: Int) -> some View {
        let rule = offering.rule, a = rule.moment(i * 30, in: day), b = rule.moment(i * 30 + 30, in: day)
        // What is over cannot be offered.
        let start = max(a, DayRule.soonest(offering.now)), gone = start >= b
        let part = Block(start: start, end: gone ? start : b), on = !gone && offering.times.contains { $0.start < b && start < $0.end }
        let busy = gone ? [] : offering.clashes(part).map(\.title)
        return Button {
            if on {
                // The rest of a longer time stays.
                let rest = offering.times.flatMap { t in t.start < b && start < t.end ? [Block(start: t.start, end: a), Block(start: b, end: t.end)].filter { $0.start < $0.end } : [t] }
                offering.times = tidyTimes(times: rest, now: offering.now)
            } else { offering.times = tidyTimes(times: offering.times + [part], now: offering.now) }
        } label: {
            HStack(alignment: .top, spacing: 6) {
                Text(i % 2 == 0 ? rule.label(a.date, offering.calendar.timeZone) : "").font(.caption2).foregroundStyle(Color.ink2).lineLimit(1).minimumScaleFactor(0.7)
                    .frame(width: side - 10, alignment: .trailing).offset(y: -7)
                Rectangle().fill(Color.line.opacity(i % 2 == 0 ? 1 : 0.5)).frame(height: 1)
            }
            .frame(height: half, alignment: .top).background(gone ? Color.off : .clear).contentShape(.rect)
        }
        .buttonStyle(.plain).disabled(gone)
        .accessibilityLabel(([gone ? rule.label(a.date, offering.calendar.timeZone) : Words.span(part)] + (busy.isEmpty ? [] : ["busy with \(busy.formatted(.list(type: .and)))"]) + (on ? ["offered"] : [])).joined(separator: ", "))
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// What is offered so far, the time zones, and how it will read.
private struct Offers: View {
    @Bindable var offering: Offering
    let show: (Moment) -> Void
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var start = Date.now
    @State private var minutes = 60

    var body: some View {
        ThemedList {
            Section("Times") {
                ForEach(offering.times, id: \.self) { b in
                    Button { show(b.start); dismiss() } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(b.start.date.formatted(.dateTime.weekday(.wide).month(.wide).day())).fontWeight(.medium)
                            Text(Words.span(b)).foregroundStyle(Color.ink2)
                            let l = offering.clashes(b)
                            ForEach(l.indices, id: \.self) { i in
                                Label("\(l[i].title), \(l[i].allDay ? "all day" : Words.span(l[i].time)) (\(mail.look(l[i].account).name))", systemImage: "exclamationmark.triangle").font(.footnote).foregroundStyle(Color.needsText)
                            }
                        }
                        .foregroundStyle(Color.ink)
                    }
                }
                .onDelete { offering.times.remove(atOffsets: $0) }
                if offering.times.isEmpty { Text("Nothing offered yet").foregroundStyle(Color.ink2) }
            }
            Section("Add a time") {
                DatePicker("Starts", selection: $start, in: offering.now.date...)
                Picker("Lasts", selection: $minutes) {
                    ForEach([15, 30, 45, 60, 90, 120, 180, 240], id: \.self) { Text(Duration.seconds($0 * 60).formatted(.units(allowed: [.hours, .minutes], width: .wide))).tag($0) }
                }
                Button("Add Time") {
                    let s = Moment(start) / 60_000 * 60_000
                    offering.times = tidyTimes(times: offering.times + [Block(start: s, end: s + Moment(minutes) * 60_000)], now: offering.now)
                }
            }
            Section("Time zones") {
                zone("Write times in", offering.main) { if let z = $0 { offering.main = z } }
                zone("Also show", offering.other, none: true) { offering.other = $0 }
            }
            if let o = try? offering.offer(), !offering.times.isEmpty { Section("In your message") { Text(o.text).textSelection(.enabled) } }
        }
        .font(.subheadline).navigationTitle("Offered").navigationBarTitleDisplayMode(.inline)
        .onAppear { start = max(DayRule.soonest(offering.now).date, offering.times.last?.end.date ?? .distantPast) }
    }
    private func zone(_ title: String, _ now: TimeZone?, none: Bool = false, _ choose: @escaping (TimeZone?) -> Void) -> some View {
        let own = offering.calendar.timeZone
        return LabeledContent(title) {
            ZoneButton { more in
                if none { Button("No other time zone") { choose(nil) } }
                Button("\(Zones.name(own)) (yours)") { choose(own) }
                ForEach(offering.recents(mail).filter { $0.identifier != own.identifier }, id: \.identifier) { z in Button("\(Zones.city(z)), \(Zones.name(z))") { choose(z) } }
                Divider()
                Button("Other…") { more() }
            } label: { Text(now.map { "\(Zones.name($0)), \(Zones.city($0))" } ?? "None") } choose: { choose($0) }
        }
    }
}
