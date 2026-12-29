import Bridge
import SwiftUI

/// The calendars of every account. The days lie as in Outlook: held upright, a list, one day, three days or a month,
/// and held sideways a whole week.
struct CalendarScreen: View {
    @Bindable var plan: Planner
    @Environment(Mail.self) private var mail
    @Environment(\.verticalSizeClass) private var height
    @State private var choosing = false
    @State private var needing = false
    /// How often a day was asked for, also the one already chosen.
    @State private var asked = 0
    /// Each way of holding the phone keeps its own view.
    @State private var upright: Spread?
    @State private var sideways: Spread?
    @State private var hours = HourPlace()

    private var wide: Bool { height == .compact }
    private var spread: Spread {
        wide ? sideways ?? mail.setting("calendar.sideways").flatMap(Spread.init) ?? .week
            : upright ?? mail.setting("calendar.upright").flatMap(Spread.init) ?? .before(mail.setting("calendar.view"))
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                if !wide, spread != .month { WeekStrip(plan: plan) { asked += 1 } }
                if spread == .agenda || !plan.failed.isEmpty { NeedsBar(plan: plan) { needing = true } }
                switch spread {
                case .month: MonthPages(plan: plan) { choose(.day); plan.go(to: $0) }
                case .agenda: AgendaList(plan: plan, mail: mail, asked: asked).ignoresSafeArea(edges: .bottom)
                default: HourPages(plan: plan, spread: spread, wide: wide, asked: asked, place: hours).id(spread)
                }
            }
            .overlay(alignment: .bottom) { if !wide { floating } }
            .foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
            .navigationTitle(plan.monthName).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { Button("Mail", systemImage: "envelope") { mail.screen = .mail } }
                ToolbarItem(placement: .topBarLeading) { Text(plan.monthName).font(.title2.bold()).lineLimit(1).fixedSize().dynamicTypeSize(...DynamicTypeSize.xxLarge).accessibilityHidden(true) }.sharedBackgroundVisibility(.hidden)
                // The name stands beside the button instead of in the middle.
                ToolbarItem(placement: .principal) { Color.clear.frame(width: 1, height: 1) }
                // Sideways there is no room to float over the hours.
                if wide {
                    ToolbarItem(placement: .topBarTrailing) { Button("Today") { today() } }
                    ToolbarSpacer(.fixed, placement: .topBarTrailing)
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Picker("View", selection: Binding { spread } set: { choose($0) }) { ForEach(Spread.offered(wide: wide), id: \.self) { Label($0.words, systemImage: $0.icon).tag($0) } }
                    } label: { Label("View: \(spread.words)", systemImage: spread.icon) }
                }
                ToolbarItem(placement: .topBarTrailing) { Button("Calendars", systemImage: "checklist") { choosing = true } }
                if wide {
                    ToolbarSpacer(.fixed, placement: .topBarTrailing)
                    ToolbarItem(placement: .topBarTrailing) { Button("New Event", systemImage: "calendar.badge.plus") { write() } }
                }
            }
            .navigationDestination(isPresented: Binding { plan.opened != nil || plan.openedChange != nil } set: { if !$0 { plan.choose(nil) } }) { EventDetails(plan: plan) }
        }
        .onChange(of: spread, initial: true) { plan.span = spread.span }
        .sheet(isPresented: $choosing) { CalendarChoice(plan: plan) }
        .sheet(isPresented: $needing) { NeedsList(plan: plan) }
        .sheet(item: $plan.draft) { EventEditor(draft: $0, plan: plan).environment(mail) }
        .modifier(Questions(plan: plan, on: plan.draft == nil))
    }
    private func choose(_ s: Spread) {
        if wide { sideways = s } else { upright = s }
        mail.set(wide ? "calendar.sideways" : "calendar.upright", s.rawValue)
    }
    /// In a week, today or its first day. The chosen day may be a weekend that is not shown.
    private func write() { plan.write(on: spread == .week || spread == .workWeek ? nil : plan.day) }
    private func today() { plan.today(); asked += 1 }
    private var floating: some View {
        HStack {
            Button("Today") { today() }.font(.subheadline.weight(.semibold)).buttonStyle(.glass).controlSize(.large)
            Spacer()
            Button { write() } label: { Label("New Event", systemImage: "calendar.badge.plus").labelStyle(.iconOnly).font(.title3).frame(width: 32, height: 36) }
                .buttonStyle(.glassProminent).buttonBorderShape(.roundedRectangle(radius: 16)).tint(Color(nsColor: Theme.main)).foregroundStyle(Color(nsColor: Theme.mainText))
        }
        .dynamicTypeSize(...DynamicTypeSize.accessibility1).padding(.horizontal, 16).padding(.bottom, 4)
    }
}

/// How many days are side by side, or how else they lie.
enum Spread: String {
    case agenda, day, threeDays, workWeek, week, month
    static func offered(wide: Bool) -> [Spread] { wide ? [.agenda, .day, .threeDays, .week, .workWeek, .month] : [.agenda, .day, .threeDays, .month] }
    /// What stands for the view chosen in an older version.
    static func before(_ s: String?) -> Spread { s == "month" ? .month : s == "day" ? .day : s == "week" ? .agenda : .threeDays }
    var words: String { switch self { case .agenda: "Agenda"; case .day: "Day"; case .threeDays: "3-Day"; case .workWeek: "Work Week"; case .week: "Week"; case .month: "Month" } }
    var icon: String {
        switch self {
        case .agenda: "list.bullet.rectangle.portrait"
        case .day: "rectangle.portrait"
        case .threeDays: "rectangle.split.3x1"
        case .workWeek: "briefcase"
        case .week: "calendar"
        case .month: "square.grid.3x3"
        }
    }
    var span: Planner.Span { switch self { case .agenda, .day: .days(1); case .threeDays: .days(3); case .workWeek: .workWeek; case .week: .week; case .month: .month } }
}

extension Planner {
    fileprivate var failed: [UnsavedEvent] { unsaved.filter { $0.reason != nil || $0.theirs != nil } }
    /// "February", and the year when it is another one.
    var monthName: String {
        // For a week, the month that most of it is in.
        let s = Date.FormatStyle(timeZone: zone).month(.wide), day = span == .week || span == .workWeek ? days[days.count / 2] : day
        return day.formatted(calendar.isDate(day, equalTo: .now, toGranularity: .year) ? s : s.year())
    }
    func spoken(_ d: Date) -> String { d.formatted(Date.FormatStyle(timeZone: zone).weekday(.wide).month(.wide).day()) + (calendar.isDateInToday(d) ? ", today" : "") }
    /// The events of one day, those of the whole day first.
    func on(_ d: Date) -> [CalendarEvent] {
        guard let l = laid, let i = l.days.firstIndex(of: d) else { return [] }
        return l.bars.filter { $0.from <= i && i <= $0.to }.map(\.event) + (l.short[d] ?? []).map(\.event).sorted { $0.starts < $1.starts }
    }
}

/// One line for what waits for the person. A tap lists it.
private struct NeedsBar: View {
    let plan: Planner
    let open: () -> Void
    var body: some View {
        let failed = plan.failed.count, asks = plan.invitations.count
        if failed + asks > 0 {
            Button(action: open) {
                HStack {
                    Text([failed > 0 ? "\(failed) not saved" : nil, asks > 0 ? Words.count(Int64(asks), "invitation", "invitations") + " to answer" : nil].compactMap { $0 }.joined(separator: ", ")).fontWeight(.medium)
                    Spacer()
                    Image(systemName: "chevron.right").fontWeight(.semibold).accessibilityHidden(true)
                }
                .font(.footnote).foregroundStyle(Color.needsText).padding(.horizontal, 16).frame(minHeight: 40).background(Color.needs).contentShape(.rect)
            }
            .buttonStyle(.plain)
        }
    }
}
private struct NeedsList: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            ThemedList {
                if !plan.failed.isEmpty {
                    Section("Not saved") {
                        ForEach(plan.failed, id: \.id) { u in
                            Button { plan.choose(nil); plan.openedChange = u.id; dismiss() } label: { line(u.fields.title.isEmpty ? "No title" : u.fields.title, "\(u.what), \(plan.when(u.fields))", mail.look(u.account).tint) }.foregroundStyle(Color.needsText)
                        }
                    }
                }
                if !plan.invitations.isEmpty {
                    Section("Waiting for your answer") {
                        ForEach(plan.invitations, id: \.at) { e in Button { plan.find(e); dismiss() } label: { line(e.title, plan.when(e, plan.zone), mail.look(e.account).tint) } }
                    }
                }
            }
            .navigationTitle("Needs you").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
        .foregroundStyle(Color.ink)
    }
    private func line(_ title: String, _ more: String, _ tint: Theme.Tint) -> some View {
        HStack {
            Dot(tint: tint)
            VStack(alignment: .leading, spacing: 2) { Text(title).font(.subheadline.weight(.medium)); Text(more).font(.footnote).foregroundStyle(Color.ink2) }
        }
        .frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect)
    }
}

/// Which calendars are shown.
private struct CalendarChoice: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            ThemedList {
                ForEach(mail.accounts, id: \.id) { a in
                    let state = plan.states.first { $0.account == a.id }
                    Section {
                        ForEach(plan.calendars.filter { $0.account == a.id }, id: \.id) { c in Toggle(c.name, isOn: Binding { c.shown } set: { plan.show(c, $0) }) }
                        if let p = state?.problem { Text(p).font(.footnote).foregroundStyle(Color.needsText) } else if mail.mailOnly.contains(a.id) { Text("Added without calendars").foregroundStyle(Color.ink2) } else if state?.incomplete == true { Text("Still being read").foregroundStyle(Color.ink2) }
                    } header: { HStack { Dot(tint: mail.look(a.id).tint); Text(a.address) }.textCase(nil) }
                }
            }
            .navigationTitle("Calendars").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
        .foregroundStyle(Color.ink).problems()
    }
}

/// Everything about one event, and answering its invitation.
private struct EventDetails: View {
    let plan: Planner
    @Environment(Mail.self) private var mail
    /// Stays on screen while the way back is shown.
    @State private var last: CalendarEvent?
    @State private var tells = true
    @Environment(\.dynamicTypeSize) private var size
    @State private var notes: CGFloat = 20

    var body: some View {
        ScrollView {
            if let u = plan.unsaved.first(where: { $0.id == plan.openedChange }) {
                VStack(alignment: .leading, spacing: 12) {
                    Text(u.fields.title.isEmpty ? "No title" : u.fields.title).font(.title3.bold())
                    Unsaved(change: u, plan: plan).buttonStyle(.bordered)
                }
                .padding(16)
            } else if let e = plan.opened ?? last { event(e).padding(16) }
        }
        .foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
        // Not among the details, which would move under the finger.
        .navigationTitle(plan.opened.map { $0.saved == .saving ? "Saving to \(mail.serviceName($0.account))" : "" } ?? "").navigationBarTitleDisplayMode(.inline)
        .onChange(of: plan.opened, initial: true) { if let e = plan.opened { last = e } }
        .toolbar {
            if let e = plan.opened, e.canEdit {
                ToolbarItem(placement: .topBarTrailing) { Button("Delete", systemImage: "trash") { plan.delete(e) } }
                ToolbarItem(placement: .topBarTrailing) { Button("Edit") { plan.edit(e) } }
            }
        }
    }
    private func event(_ e: CalendarEvent) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(e.title).font(.title3.bold()).strikethrough(e.off).textSelection(.enabled)
            HStack { Dot(tint: mail.look(e.account).tint); Text(mail.accounts.first { $0.id == e.account }?.address ?? "").foregroundStyle(Color.ink2) }
            if e.calledOff { Label("Called off by the organizer", systemImage: "calendar.badge.minus").foregroundStyle(Color.needsText) }
            if let c = e.change, let u = plan.unsaved.first(where: { $0.id == c }), u.reason != nil || u.theirs != nil { Unsaved(change: u, plan: plan).buttonStyle(.bordered) }
            VStack(alignment: .leading, spacing: 4) {
                Text(plan.when(e, plan.zone)).fontWeight(.medium)
                if e.repeats { Label(plan.repeats(e), systemImage: "repeat").font(.footnote).foregroundStyle(Color.ink2) }
            }
            if let u = e.joinUrl.flatMap(URL.init), u.scheme == "https" {
                Button { Links.open(u) } label: { Label("Join \(e.joinService ?? "Meeting")", systemImage: "video").frame(maxWidth: .infinity) }.prominent().controlSize(.large)
            }
            if !e.fields.place.isEmpty, e.fields.place != e.joinUrl { Label(e.fields.place, systemImage: "mappin.and.ellipse").textSelection(.enabled) }
            if e.conflict { clashes }
            if let w = e.warning { Label(w, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText) }
            if e.alsoElsewhere { Text("The same meeting is also on another of your calendars.").font(.footnote).foregroundStyle(Color.ink2) }
            if let a = e.myAnswer, !e.calledOff { answer(e, a) }
            if !e.fields.guests.isEmpty { guests(e) }
            if !e.notesHtml.isEmpty { TextPage(page: Pages.notes(e.notesHtml), name: "Notes", height: $notes) { _ in nil }.frame(height: notes) }
            if let u = URL(string: e.webLink), u.scheme == "https" { Button("Open in the Browser", systemImage: "arrow.up.forward.square") { Links.open(u) } }
        }
        .font(.subheadline).frame(maxWidth: .infinity, alignment: .leading)
    }
    private var clashes: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("At the same time", systemImage: "exclamationmark.triangle").fontWeight(.semibold)
            ForEach(plan.conflicts, id: \.at) { o in Button { plan.choose(o) } label: { Text("\(o.title), \(mail.look(o.account).name), \(plan.time(o))").multilineTextAlignment(.leading).frame(maxWidth: .infinity, minHeight: 36, alignment: .leading).contentShape(.rect) }.buttonStyle(.plain) }
        }
        .font(.footnote).foregroundStyle(Color.needsText).padding(12).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 10))
    }
    private func answer(_ e: CalendarEvent, _ a: InvitationAnswer) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(a == .waiting ? "Will you be there?" : "Your answer: \(a.words)").fontWeight(.semibold)
            (size.isAccessibilitySize ? AnyLayout(VStackLayout()) : AnyLayout(HStackLayout())) {
                ForEach([(InvitationAnswer.accepted, "Yes"), (.tentative, "Maybe"), (.declined, "No")], id: \.1) { k, name in
                    Button { plan.answer(e, k, tell: tells || !plan.canStayQuiet(e)) } label: {
                        HStack(spacing: 4) { if k == a { Image(systemName: "checkmark") }; Text(name) }.frame(maxWidth: .infinity)
                    }
                    .accessibilityAddTraits(k == a ? .isSelected : [])
                }
            }
            .buttonStyle(.bordered).controlSize(.large)
            // Where the service always tells, there is nothing to choose.
            if plan.canStayQuiet(e) { Toggle("Tell the organizer", isOn: $tells) }
        }
    }
    private func guests(_ e: CalendarEvent) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(Words.count(Int64(e.fields.guests.count), "guest", "guests")).fontWeight(.semibold)
            ForEach(e.fields.guests.prefix(50), id: \.email) { g in
                HStack(alignment: .firstTextBaseline) {
                    Image(systemName: g.answer == .accepted ? "checkmark.circle" : g.answer == .declined ? "xmark.circle" : "questionmark.circle").foregroundStyle(Color.ink2)
                    VStack(alignment: .leading) {
                        Text(g.name.isEmpty ? g.email : g.name).lineLimit(1).truncationMode(.middle)
                        Text([g.answer.words, g.email.caseInsensitiveCompare(e.organizer) == .orderedSame ? "organizer" : g.optional ? "optional" : nil].compactMap { $0 }.joined(separator: ", ")).font(.footnote).foregroundStyle(Color.ink2)
                    }
                }
                .accessibilityElement(children: .combine)
            }
            if e.fields.guests.count > 50 { Text("and \(e.fields.guests.count - 50) more").foregroundStyle(Color.ink2) }
        }
    }
}
