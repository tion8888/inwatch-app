import Bridge
import SwiftUI

/// The mailboxes, a list, and a message, one behind the other. What is open is known by `Mail`. The path follows it.
struct Home: View {
    enum Step: Hashable { case list, reader, outgoing }
    private struct Written: Identifiable { let id: Int64 }
    @Environment(Mail.self) private var mail
    @State private var path: [Step] = [.list]
    @State private var writing: Written?
    @State private var adding = false
    @State private var syncing = false

    var body: some View {
        Group { if mail.screen == .calendar { CalendarScreen(plan: mail.planner) } else { mailScreens } }
        .tint(Color.ink)
        .onChange(of: mail.opened?.key, initial: true) { _, key in show(.reader, key != nil) }
        .onChange(of: mail.chosenOutgoing, initial: true) { _, id in show(.outgoing, id != nil) }
        .onChange(of: path) { _, now in
            if !now.contains(.reader), mail.opened != nil { mail.close() }
            if !now.contains(.outgoing), mail.chosenOutgoing != nil { mail.chosenOutgoing = nil }
        }
        .sheet(item: $writing) { Compose(id: $0.id) }
        .sheet(isPresented: $adding) { AddAccount() }
        .sheet(isPresented: $syncing) { AccountsAndSync() }
        // The list of rules is in a sheet, and shows the rule itself.
        .sheet(item: Binding { syncing ? nil : mail.rule } set: { if $0 == nil { mail.rule = nil } }) { RuleEditor(draft: $0) }
        // A sheet shows its own problems, because nothing can appear behind it.
        .problems(when: writing == nil && !adding && !syncing && mail.rule == nil && mail.planner.draft == nil)
        .onAppear {
            mail.openWindow = { id, value in
                switch id {
                case "write": writing = value.map(Written.init)
                case "sync": syncing = true
                // Shown as soon as there is one.
                case "rule": break
                default:
                    mail.rule = nil
                    (writing, syncing, path) = (nil, false, mail.opened != nil ? [.list, .reader] : mail.chosenOutgoing != nil ? [.list, .outgoing] : [.list])
                }
            }
            if mail.accounts.isEmpty { adding = true }
            PagePool.warm()
        }
    }
    private var mailScreens: some View {
        NavigationStack(path: $path) {
            Mailboxes(syncing: $syncing) { mail.spot = $0; path = [.list] }
                .navigationDestination(for: Step.self) { s in
                    switch s {
                    case .list: MailList()
                    case .reader: MessageScreen()
                    case .outgoing: OutgoingDetail()
                    }
                }
        }
    }
    private func show(_ s: Step, _ on: Bool) {
        // A notification can open a message while the calendar is shown.
        if on { mail.screen = .mail }
        if on, !path.contains(s) { path = [.list, s] } else if !on, let i = path.firstIndex(of: s) { path.removeSubrange(i...) }
    }
}

private struct Problems: ViewModifier {
    let here: Bool
    @Environment(Mail.self) private var mail
    func body(content: Content) -> some View {
        content.alert("Something needs your attention", isPresented: Binding { here && mail.problem != nil } set: { if !$0 { mail.problem = nil } }) {
            Button("OK") {}
        } message: { Text(mail.problem ?? "") }
    }
}
extension View {
    /// The one main action of a screen.
    func prominent() -> some View { buttonStyle(.borderedProminent).tint(Color(nsColor: Theme.main)).foregroundStyle(Color(nsColor: Theme.mainText)) }
    func problems(when here: Bool = true) -> some View { modifier(Problems(here: here)) }
}

/// Every inbox and folder.
struct Mailboxes: View {
    @Binding var syncing: Bool
    let open: (Spot) -> Void
    @Environment(Mail.self) private var mail

    var body: some View {
        ThemedList {
            Section {
                place("All Inboxes", "tray", .mail(account: nil, label: "INBOX"), mail.accounts.map(inbox).reduce(0, +), partial: mail.accounts.contains { !$0.complete })
                place("Flagged", "flag", .mail(account: nil, label: "STARRED"))
                place("Snoozed", "clock", .snoozed, Int64(mail.snoozes.count))
                place("Drafts", "doc.text", .drafts, Int64(mail.outgoing.count { $0.state == .draft }))
                place("Sent", "paperplane", .mail(account: nil, label: "SENT"))
                place("Outbox", "tray.and.arrow.up", .outbox, needs: mail.needing.count)
                place("All Mail", "envelope", .mail(account: nil, label: nil))
            }
            ForEach(mail.accounts, id: \.id) { a in
                Section(isExpanded: Binding { !mail.folded.contains("\(a.id)") } set: { mail.fold("\(a.id)", closed: !$0) }) {
                    place("Inbox", "tray", .mail(account: a.id, label: "INBOX"), inbox(a), partial: !a.complete)
                    place("Sent", "paperplane", .mail(account: a.id, label: "SENT"))
                    ForEach(FolderRow.rows(mail.places.filter { $0.account == a.id && $0.own })) { r in
                        place(r.title, "folder", .mail(account: a.id, label: r.place.label), r.place.unread, partial: !a.complete, depth: r.depth)
                    }
                    if mail.service(a) != .google { place("Archive", "archivebox", .mail(account: a.id, label: "ARCHIVE")) }
                    place("All Mail", "envelope", .mail(account: a.id, label: nil))
                    place("Spam", "xmark.bin", .mail(account: a.id, label: "SPAM"))
                    place("Trash", "trash", .mail(account: a.id, label: "TRASH"))
                } header: {
                    HStack(spacing: 8) {
                        Dot(tint: mail.look(a.id).tint)
                        VStack(alignment: .leading) {
                            Text(mail.look(a.id).name).font(.headline).foregroundStyle(Color.ink)
                            Text(a.address).font(.caption).foregroundStyle(Color.ink2)
                        }
                    }
                    .textCase(nil)
                }
            }
        }
        .listStyle(.sidebar)
        .navigationTitle("Mailboxes")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) { Button("Calendar", systemImage: "calendar") { mail.screen = .calendar } }
            ToolbarItem(placement: .topBarTrailing) { Button("Accounts and Sync", systemImage: "person.crop.circle") { syncing = true } }
            ToolbarItem(placement: .status) { Status { syncing = true } }
            ToolbarSpacer(.flexible, placement: .bottomBar)
            ToolbarItem(placement: .bottomBar) { Button("New Message", systemImage: "square.and.pencil") { mail.newMessage() }.disabled(mail.accounts.isEmpty) }
        }
    }
    private func inbox(_ a: Account) -> Int64 { mail.places.first { $0.account == a.id && $0.label == "INBOX" }?.unread ?? 0 }
    private func place(_ title: String, _ icon: String, _ spot: Spot, _ n: Int64 = 0, partial: Bool = false, needs: Int = 0, depth: Int = 0) -> some View {
        Button { open(spot) } label: {
            HStack {
                Label(title, systemImage: icon).foregroundStyle(Color.ink).lineLimit(1).padding(.leading, CGFloat(depth) * 16)
                Spacer()
                if needs > 0 {
                    Text("\(needs)").font(.footnote.bold()).foregroundStyle(Color.needsText).padding(.horizontal, 8).padding(.vertical, 2)
                        .background(Color.needs, in: .capsule).accessibilityLabel("\(needs) need you")
                } else if n > 0 { Text("\(n.formatted())\(partial ? "+" : "")").foregroundStyle(Color.ink2) }
                Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Color.ink3).accessibilityHidden(true)
            }
            .contentShape(.rect)
        }
        .accessibilityElement(children: .combine)
    }
}

/// One line on how receiving and sending go. A tap tells more.
struct Status: View {
    let more: () -> Void
    @Environment(Mail.self) private var mail
    var body: some View {
        TimelineView(.periodic(from: .now, by: 5)) { t in
            let s = words(t.date)
            Button(action: more) {
                Text(s.0).font(.footnote).fontWeight(s.1 ? .regular : .semibold).foregroundStyle(s.1 ? Color.ink2 : Color.needsText).lineLimit(1)
            }
        }
    }
    private func words(_ now: Date) -> (String, Bool) {
        guard !mail.accounts.isEmpty else { return ("No account yet", true) }
        if let a = mail.accounts.first(where: { !$0.connected }) { return ("\(mail.look(a.id).name) is not signed in", false) }
        if let a = mail.accounts.first(where: { $0.receiveProblem != nil }) { return ("\(mail.look(a.id).name): \(OutboxState.needsSignIn(a.receiveProblem!) ? "sign in again" : a.receiveProblem!.contains("slow down") ? "waiting for \(mail.serviceName(a.id))" : "not receiving")", false) }
        let n = mail.needing.count
        if n > 0 { return ("\(n) not sent", false) }
        guard let last = mail.accounts.map({ $0.receivedAt ?? 0 }).min(), last > 0 else { return ("Checking mail", true) }
        if mail.accounts.contains(where: { $0.headersLeft > 0 }) { return ("Getting older mail: \(Downloads.words(mail))", true) }
        return ("Checked \(Words.ago(last, now: now))", true)
    }
}

/// What was just done, and the way back.
struct NoticeBar: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        Group {
            if let n = mail.notice {
                HStack(spacing: 10) {
                    switch n {
                    case .changed(let s, _, _), .said(let s, _): Text(s)
                    case .sending(_, let to, let until):
                        TimelineView(.periodic(from: .now, by: 0.5)) { t in
                            let left = Int(until.date.timeIntervalSince(t.date).rounded(.up))
                            Text(left > 0 ? "Sending in \(left) s to \(to)" : left > -15 ? "Sending to \(to)" : "Waiting to send to \(to)").monospacedDigit()
                        }
                    }
                    Spacer()
                    if mail.canUndo { Button("Undo") { mail.undo() }.fontWeight(.bold).frame(minHeight: 44) }
                }
                .lineLimit(2).font(.subheadline.weight(.medium)).foregroundStyle(Color(nsColor: Theme.mainText)).tint(Color(nsColor: Theme.mainText))
                .padding(.horizontal, 16).padding(.vertical, mail.canUndo ? 2 : 12)
                .background(Color(nsColor: Theme.main), in: .rect(cornerRadius: 14)).padding(.horizontal, 12).padding(.bottom, 6)
                .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: mail.notice)
    }
}
