import Bridge
import SwiftUI

/// Writing a new event or changing one.
struct EventEditor: View {
    @Bindable var draft: EventDraft
    let plan: Planner
    @Environment(Mail.self) private var mail
    @FocusState private var onTitle: Bool

    var body: some View {
        #if os(macOS)
        VStack(spacing: 0) {
            form
            Divider()
            HStack {
                if nameless { Text("One of the guests has no address.").foregroundStyle(Color.needsText) }
                Spacer()
                Button("Cancel", role: .cancel) { plan.draft = nil }.keyboardShortcut(.cancelAction)
                Button(draft.event == nil ? "Add Event" : "Save", action: save).keyboardShortcut(.defaultAction)
            }
            .controlSize(.large).padding(12)
        }
        .frame(width: 520, height: 640)
        #else
        NavigationStack {
            form.navigationTitle(draft.event == nil ? "New event" : "Edit event").navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { plan.draft = nil } }
                    ToolbarItem(placement: .confirmationAction) { Button(draft.event == nil ? "Add" : "Save", action: save) }
                }
        }
        #endif
    }
    private var nameless: Bool { draft.guests.contains { !$0.address.contains("@") } }
    private func save() {
        // A guest still being typed counts too.
        Keyboard.leave()
        plan.save(draft)
    }
    private var form: some View {
        Form {
            Section {
                TextField("Title", text: $draft.title).font(.formTitle).focused($onTitle)
                if draft.event == nil {
                    Picker("Calendar", selection: $draft.calendar) {
                        ForEach(plan.calendars.filter(\.canEdit), id: \.id) { c in Text(c.main ? address(c.account) : "\(c.name), \(address(c.account))").tag(c.id) }
                    }
                } else { LabeledContent("Calendar", value: plan.calendar(draft.calendar).map { address($0.account) } ?? "") }
            }
            Section {
                Toggle("All day", isOn: Binding { draft.allDay } set: { draft.setAllDay($0) })
                DatePicker("Starts", selection: $draft.start, displayedComponents: draft.allDay ? .date : [.date, .hourAndMinute])
                DatePicker("Ends", selection: $draft.end, in: draft.start..., displayedComponents: draft.allDay ? .date : [.date, .hourAndMinute])
                if !draft.allDay {
                    LabeledContent("Time zone") {
                        ZoneButton { more in
                            ForEach([plan.zone] + plan.others, id: \.identifier) { z in Button(Zones.city(z)) { draft.setZone(z) } }
                            Divider()
                            Button("Other…") { more() }
                        } label: { Text("\(Zones.city(draft.zone)), \(Zones.name(draft.zone))") } choose: { draft.setZone($0) }
                        .fixedSize()
                    }
                }
                repeating
            }
            .environment(\.timeZone, draft.clock.timeZone).environment(\.calendar, draft.clock)
            Section {
                #if os(macOS)
                LabeledContent("Guests") { PeopleField(label: "Guests", people: $draft.guests, core: mail.core).frame(minHeight: 20) }
                #else
                PeopleField(label: "Guests", people: $draft.guests, core: mail.core) {}.listRowInsets(EdgeInsets())
                if nameless { Text("One of the guests has no address.").foregroundStyle(Color.needsText) }
                #endif
                TextField("Place", text: $draft.place)
                if !other { Toggle(online, isOn: $draft.online) }
            }
            Section {
                Picker("Show as", selection: $draft.availability) {
                    Text("Busy").tag(Availability.busy); Text("Free").tag(Availability.free)
                    if microsoft || ![.busy, .free].contains(draft.availability) { Text("Tentative").tag(Availability.tentative); Text("Away").tag(Availability.away); Text("Working elsewhere").tag(Availability.elsewhere) }
                }
                Picker("Reminder", selection: $draft.reminders) {
                    Text("As usual for this calendar").tag([Int64]?.none)
                    Text("None").tag([Int64]?.some([]))
                    ForEach(choices, id: \.self) { l in Text(l.map(Self.before).formatted(.list(type: .and))).tag([Int64]?.some(l)) }
                }
                Toggle("Private", isOn: $draft.isPrivate)
            }
            Section("Notes") { TextEditor(text: $draft.notes).font(.formText).frame(minHeight: 70).scrollContentBackground(.hidden).accessibilityLabel("Notes") }
        }
        .formStyle(.grouped).foregroundStyle(Color.ink)
        .onAppear { onTitle = draft.event == nil }
        .asking(plan)
        .alert("This event could not be saved", isPresented: Binding { mail.problem != nil } set: { if !$0 { mail.problem = nil } }) { Button("OK") {} } message: { Text(mail.problem ?? "") }
    }
    private func address(_ account: Int64) -> String { mail.accounts.first { $0.id == account }?.address ?? "" }
    private var microsoft: Bool { plan.calendar(draft.calendar).map { mail.service(of: $0.account) == .microsoft } ?? false }
    /// Its service has no online meetings to add.
    private var other: Bool { plan.calendar(draft.calendar).map { mail.service(of: $0.account) == .other } ?? false }
    private var online: String { microsoft ? "Teams meeting" : "Google Meet" }
    private var choices: [[Int64]] {
        let l: [[Int64]] = [[0], [5], [10], [15], [30], [60], [1440]]
        return draft.reminders.map { r in r.isEmpty || l.contains(r) ? l : l + [r] } ?? l
    }
    static func before(_ m: Int64) -> String {
        m == 0 ? "at the start" : "\(Duration.seconds(m * 60).formatted(.units(allowed: [.days, .hours, .minutes], width: .wide))) before"
    }

    @ViewBuilder private var repeating: some View {
        Picker("Repeats", selection: $draft.rule.every) {
            Text("Never").tag(RepeatRule.Every.never)
            Text("By day").tag(RepeatRule.Every.day); Text("By week").tag(RepeatRule.Every.week)
            Text("By month").tag(RepeatRule.Every.month); Text("By year").tag(RepeatRule.Every.year)
            if draft.rule.every == .other { Text("In its own way").tag(RepeatRule.Every.other) }
        }
        if ![.never, .other].contains(draft.rule.every) {
            Stepper(value: $draft.rule.interval, in: 1...99) { Text(draft.rule.words) }
            if draft.rule.every == .week {
                HStack(spacing: 5) {
                    let c = draft.clock, first = c.firstWeekday
                    ForEach((0..<7).map { (first - 1 + $0) % 7 + 1 }, id: \.self) { d in
                        let on = draft.rule.days.contains(d)
                        Button { if !on { draft.rule.days.insert(d) } else if draft.rule.days.count > 1 { draft.rule.days.remove(d) } } label: {
                            Text(c.shortWeekdaySymbols[d - 1]).frame(width: 34).padding(.vertical, 4)
                                .foregroundStyle(on ? Color(nsColor: Theme.mainText) : Color.ink).background(on ? Color(nsColor: Theme.main) : Color.line, in: .capsule).contentShape(.capsule)
                        }
                        .buttonStyle(.plain).accessibilityLabel(c.weekdaySymbols[d - 1]).accessibilityAddTraits(on ? .isSelected : [])
                    }
                }
            }
            Toggle("Ends on a day", isOn: Binding { draft.rule.until != nil } set: { on in
                draft.rule.until = on ? draft.clock.date(byAdding: .month, value: 3, to: draft.start) : nil
                draft.rule.count = nil
            })
            if let u = draft.rule.until { DatePicker("Last day", selection: Binding { u } set: { draft.rule.until = $0 }, in: draft.start..., displayedComponents: .date) }
        }
    }
}
