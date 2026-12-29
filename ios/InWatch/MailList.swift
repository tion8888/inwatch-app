import Bridge
import SwiftUI

/// The conversations of a mailbox, or what a search found.
struct MailList: View {
    @Environment(Mail.self) private var mail
    @State private var snoozing: Chosen?
    @State private var moving: Chosen?
    /// The conversations chosen to act on together. Nothing while a tap opens one.
    @State private var picked: Set<Int64>?
    struct Chosen: Identifiable { let id = UUID(); let keys: Set<Int64>; var places: [Place] = [] }

    var body: some View {
        Group { if mail.listsMail { list } else { OutgoingList() } }
            .background(Color(nsColor: Theme.reading))
            .safeAreaInset(edge: .top, spacing: 0) { top }
            .safeAreaInset(edge: .bottom, spacing: 0) { NoticeBar() }
            .navigationTitle(picked.map { $0.isEmpty ? "Select" : "\($0.count) selected" } ?? title).navigationBarTitleDisplayMode(.inline)
            .navigationBarBackButtonHidden(picked != nil)
            .onChange(of: mail.spot) { picked = nil }
            // What left the list cannot be acted on any more.
            .onChange(of: mail.listed) { if let p = picked { picked = p.filter { mail.listing.index(of: $0) != nil } } }
            .toolbar { if let picked { chosen(picked) } else { usual } }
            .sheet(item: $snoozing) { c in SnoozeSheet { at in act(c.keys) { $0.snooze(until: at) } } }
            .sheet(item: $moving) { c in MoveSheet(places: c.places) { p in act(c.keys) { $0.move(to: p) } } }
    }
    @ToolbarContentBuilder private var usual: some ToolbarContent {
        @Bindable var mail = mail
        ToolbarItem(placement: .topBarTrailing) { Button("Calendar", systemImage: "calendar") { mail.screen = .calendar } }
        if mail.listsMail {
            ToolbarItem(placement: .topBarTrailing) {
                Menu("List Options", systemImage: mail.unreadOnly ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease") {
                    Button("Select Messages", systemImage: "checkmark.circle") { picked = [] }
                    if mail.spot.label != nil || mail.spot == .mail(account: nil, label: nil) { Toggle("Unread Only", systemImage: "envelope.badge", isOn: $mail.unreadOnly) }
                }
            }
        }
        if mail.spot != .search {
            ToolbarItem(placement: .bottomBar) { Button("Search", systemImage: "magnifyingglass") { mail.openSearch() } }
            ToolbarItem(placement: .status) { Status { mail.openWindow?("sync", nil) } }
            ToolbarItem(placement: .bottomBar) { Button("New Message", systemImage: "square.and.pencil") { mail.newMessage() }.disabled(mail.accounts.isEmpty) }
        }
    }
    @ToolbarContentBuilder private func chosen(_ keys: Set<Int64>) -> some ToolbarContent {
        let away = mail.putAway, none = keys.isEmpty
        ToolbarItem(placement: .topBarTrailing) { Button("Done") { picked = nil } }
        ToolbarItem(placement: .bottomBar) { Button(away ? "Move to Inbox" : "Archive", systemImage: away ? "tray" : "archivebox") { act(keys) { $0.archive() } }.disabled(none) }
        if mail.spot.label != "TRASH" { ToolbarItem(placement: .bottomBar) { Button("Delete", systemImage: "trash") { act(keys) { $0.trash() } }.disabled(none) } }
        ToolbarItem(placement: .bottomBar) { Button("Move to Folder", systemImage: "folder") { move(keys) }.disabled(none) }
        ToolbarSpacer(.flexible, placement: .bottomBar)
        ToolbarItem(placement: .bottomBar) {
            Menu("More", systemImage: "ellipsis") {
                Button("Mark as Read", systemImage: "envelope.open") { act(keys) { $0.mark(unread: false) } }
                Button("Mark as Unread", systemImage: "envelope.badge") { act(keys) { $0.mark(unread: true) } }
                Button("Flag", systemImage: "flag") { act(keys) { $0.flagChosen(true) } }
                Button("Remove Flag", systemImage: "flag.slash") { act(keys) { $0.flagChosen(false) } }
                if !away || mail.spot == .snoozed { Button(away ? "Change Time…" : "Snooze…", systemImage: "clock") { snoozing = Chosen(keys: keys) } }
                if mail.spot.label != "SPAM" { Button("Move to Spam", systemImage: "xmark.bin") { act(keys) { $0.junk() } } }
            }
            .disabled(none)
        }
    }
    private func act(_ keys: Set<Int64>, _ run: (Mail) -> Void) {
        picked = nil
        mail.swipe(keys) { run(mail) }
    }
    private func move(_ keys: Set<Int64>) {
        var l: [Place] = []
        mail.swipe(keys) { l = mail.moveTargets }
        if l.isEmpty { mail.say(.said(keys.count == 1 ? "This account has no folders" : "Choose messages of one account that has folders", id: 0)) } else { moving = Chosen(keys: keys, places: l) }
    }
    @ViewBuilder private var top: some View {
        @Bindable var mail = mail
        if mail.spot == .search { SearchBar(search: mail.searching) } else if mail.spot.label == "INBOX" {
            Picker("Show", selection: $mail.focus) {
                Text("Focused").tag(Focus.focused)
                Text("Other").tag(Focus.other)
                Text("All").tag(Focus.all)
            }
            .pickerStyle(.segmented).padding(.horizontal, 16).padding(.vertical, 8).background(Color(nsColor: Theme.reading))
        }
    }
    private var list: some View {
        MessageTable(mail: mail, picked: $picked, snooze: { snoozing = Chosen(keys: [$0]) }, move: { move([$0]) })
        .ignoresSafeArea(.container, edges: .bottom)
        .overlay {
            if mail.spot == .search, mail.searching.isEmpty {
                ContentUnavailableView("Search all your mail", systemImage: "magnifyingglass", description: Text("Type words, part of a word or a name. Use quotation marks for an exact phrase. Text inside attachments is found too."))
            } else if mail.listing.entries.isEmpty, mail.spot == .search ? mail.searching.answered : mail.listComplete {
                if mail.accounts.isEmpty {
                    ContentUnavailableView("Welcome to InWatch", systemImage: "envelope", description: Text("Add an account under Accounts and Sync to start."))
                } else {
                    ContentUnavailableView(mail.spot == .search ? "Nothing found" : mail.spot == .snoozed ? "Nothing is snoozed" : mail.unreadOnly ? "Nothing unread" : "Nothing here", systemImage: mail.spot == .snoozed ? "clock" : "tray")
                }
            }
        }
    }
    private var title: String {
        switch mail.spot {
        case .drafts: "Drafts"
        case .outbox: "Outbox"
        case .snoozed: "Snoozed"
        case .search: "Search"
        case .mail(let account, let label):
            switch label {
            case "INBOX": account.map { mail.look($0).name } ?? "All Inboxes"
            case "STARRED": "Flagged"
            case "SENT": "Sent"
            case "SPAM": "Spam"
            case "TRASH": "Trash"
            case "ARCHIVE": "Archive"
            case nil: "All Mail"
            case let l?: mail.places.first { $0.label == l && $0.account == account }?.name ?? "Mail"
            }
        }
    }
}

/// What to look for, and what the phone cannot find yet.
struct SearchBar: View {
    @Bindable var search: Searching
    @Environment(Mail.self) private var mail
    @FocusState private var typing: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                HStack {
                    Image(systemName: "magnifyingglass").foregroundStyle(Color.ink3).accessibilityHidden(true)
                    TextField("Search mail and attachments", text: $search.text).focused($typing).submitLabel(.search).autocorrectionDisabled().textInputAutocapitalization(.never)
                    if !search.text.isEmpty { Button("Clear", systemImage: "xmark.circle.fill") { search.text = "" }.labelStyle(.iconOnly).foregroundStyle(Color.ink3) }
                }
                .padding(.horizontal, 12).frame(minHeight: 40).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 12))
                Button("Cancel") { mail.closeSearch() }
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack {
                    Menu(search.filters.account.map { mail.look($0).name } ?? "All Accounts") {
                        Button("All Accounts") { search.filters.account = nil }
                        ForEach(mail.accounts, id: \.id) { a in Button("\(mail.look(a.id).name), \(a.address)") { search.filters.account = a.id } }
                    }
                    Toggle("Has Attachment", isOn: $search.filters.files)
                    Toggle("Unread", isOn: $search.filters.unread)
                    Toggle("Flagged", isOn: $search.filters.flagged)
                }
                .toggleStyle(.button).buttonStyle(.bordered).font(.subheadline)
            }
            if !search.isEmpty {
                let older = search.gaps.filter(\.onlyOlder)
                if !older.isEmpty { old(older.map(\.account)) }
                ForEach(search.gaps.filter { !$0.onlyOlder }, id: \.account) { gap($0) }
            }
        }
        .padding(.horizontal, 16).padding(.vertical, 8).background(Color(nsColor: Theme.reading))
        .overlay(alignment: .bottom) { Divider() }
        .onAppear { typing = mail.opened == nil && search.text.isEmpty }
    }
    /// The text of older mail is not on this phone, so its services search it.
    private func old(_ accounts: [Int64]) -> some View {
        let names = Set(accounts.map(mail.serviceName)).sorted().formatted(.list(type: .and)), asked = accounts.compactMap { search.asked[$0] }
        let waiting = asked.contains { if case .waiting = $0 { true } else { false } }
        let failed = asked.compactMap { if case .failed(let why) = $0 { why } else { nil } }.first
        let found = asked.reduce(Int64(0)) { if case .found(let n) = $1 { $0 + Int64(n) } else { $0 } }
        return Group {
            if waiting { Text("Asking \(names)…") } else if asked.count < accounts.count || failed != nil {
                if let failed { Text("Older mail could not be searched: \(failed)").foregroundStyle(Color.needsText) }
                Button { for a in accounts { if case .found = search.asked[a] {} else { search.ask(a) } } } label: {
                    Text("Search the text of older mail at \(names)").fontWeight(.semibold).multilineTextAlignment(.leading).frame(minHeight: 36)
                }
            } else { Text(found == 0 ? "Nothing more in older mail." : "\(Words.count(found, "more message", "more messages")) in older mail.") }
        }
        .font(.footnote).foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading)
    }
    private func gap(_ g: Unsearched) -> some View {
        let service = mail.serviceName(g.account)
        return VStack(alignment: .leading, spacing: 4) {
            Text(GapWords.of(g, name: mail.look(g.account).name).0).font(.footnote.weight(.semibold))
            switch search.asked[g.account] {
            case nil: Button("Search at \(service) Too") { search.ask(g.account) }
            case .waiting?: Text("Asking \(service)…")
            case .found(let n)?: Text(n == 0 ? "\(service) found nothing more." : "\(service) found \(Words.count(Int64(n), "more message", "more messages")).")
            case .failed(let why)?: Button("\(service) could not be searched: \(why) Try again") { search.ask(g.account) }
            }
        }
        .font(.footnote).foregroundStyle(Color.needsText).padding(10).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.needs, in: .rect(cornerRadius: 10))
    }
}

/// When the message comes back.
struct SnoozeSheet: View {
    let choose: (Moment) -> Void
    @Environment(Mail.self) private var mail
    var body: some View {
        TimeSheet(title: "Snooze until", button: "Snooze Until Then", choices: Snooze.choices(start: mail.planner.working.lowerBound).map { ($0.name, $0.at) }, choose: choose)
    }
}
/// When the message goes out.
struct LaterSheet: View {
    let choose: (Moment) -> Void
    var body: some View {
        TimeSheet(title: "Send later", button: "Send Then", choices: Later.suggestions(),
                  note: "This iPhone sends it. While InWatch is closed, iOS decides when it may work, so the message can go out later than this. At the latest it goes out when you next open InWatch.", choose: choose)
    }
}
private struct TimeSheet: View {
    let title: String
    let button: String
    let choices: [(String, Date)]
    var note: String?
    let choose: (Moment) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var date = Date.now.addingTimeInterval(86400)
    var body: some View {
        NavigationStack {
            ThemedList {
                Section {
                    ForEach(choices, id: \.0) { c in Button { done(c.1) } label: { LabeledContent(c.0, value: Words.planned(c.1)) } }
                }
                Section {
                    DatePicker("Another time", selection: $date, in: Date.now...)
                    Button(button) { done(date) }.disabled(date < .now)
                } footer: { if let note { Text(note) } }
            }
            .foregroundStyle(Color.ink).navigationTitle(title).navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { dismiss() } } }
        }
        .presentationDetents([.medium, .large])
    }
    private func done(_ d: Date) { dismiss(); choose(Moment(d)) }
}

struct MoveSheet: View {
    let places: [Place]
    let choose: (Place) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    var body: some View {
        NavigationStack {
            ThemedList {
                ForEach(places.filter { text.isEmpty || $0.name.localizedStandardContains(text) }, id: \.label) { p in
                    Button { dismiss(); choose(p) } label: { Label(p.name, systemImage: "folder").foregroundStyle(Color.ink) }
                }
            }
            .searchable(text: $text, prompt: "Part of a name")
            .navigationTitle("Move to folder").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { dismiss() } } }
        }
    }
}
