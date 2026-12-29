import Bridge
import ServiceManagement
import SwiftUI

struct SettingsWindow: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        TabView {
            Tab("General", systemImage: "gearshape") { GeneralSettings() }
            Tab("Writing", systemImage: "square.and.pencil") { writing }
            Tab("Calendar", systemImage: "calendar") { CalendarSettings(plan: mail.planner) }
            Tab("Rules", systemImage: "line.3.horizontal.decrease.circle") { RuleList() }
            Tab("Reading", systemImage: "envelope") { reading }
            ForEach(mail.accounts, id: \.id) { a in
                Tab(mail.look(a.id).name, systemImage: "person.crop.circle") { AccountSettings(account: a) }
            }
        }
        .frame(width: 560)
    }
    private var writing: some View {
        Form {
            Picker("Address for new messages", selection: Binding { mail.newFrom } set: { if let s = $0 { mail.setNewFrom(s) } }) {
                ForEach(mail.senders, id: \.self) { Text($0.address).tag(Optional($0)) }
            }
            Picker("Time to undo sending", selection: Binding { mail.undoSeconds } set: { mail.set("undo.seconds", String($0)) }) {
                Text("Off").tag(0)
                ForEach([5, 10, 20, 30], id: \.self) { Text("\($0) seconds").tag($0) }
            }
            Picker("The Reply button under a message", selection: Binding { mail.repliesToAll } set: { mail.set("reply.all", $0 ? "yes" : "no") }) {
                Text("Replies to the sender").tag(false)
                Text("Replies to everyone").tag(true)
            }
            Toggle("Warn me when I mention an attachment and there is none", isOn: Binding { mail.warnsOfFile } set: { mail.set("attachment.warn", $0 ? "yes" : "no") })
        }
        .formStyle(.grouped).themed(\.reading).frame(height: 250)
    }
    private var reading: some View {
        Form {
            Toggle("Compact message list", isOn: Binding { mail.compactList } set: { mail.set("list.compact", $0 ? "yes" : "no") })
            Menu("Voice for reading aloud") { VoiceItems() }
        }
        .formStyle(.grouped).themed(\.reading).frame(height: 160)
    }
}

private struct GeneralSettings: View {
    @Environment(Mail.self) private var mail
    @State private var atLogin = SMAppService.mainApp.status == .enabled
    @State private var isDefault = Self.opensMail
    private static var opensMail: Bool { NSWorkspace.shared.urlForApplication(toOpen: URL(string: "mailto:a@example.com")!)?.standardizedFileURL == Bundle.main.bundleURL.standardizedFileURL }

    var body: some View {
        Form {
            Section {
                Toggle("Open InWatch at login", isOn: Binding { atLogin } set: { on in
                    mail.attempt { if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() } }
                    atLogin = SMAppService.mainApp.status == .enabled
                })
            } footer: { Text("Mail comes in and scheduled messages go out only while InWatch is open.").foregroundStyle(Color.ink2) }
            LabeledContent("Default mail app") {
                if isDefault { Text("InWatch").foregroundStyle(Color.ink2) } else {
                    // macOS asks the person itself.
                    Button("Use InWatch") {
                        Task {
                            do { try await NSWorkspace.shared.setDefaultApplication(at: Bundle.main.bundleURL, toOpenURLsWithScheme: "mailto") } catch { mail.problem = error.words }
                            isDefault = Self.opensMail
                        }
                    }
                }
            }
            ThemePicker()
            Toggle("Show the number of unread messages in the Dock", isOn: Binding { mail.dockCount } set: { mail.set("dock.count", $0 ? "yes" : "no"); mail.notifier.look() })
            Section {
                ForEach(mail.accounts, id: \.id) { a in
                    Picker("Notify me for \(mail.look(a.id).name)", selection: Binding { mail.notifies(a.id) } set: { mail.set("account.\(a.id).notify", $0.rawValue) }) {
                        ForEach(Notifier.Choice.allCases, id: \.self) { Text($0.words).tag($0) }
                    }
                }
                Toggle("Remind me of events", isOn: Binding { mail.reminds } set: { mail.set("notify.events", $0 ? "yes" : "no") })
                Toggle("Show the start of the message", isOn: Binding { mail.notifiesText } set: { mail.set("notify.text", $0 ? "yes" : "no") })
            } header: { Text("Notifications") } footer: { Text("A message that could not be sent always shows a notification.").foregroundStyle(Color.ink2) }
        }
        .formStyle(.grouped).themed(\.reading).frame(height: 520)
    }
}

private struct CalendarSettings: View {
    let plan: Planner
    @Environment(Mail.self) private var mail

    var body: some View {
        Form {
            Picker("Calendar for new events", selection: Binding { plan.newIn } set: { mail.set("calendar.default", $0.map(String.init) ?? "") }) {
                Text("The one I used last").tag(Int64?.none)
                ForEach(plan.calendars.filter(\.canEdit), id: \.id) { c in Text("\(c.name), \(mail.look(c.account).name)").tag(Optional(c.id)) }
            }
            Section {
                Picker("Working hours start", selection: Binding { plan.working.lowerBound } set: { plan.setWorking(from: $0, to: plan.working.upperBound) }) { times(0..<plan.working.upperBound) }
                Picker("Working hours end", selection: Binding { plan.working.upperBound } set: { plan.setWorking(from: plan.working.lowerBound, to: $0) }) { times(plan.working.lowerBound + 30..<1441) }
                Picker("First day of the week", selection: Binding { plan.firstDay } set: { plan.setFirstDay($0) }) {
                    Text("As on this Mac").tag(Int?.none)
                    ForEach([7, 1, 2], id: \.self) { d in Text(Calendar.current.standaloneWeekdaySymbols[d - 1]).tag(Optional(d)) }
                }
            }
            Section("Time zones") {
                Toggle("Follow this Mac when I travel", isOn: Binding { plan.followsMac } set: { plan.setZone($0 ? nil : plan.zone) })
                LabeledContent("Main time zone") { ZoneChoice(title: words(plan.zone)) { plan.setZone($0) } }
                ForEach(plan.others, id: \.identifier) { z in
                    LabeledContent("Also show") { HStack { Text(words(z)); Button("Remove") { plan.toggle(z) } } }
                }
                if plan.others.count < 2 {
                    ZoneChoice(title: "Add a Time Zone…") { z in
                        if z.identifier != plan.zone.identifier, !plan.others.contains(where: { $0.identifier == z.identifier }) { plan.toggle(z) }
                    }
                }
            }
        }
        .formStyle(.grouped).themed(\.reading).frame(height: 460)
    }
    private func words(_ z: TimeZone) -> String { "\(Zones.city(z)), \(Zones.name(z))" }
    private func times(_ r: Range<Int>) -> some View {
        // Any day without a clock change will do. Midnight at the end of the day reads like the one at its start.
        let c = Calendar(identifier: .gregorian), d = c.date(from: DateComponents(year: 2026, month: 1, day: 15))!
        return ForEach(Array(stride(from: (r.lowerBound + 29) / 30 * 30, to: r.upperBound, by: 30)), id: \.self) { m in
            Text(d.addingTimeInterval(Double(m) * 60).formatted(date: .omitted, time: .shortened)).tag(m)
        }
    }
}

private struct AccountSettings: View {
    let account: Account
    @Environment(Mail.self) private var mail
    @State private var name = ""
    @State private var removing = false

    var body: some View {
        Form {
            Section {
                TextField("Name", text: $name).onChange(of: name) { if !name.isEmpty { var l = mail.look(account.id); l.name = name; mail.setLook(l, for: account.id) } }
                Picker("Color", selection: Binding { mail.look(account.id).color % Theme.tints.count } set: { c in var l = mail.look(account.id); l.color = c; mail.setLook(l, for: account.id) }) {
                    ForEach(Theme.tints.indices, id: \.self) { i in Text(Theme.tints[i].name).tag(i) }
                }
            } header: { Text(account.address) }
            ForEach(mail.senders.filter { $0.account == account.id }, id: \.address) { s in
                Section("Signature for \(s.address)") { SignatureEditor(sender: s) }
            }
            Section { Button("Remove Account…", role: .destructive) { removing = true } }
        }
        .formStyle(.grouped).themed(\.reading).frame(height: 520)
        .sheet(isPresented: $removing) { RemoveAccount(account: account) }
        .onAppear { name = mail.look(account.id).name }
    }
}

extension Mail {
    func showTheme() {
        // What was chosen under "Appearance", before the themes were these three.
        let old = setting("appearance")
        settleTheme(dark: old == "dark" || old != "light" && NSApp.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua)
        Theme.now = theme
        NSApp.appearance = NSAppearance(named: theme.isDark ? .darkAqua : .aqua)
    }
}
