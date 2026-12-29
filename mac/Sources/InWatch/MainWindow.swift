import Bridge
import SwiftUI

struct MainWindow: View {
    @Environment(Mail.self) private var mail
    @Environment(\.openWindow) private var openWindow
    @State private var adding = false
    @AppStorage("list.width") private var listWidth = 388.0
    @State private var dragged: Double?

    var body: some View {
        @Bindable var mail = mail
        // Mail and the calendar share one split view. Building it anew for each made switching take half a second.
        NavigationSplitView {
            Sidebar(adding: $adding).navigationSplitViewColumnWidth(min: 200, ideal: 236, max: 340)
        } detail: {
            Group { if mail.screen == .calendar { CalendarScreen() } else { mailPanes } }
                .toolbar { if mail.screen == .calendar { CalendarActions() } else { MailActions() } }
        }
        .frame(minWidth: 1080, minHeight: 560)
        .foregroundStyle(Color.ink)
        .sheet(isPresented: $adding) { AddAccount() }
        .sheet(isPresented: $mail.movePicker) { MovePicker() }
        .sheet(isPresented: $mail.snoozePicker) { SnoozePicker(start: mail.planner.working.lowerBound) }
        .alert("Something needs your attention", isPresented: Binding { mail.problem != nil && mail.planner.draft == nil } set: { if !$0 { mail.problem = nil } }) {
            Button("OK") {}
        } message: { Text(mail.problem ?? "") }
        .onAppear {
            mail.openWindow = { id, value in if let value { openWindow(id: id, value: value) } else { openWindow(id: id) } }
            if mail.accounts.isEmpty { adding = true }
            PagePool.warm()
        }
    }
    private var mailPanes: some View {
        VStack(spacing: 0) {
            if mail.spot == .search { SearchHeader(search: mail.searching) }
            panes
        }
    }
    private var panes: some View {
        HStack(spacing: 0) {
            Group {
                switch mail.spot {
                case .mail, .snoozed: MailList()
                case .search: SearchResults(search: mail.searching)
                case .drafts, .outbox: OutgoingList()
                }
            }
            .frame(width: min(max(listWidth, 320), 560))
            Divider().overlay {
                Color.clear.frame(width: 9).contentShape(.rect).pointerStyle(.columnResize)
                    .gesture(DragGesture(minimumDistance: 1, coordinateSpace: .global).onChanged { v in
                        let from = dragged ?? listWidth
                        dragged = from
                        listWidth = min(max(from + v.translation.width, 320), 560)
                    }.onEnded { _ in dragged = nil })
                    .accessibilityHidden(true)
            }
            .zIndex(1)
            detail.frame(minWidth: 480, maxWidth: .infinity, maxHeight: .infinity).background(Color(nsColor: Theme.reading))
        }
    }
    @ViewBuilder private var detail: some View {
        switch mail.spot {
        case .drafts, .outbox:
            if let o = mail.outgoing.first(where: { $0.id == mail.chosenOutgoing }) { OutgoingDetail(message: o) } else {
                ContentUnavailableView("No message selected", systemImage: "paperplane")
            }
        case .mail, .snoozed, .search:
            if let o = mail.opened { ReadingPane(opened: o) } else if mail.selected.count > 1 {
                ContentUnavailableView("\(mail.selected.count) conversations selected", systemImage: "envelope.stack")
            } else if mail.accounts.isEmpty {
                ContentUnavailableView {
                    Label("Welcome to InWatch", systemImage: "envelope")
                } description: { Text("Add an account to start.") } actions: { Button("Add Account…") { adding = true } }
            } else if let a = mail.accounts.first(where: { $0.connected && (!$0.complete || $0.contentLeft > 0) }) {
                FirstSync(account: a)
            } else { ContentUnavailableView("No message selected", systemImage: "envelope") }
        }
    }
}

struct Sidebar: View {
    @Binding var adding: Bool
    @Environment(Mail.self) private var mail

    var body: some View {
        @Bindable var mail = mail
        Group { if mail.screen == .calendar { CalendarList(plan: mail.planner) } else { folders } }
        .safeAreaInset(edge: .top, spacing: 6) {
            VStack(spacing: 8) {
                Picker("Show", selection: $mail.screen) { Text("Mail").tag(Mail.Screen.mail); Text("Calendar").tag(Mail.Screen.calendar) }.pickerStyle(.segmented).labelsHidden()
                Button { if mail.screen == .calendar { mail.planner.write() } else { mail.newMessage() } } label: {
                    Label(mail.screen == .calendar ? "New event" : "New message", systemImage: mail.screen == .calendar ? "calendar.badge.plus" : "square.and.pencil").frame(maxWidth: .infinity)
                }
                .buttonStyle(MainButton()).disabled(mail.accounts.isEmpty)
            }
            .padding(.horizontal, 12)
        }
        .safeAreaInset(edge: .bottom) { StatusBox() }
        .background { SidebarBack().ignoresSafeArea() }
    }
    private var folders: some View {
        List(selection: Binding<Spot?> { mail.spot } set: { if let s = $0 { mail.spot = s } }) {
            Section {
                if open("all") {
                    place("All Inboxes", "tray", .mail(account: nil, label: "INBOX"), unread: mail.accounts.map(inbox).reduce(0, +), partial: mail.accounts.contains { !$0.complete })
                    place("Flagged", "flag", .mail(account: nil, label: "STARRED"))
                    Label("Snoozed", systemImage: "clock").badge(mail.snoozes.count)
                        .accessibilityLabel(mail.snoozes.isEmpty ? "Snoozed" : "Snoozed, \(mail.snoozes.count) conversations").tag(Spot.snoozed)
                    place("Drafts", "doc.text", .drafts, unread: Int64(mail.outgoing.count { $0.state == .draft }))
                    place("Sent", "paperplane", .mail(account: nil, label: "SENT"))
                    Label { HStack { Text("Outbox"); Spacer(); needs } } icon: { Image(systemName: "tray.and.arrow.up") }.tag(Spot.outbox)
                    place("All Mail", "envelope", .mail(account: nil, label: nil))
                }
            } header: { Fold(name: "All accounts", open: folding("all")) { Text("All accounts") } }
            ForEach(mail.accounts, id: \.id) { a in
                Section {
                    if open("\(a.id)") {
                        place("Inbox", "tray", .mail(account: a.id, label: "INBOX"), unread: inbox(a), partial: !a.complete)
                        place("Sent", "paperplane", .mail(account: a.id, label: "SENT"))
                        ForEach(FolderRow.rows(mail.places.filter { $0.account == a.id && $0.own }, closed: mail.folded)) { r in
                            place(r.title, "folder", .mail(account: a.id, label: r.place.label), unread: r.place.unread, partial: !a.complete, in: r)
                        }
                        if mail.service(a) != .google { place("Archive", "archivebox", .mail(account: a.id, label: "ARCHIVE")) }
                        place("All Mail", "envelope", .mail(account: a.id, label: nil))
                        place("Spam", "xmark.bin", .mail(account: a.id, label: "SPAM"))
                        place("Trash", "trash", .mail(account: a.id, label: "TRASH"))
                    }
                } header: {
                    Fold(name: mail.look(a.id).name, open: folding("\(a.id)")) {
                        Dot(tint: mail.look(a.id).tint)
                        Text(mail.look(a.id).name).lineLimit(1)
                        Spacer(minLength: 0)
                        if !open("\(a.id)"), inbox(a) > 0 { Text("\(inbox(a).formatted())\(a.complete ? "" : "+")").font(.system(size: 11)).fontWeight(.regular).foregroundStyle(Color.ink2).padding(.trailing, 18) }
                    }
                    .help(a.address)
                }
            }
        }
        .listStyle(.sidebar).scrollContentBackground(.hidden)
    }
    private func open(_ key: String) -> Bool { !mail.folded.contains(key) }
    private func folding(_ key: String) -> Binding<Bool> { Binding { !mail.folded.contains(key) } set: { mail.fold(key, closed: !$0) } }
    private func inbox(_ a: Account) -> Int64 { mail.places.first { $0.account == a.id && $0.label == "INBOX" }?.unread ?? 0 }
    private func place(_ title: String, _ icon: String, _ spot: Spot, unread: Int64 = 0, partial: Bool = false, in row: FolderRow? = nil) -> some View {
        HStack(spacing: 0) {
            if let row, row.depth > 0 { Color.clear.frame(width: CGFloat(row.depth) * 14, height: 1) }
            // On the label only, so that the arrow keeps a name of its own.
            Label(title, systemImage: icon).lineLimit(1)
                .accessibilityLabel(unread > 0 ? "\(title), \(partial ? "at least " : "")\(unread) \(spot == .drafts ? "drafts" : "unread")" : title)
            if let row, row.parent {
                Spacer(minLength: 4)
                Button { mail.fold(row.id, closed: open(row.id)) } label: { Chevron(open: open(row.id)).frame(width: 24, height: 22).contentShape(.rect) }
                    .buttonStyle(.plain).accessibilityLabel("\(open(row.id) ? "Close" : "Open") the folders in \(title)")
            }
        }
        .badge(unread > 0 ? Text("\(unread.formatted())\(partial ? "+" : "")") : nil)
        // Last. A list does not see a tag that has a badge or a label around it, and then a click does nothing.
        .tag(spot)
    }
    @ViewBuilder private var needs: some View {
        let n = mail.needing.count
        if n > 0 {
            Text("\(n)").font(.system(size: 12, weight: .bold)).foregroundStyle(Color.needsText)
                .padding(.horizontal, 7).padding(.vertical, 1).background(Color.needs, in: .capsule).accessibilityLabel("\(n) need you")
        }
    }
}

private struct Chevron: View {
    let open: Bool
    var body: some View { Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).rotationEffect(.degrees(open ? 90 : 0)).foregroundStyle(Color.ink2) }
}
/// The heading of a section. A click anywhere on it closes or opens the section.
struct Fold<Content: View>: View {
    let name: String
    @Binding var open: Bool
    @ViewBuilder let content: Content
    var body: some View {
        Button { open.toggle() } label: {
            HStack(spacing: 7) { Chevron(open: open).frame(width: 9); content }.frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect)
        }
        .buttonStyle(.plain).accessibilityLabel(name).accessibilityValue(open ? "open" : "closed")
    }
}
/// One line for receiving and one for sending. They are judged separately, because either can fail alone.
struct StatusBox: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        TimelineView(.periodic(from: .now, by: 5)) { t in
            Button { mail.openWindow?("sync", nil) } label: {
                let winamp = Theme.now == .winamp
                VStack(alignment: .leading, spacing: 5) {
                    line(receiving(t.date))
                    if !mail.accounts.isEmpty { line(sending) }
                    if winamp { Bars().frame(maxWidth: .infinity, alignment: .trailing) }
                }
                .font(.system(size: winamp ? 11 : 12, design: winamp ? .monospaced : .default)).frame(maxWidth: .infinity, alignment: .leading).padding(10)
                .modifier(StatusBack()).contentShape(.rect)
            }
            .buttonStyle(.plain).padding(12).background(Color(nsColor: Theme.now.palette.sidebar.paint)).help("Accounts and sync")
        }
    }
    private func line(_ s: (String, Bool)) -> some View {
        Label(s.0, systemImage: s.1 ? "checkmark" : "exclamationmark.triangle")
            .foregroundStyle(Theme.now == .winamp ? Color(nsColor: Theme.rgb(s.1 ? Theme.displayText : Theme.displayNeeds)) : s.1 ? Color.ink2 : Color.needsText).fontWeight(s.1 ? .regular : .semibold).lineLimit(2)
    }
    private func receiving(_ now: Date) -> (String, Bool) {
        guard !mail.accounts.isEmpty else { return ("No account yet", true) }
        if let a = mail.accounts.first(where: { !$0.connected }) { return ("\(mail.look(a.id).name) is not signed in", false) }
        if let a = mail.accounts.first(where: { $0.receiveProblem != nil }) { return ("\(mail.look(a.id).name): \(OutboxState.needsSignIn(a.receiveProblem!) ? "sign in again" : "not receiving")", false) }
        guard let last = mail.accounts.map({ $0.receivedAt ?? 0 }).min(), last > 0 else { return ("Checking mail", true) }
        // The provider is asked at least every minute or so. A long silence is worth saying.
        return ("Mail checked \(Words.ago(last, now: now))", now.timeIntervalSince(last.date) < 300)
    }
    private var sending: (String, Bool) {
        let n = mail.needing.count
        if n > 0 { return ("Sending: \(n) \(n == 1 ? "needs" : "need") you", false) }
        if let a = mail.accounts.first(where: { $0.sendProblem != nil }) { return ("\(mail.look(a.id).name): sending needs you", false) }
        let waiting = mail.outgoing.count { [.queued, .submitting].contains($0.state) }
        return (waiting > 0 ? "\(waiting) waiting to be sent" : "Sending works", true)
    }
}

private struct StatusBack: ViewModifier {
    func body(content: Content) -> some View {
        if Theme.now == .winamp { content.display() } else { content.background(Color(nsColor: Theme.reading), in: .rect(cornerRadius: 9)) }
    }
}
/// Behind the folders.
private struct SidebarBack: View {
    var body: some View {
        Color(nsColor: Theme.now.palette.sidebar.paint).overlay(alignment: .top) {
            // The bar at the top of the player.
            if Theme.now == .winamp { LinearGradient(colors: [Color(nsColor: Theme.rgb(0x3D4763)), Color(nsColor: Theme.rgb(0x2B3346))], startPoint: .top, endPoint: .bottom).frame(height: 52) }
        }
    }
}

/// The middle pane for mail: title, Focused and Other, the messages and the undo bar.
struct MailList: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        @Bindable var mail = mail
        VStack(spacing: 0) {
            SearchButton().padding(.horizontal, 14).padding(.top, 10)
            HStack {
                if mail.spot.label == "INBOX" {
                    Picker("Show", selection: $mail.focus) {
                        Text("Focused").tag(Focus.focused)
                        Text("Other").tag(Focus.other)
                        Text("All").tag(Focus.all)
                    }
                    .pickerStyle(.segmented).labelsHidden().fixedSize()
                }
                Spacer()
                if mail.spot != .snoozed {
                    Toggle("Unread only", systemImage: "line.3.horizontal.decrease", isOn: $mail.unreadOnly)
                        .toggleStyle(.button).labelStyle(.iconOnly).help(mail.unreadOnly ? "Showing unread only" : "Show unread only")
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 8)
            Divider()
            ZStack {
                MessageTable(mail: mail, compact: mail.compactList)
                if mail.listing.entries.isEmpty && mail.listComplete { empty }
            }
            if let s = reach { Text(s).font(.system(size: 12)).foregroundStyle(Color.ink2).padding(8).frame(maxWidth: .infinity).background(Color(nsColor: Theme.list)) }
        }
        .background(Color(nsColor: Theme.list))
        .overlay(alignment: .bottom) { NoticeBar() }
        .navigationTitle(title)
        .navigationSubtitle(mail.spot.account.map { mail.look($0).name } ?? (mail.accounts.count > 1 ? "All accounts" : ""))
    }
    private var empty: some View {
        ContentUnavailableView(mail.spot == .snoozed ? "Nothing is snoozed" : mail.unreadOnly ? "Nothing unread" : "Nothing here", systemImage: mail.spot == .snoozed ? "clock" : "tray")
    }
    /// How far back the list goes while older mail is still arriving.
    private var reach: String? {
        guard mail.spot != .snoozed, let last = mail.listing.entries.last, mail.listComplete,
              mail.accounts.contains(where: { !$0.complete && (mail.spot.account == nil || mail.spot.account == $0.id) }) else { return nil }
        return "Mail back to \(last.date.date.formatted(date: .abbreviated, time: .omitted)) so far. Older mail is still arriving."
    }
    private var title: String {
        guard case .mail(let account, let label) = mail.spot else { return "Snoozed" }
        return switch label {
        case "INBOX": account == nil ? "All Inboxes" : "Inbox"
        case "STARRED": "Flagged"
        case "SENT": "Sent"
        case "SPAM": "Spam"
        case "TRASH": "Trash"
        case "ARCHIVE": "Archive"
        case nil: "All Mail"
        case let l?: mail.places.first { $0.label == l && $0.account == account }?.name ?? "Folder"
        }
    }
}

/// Undo for eight seconds after a change, and until a message leaves.
struct NoticeBar: View {
    @Environment(Mail.self) private var mail
    @Environment(\.accessibilityReduceMotion) private var still
    var body: some View {
        Group {
            if let n = mail.notice {
                HStack(spacing: 10) {
                    switch n {
                    case .changed(let s, _, _), .said(let s, _): Text(s).lineLimit(1)
                    case .sending(_, let to, let until):
                        TimelineView(.periodic(from: .now, by: 0.5)) { t in
                            let left = Int(until.date.timeIntervalSince(t.date).rounded(.up))
                            Text(left > 0 ? "Sending in \(left) s to \(to)" : left > -15 ? "Sending to \(to)" : "Waiting to send to \(to)").lineLimit(1).monospacedDigit()
                        }
                    }
                    Spacer()
                    if mail.canUndo { Button("Undo") { mail.undo() }.buttonStyle(.bordered).fontWeight(.semibold) }
                    Button("Close", systemImage: "xmark") { mail.dismissNotice() }.labelStyle(.iconOnly).buttonStyle(.plain)
                }
                .font(.system(size: 13, weight: .medium)).foregroundStyle(Color(nsColor: Theme.mainText)).tint(Color(nsColor: Theme.mainText))
                .padding(.horizontal, 14).padding(.vertical, 10)
                .background(Color(nsColor: Theme.main), in: .rect(cornerRadius: Theme.corner + 2)).bevel(Theme.corner + 2).shadow(radius: 10, y: 4).padding(12)
                .transition(still ? .opacity : .move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.easeOut(duration: 0.15), value: mail.notice)
    }
}

/// The reading pane's actions, in the window's own toolbar.
struct MailActions: ToolbarContent {
    @Environment(Mail.self) private var mail
    var body: some ToolbarContent {
        if mail.listsMail {
            let one = mail.opened != nil
            ToolbarItemGroup {
                button("Reply", "arrowshape.turn.up.left", "⌘R") { mail.answer(.sender) }.disabled(!one)
                button("Reply All", "arrowshape.turn.up.left.2", "⇧⌘R") { mail.answer(.all) }.disabled(!one)
                button("Forward", "arrowshape.turn.up.right", "⌘J") { mail.answer(.forward) }.disabled(!one)
            }
            ToolbarSpacer(.fixed)
            ToolbarItem {
                let on = mail.keptUnread
                button(on ? "Mark as Read" : "Mark as Unread", on ? "envelope.open" : "envelope.badge", on ? "⌘T" : "⇧⌘T") { mail.mark(unread: !on) }
                    .labelStyle(.titleAndIcon).disabled(!mail.canChange)
            }
            ToolbarSpacer(.fixed)
            ToolbarItemGroup {
                if mail.putAway {
                    button("Move to Inbox", "tray", "⌃E") { mail.toInbox() }.disabled(!mail.canChange)
                } else {
                    button("Archive", "archivebox", "⌃E") { mail.archive() }.disabled(!mail.canChange)
                }
                button("Delete", "trash", "Delete") { mail.trash() }.disabled(!mail.canChange || mail.spot.label == "TRASH")
                button(mail.spot == .snoozed ? "Change Time" : "Snooze", "clock", "⌃S") { mail.snoozePicker = true }.disabled(!mail.canChange || (mail.putAway && mail.spot != .snoozed))
                button(mail.flagged ? "Remove Flag" : "Flag", mail.flagged ? "flag.fill" : "flag", nil) { mail.flag() }.disabled(!one)
                button("Move", "folder", "⇧⌘M") { mail.movePicker = true }.disabled(!mail.canChange)
            }
            ToolbarSpacer(.fixed)
            ToolbarItem {
                let on = Aloud.shared.message != nil
                button(on ? "Stop Reading Aloud" : "Read Aloud", on ? "speaker.slash" : "speaker.wave.2", "⌥⌘R") {
                    if on { Aloud.shared.stop() } else if let m = mail.opened?.messages.last?.id { Aloud.shared.start(m) }
                }
                .disabled(!one && !on)
            }
            ToolbarSpacer(.flexible)
            ToolbarItem {
                button("Open in Gmail", "arrow.up.forward.square", nil) { mail.openInGmail() }.disabled(!one || !mail.atGmail)
            }
        }
    }
    private func button(_ title: String, _ icon: String, _ keys: String?, _ run: @escaping () -> Void) -> some View {
        Button(title, systemImage: icon, action: run).help(keys.map { "\(title) (\($0))" } ?? title)
    }
}

/// Choose a folder by typing part of its name.
struct MovePicker: View {
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var chosen: String?
    @FocusState private var typing: Bool

    private var found: [Place] { mail.moveTargets.filter { text.isEmpty || $0.name.localizedStandardContains(text) } }
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Move to folder").font(.headline)
            TextField("Folder", text: $text, prompt: Text("Type part of a name")).accessibilityLabel("Folder").focused($typing)
                .onSubmit(go)
                .onKeyPress(.downArrow) { step(1); return .handled }
                .onKeyPress(.upArrow) { step(-1); return .handled }
            List(found, id: \.label, selection: $chosen) { p in Label(p.name, systemImage: "folder") }
                .frame(height: 220).clipShape(.rect(cornerRadius: 8))
                .overlay { if found.isEmpty { Text(mail.moveTargets.isEmpty ? "Choose messages of one account that has folders." : "No such folder").foregroundStyle(Color.ink2) } }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Move", action: go).keyboardShortcut(.defaultAction).disabled(found.isEmpty)
            }
        }
        .padding(20).frame(width: 380).onAppear { typing = true }
    }
    private func step(_ by: Int) {
        let l = found
        guard !l.isEmpty else { return }
        let i = l.firstIndex { $0.label == chosen } ?? -1
        chosen = l[min(max(i + by, 0), l.count - 1)].label
    }
    private func go() {
        guard let p = found.first(where: { $0.label == chosen }) ?? found.first else { return }
        dismiss()
        mail.move(to: p)
    }
}
