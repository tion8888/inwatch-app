import Bridge
import SwiftUI

/// A search in all mail on this Mac, and in what the mail services find for it.
@Observable final class Searching {
    struct Folder: Equatable { let label: String; let name: String; let account: Int64? }
    struct Filters: Equatable {
        var account: Int64?
        var from = "", to = ""
        /// Whole days, both included.
        var since: Date?, until: Date?
        var folder: Folder?
        var files = false, unread = false, flagged = false
    }
    /// How asking a mail service went.
    enum Asked: Equatable { case waiting, found(Int), failed(String) }

    var text = "" { didSet { if text != oldValue { changed() } } }
    var filters = Filters() { didSet { if filters != oldValue { changed() } } }
    private(set) var hits: [Int64: SearchHit] = [:]
    private(set) var gaps: [Unsearched] = []
    private(set) var asked: [Int64: Asked] = [:]
    private(set) var hasMore = false
    /// The first answer to what is typed has come.
    private(set) var answered = false
    @ObservationIgnored private unowned let mail: Mail
    @ObservationIgnored private var next: Int64?
    /// Found by a service, with their dates.
    @ObservationIgnored private var extra: [Int64: Int64] = [:]
    @ObservationIgnored private var turn = 0
    @ObservationIgnored private var busy = false
    @ObservationIgnored private var waiting: Task<Void, Never>?
    init(_ m: Mail) { mail = m }

    nonisolated private static let page: UInt32 = 60

    /// A folder or an account alone is not a question yet.
    var isEmpty: Bool {
        var f = filters
        (f.account, f.folder) = (nil, nil)
        return text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && f == Filters()
    }
    private var query: SearchQuery {
        let c = Calendar.autoupdatingCurrent, f = filters
        return SearchQuery(
            text: text, account: f.account, label: f.folder?.label, from: f.from, to: f.to, since: f.since.map { Moment(c.startOfDay(for: $0)) },
            before: f.until.map { Moment(c.date(byAdding: .day, value: 1, to: c.startOfDay(for: $0))!) }, withFiles: f.files, unread: f.unread, flagged: f.flagged)
    }
    private func changed() {
        (extra, asked) = ([:], [:])
        turn += 1
        waiting?.cancel()
        waiting = Task {
            // Not for every letter of a word typed quickly.
            try? await Task.sleep(for: .milliseconds(90))
            if !Task.isCancelled { await run() }
        }
    }
    /// From the start, or the same results again after something changed.
    func run(again: Bool = false) async {
        // The core gives up an older search when a new one comes. What the person asked for must not lose to a refresh.
        if again && (busy || isEmpty) { return }
        turn += 1
        let mine = turn, core = mail.core, q = query
        guard !isEmpty else {
            (hits, gaps, next, hasMore, answered, busy) = ([:], [], nil, false, false, false)
            mail.show(found: [])
            return
        }
        busy = true
        let most = again ? max(Self.page, UInt32(hits.count)) : Self.page
        do {
            let p = try await away { try core.search(query: q, after: nil, most: most) }
            guard mine == turn else { return }
            busy = false
            guard let p else { return }
            hits = Dictionary(p.hits.map { ($0.message, $0) }) { a, _ in a }
            (next, hasMore, answered) = (p.next, p.next != nil, true)
            show()
            let g = try await away { try core.unsearched(account: q.account) }
            if mine == turn { gaps = g.filter { !$0.complete } }
        } catch {
            guard mine == turn else { return }
            busy = false
            mail.problem = error.words
        }
    }
    /// The next page, when the person comes near the end of the list.
    func more() {
        guard let after = next, !busy else { return }
        busy = true
        turn += 1
        let mine = turn, core = mail.core, q = query
        Task {
            let p = try? await away { try core.search(query: q, after: after, most: Self.page * 2) }
            guard mine == turn else { return }
            busy = false
            guard let p else { return }
            for h in p.hits { hits[h.message] = h }
            (next, hasMore) = (p.next, p.next != nil)
            show()
        }
    }
    private func show() {
        let late = extra.filter { hits[$0.key] == nil }.map { (message: $0.key, date: $0.value) }
        let l = (hits.values.map { (message: $0.message, date: $0.date) } + late).sorted { ($0.date, $0.message) > ($1.date, $1.message) }
        // Every message found has its own line, also two of one conversation. Conversations count from 1, so these
        // numbers belong to nothing else.
        mail.show(found: l.map { Entry(message: $0.message, date: $0.date, conversation: -$0.message) })
    }
    /// Lets an account's service look for what is not here yet.
    func ask(_ account: Int64) {
        var q = query
        q.account = account
        let core = mail.core, what = (text, filters)
        asked[account] = .waiting
        Task {
            do {
                let f = try await core.searchAtService(query: q, most: 200)
                let dates = try await away { try core.rows(messages: f.messages, label: nil).map { ($0.message, $0.date) } }
                guard what == (text, filters) else { return }
                let new = dates.filter { hits[$0.0] == nil && extra[$0.0] == nil }
                for (m, d) in new { extra[m] = d }
                asked[account] = f.problems.first.map { .failed($0.reason) } ?? .found(new.count)
                if !new.isEmpty { show() }
            } catch { if what == (text, filters) { asked[account] = .failed(error.words) } }
        }
    }

    /// What to look for inside the message that was opened.
    func words(in message: Int64) -> String {
        guard let h = hits[message], h.file == nil else { return "" }
        // Words that stand together are looked for together.
        var runs = [""], gap = ""
        for p in h.excerpt {
            if p.hit { runs[runs.count - 1] += (runs.last!.isEmpty ? "" : gap) + p.text; gap = "" } else if p.text.allSatisfy(\.isWhitespace) { gap = p.text } else { runs.append(""); gap = "" }
        }
        return runs.max { $0.count < $1.count } ?? ""
    }
}

// MARK: - Screen

#if os(macOS)
/// The search field over the list. Clicking it opens the search.
struct SearchButton: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        Button { mail.openSearch() } label: {
            HStack(spacing: 8) { Image(systemName: "magnifyingglass"); Text("Search"); Spacer() }
                .foregroundStyle(Color.ink3).padding(.horizontal, 10).frame(height: 30)
                .background(Color(nsColor: Theme.reading), in: .rect(cornerRadius: 8))
                .overlay { RoundedRectangle(cornerRadius: 8).stroke(Color.line) }.contentShape(.rect)
        }
        .buttonStyle(.plain).help("Search all mail (⌥⌘F)")
    }
}

/// The question: words and filters, across both panes.
struct SearchHeader: View {
    @Bindable var search: Searching
    @Environment(Mail.self) private var mail
    @FocusState private var typing: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 10) {
                Image(systemName: "magnifyingglass").font(.system(size: 15)).accessibilityHidden(true)
                TextField("Search", text: $search.text, prompt: Text("Search mail and attachments")).accessibilityLabel("Search").textFieldStyle(.plain).font(.system(size: 15)).focused($typing)
                    .onKeyPress(.downArrow) { mail.step(1); return .handled }
                    .onKeyPress(.upArrow) { mail.step(-1); return .handled }
                    .onSubmit { if mail.selected.isEmpty { mail.step(1) } }
                if search.text.contains(#/"[^"]+"/#) { Text("Exact phrase").font(.system(size: 12)).foregroundStyle(Color.ink3) }
                Button("Close Search", systemImage: "xmark.circle.fill") { mail.closeSearch() }
                    .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(Color.ink3).keyboardShortcut(.cancelAction).help("Close search (Esc)")
            }
            .padding(.horizontal, 12).frame(height: 38)
            .background(Color(nsColor: Theme.reading), in: .rect(cornerRadius: 10))
            .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.ink, lineWidth: 2) }
            HStack(spacing: 7) {
                accounts
                PeopleFilter(name: "From", hint: "Part of a name or address", text: $search.filters.from)
                PeopleFilter(name: "To", hint: "Part of a name or address", text: $search.filters.to)
                DateFilter(since: $search.filters.since, until: $search.filters.until)
                toggle("Has attachment", $search.filters.files)
                folders
                toggle("Unread", $search.filters.unread)
                toggle("Flagged", $search.filters.flagged)
            }
        }
        .padding(.horizontal, 16).padding(.vertical, 10)
        .background(Color(nsColor: Theme.list)).overlay(alignment: .bottom) { Divider() }
        .onAppear { typing = true }
        .onChange(of: mail.searchAgain) { typing = true }
    }
    private var accounts: some View {
        FilterMenu(name: "All accounts", value: search.filters.account.map { mail.look($0).name }, clear: { pick(nil) }) {
            ForEach(mail.accounts, id: \.id) { a in Button("\(mail.look(a.id).name), \(a.address)") { pick(a.id) } }
        }
    }
    private func pick(_ account: Int64?) {
        var f = search.filters
        f.account = account
        // A folder belongs to one account.
        if let own = f.folder?.account, own != account { f.folder = nil }
        search.filters = f
    }
    private var folders: some View {
        FilterMenu(name: "Folder", value: search.filters.folder?.name, clear: { search.filters.folder = nil }) {
            ForEach([("INBOX", "Inbox"), ("SENT", "Sent"), ("SPAM", "Spam"), ("TRASH", "Trash")], id: \.0) { l, n in
                Button(n) { search.filters.folder = .init(label: l, name: n, account: nil) }
            }
            ForEach(mail.accounts.filter { search.filters.account == nil || search.filters.account == $0.id }, id: \.id) { a in
                let own = mail.places.filter { $0.own && $0.account == a.id }
                if !own.isEmpty {
                    Section(mail.look(a.id).name) {
                        ForEach(own, id: \.label) { p in
                            Button(p.name) {
                                var f = search.filters
                                (f.account, f.folder) = (a.id, .init(label: p.label, name: p.name, account: a.id))
                                search.filters = f
                            }
                        }
                    }
                }
            }
        }
    }
    private func toggle(_ name: String, _ on: Binding<Bool>) -> some View {
        Button { on.wrappedValue.toggle() } label: { FilterLabel(name: name, value: nil, on: on.wrappedValue, opens: false) }
            .buttonStyle(.plain).accessibilityAddTraits(on.wrappedValue ? .isSelected : [])
    }
}

/// A filter as the header shows it: filled when it is in use.
private struct FilterLabel: View {
    let name: String
    let value: String?
    let on: Bool
    var opens = true
    var body: some View {
        HStack(spacing: 6) {
            if let value { Text("\(name): \(Text(value).fontWeight(.semibold))").lineLimit(1) } else { Text(name).fontWeight(on ? .semibold : .regular) }
            if on { Image(systemName: "xmark").font(.system(size: 9, weight: .bold)) } else if opens { Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)) }
        }
        .fixedSize(horizontal: value == nil, vertical: true)
        .font(.system(size: 13)).foregroundStyle(Color.ink).padding(.horizontal, 11).frame(height: 28)
        .background(Color(nsColor: on ? Theme.selection : Theme.reading), in: .rect(cornerRadius: 8))
        .overlay { if !on { RoundedRectangle(cornerRadius: 8).stroke(Color.line) } }.contentShape(.rect)
    }
}
/// Chosen from a menu. Once in use, a click removes it.
private struct FilterMenu<Items: View>: View {
    let name: String
    let value: String?
    let clear: () -> Void
    @ViewBuilder let items: Items
    var body: some View {
        if let value {
            Button(action: clear) { FilterLabel(name: name == "All accounts" ? "Account" : name, value: value, on: true) }
                .buttonStyle(.plain).help("Remove this filter").accessibilityLabel("\(name): \(value). Remove this filter")
        } else {
            Menu { items } label: { FilterLabel(name: name, value: nil, on: false) }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }
}
private struct PeopleFilter: View {
    let name: String, hint: String
    @Binding var text: String
    @State private var open = false
    @State private var typed = ""
    @FocusState private var typing: Bool
    var body: some View {
        let on = !text.isEmpty
        Button { if on { text = "" } else { typed = ""; open = true } } label: { FilterLabel(name: name, value: on ? text : nil, on: on) }
            .buttonStyle(.plain).help(on ? "Remove this filter" : "\(name)…")
            .popover(isPresented: $open, arrowEdge: .bottom) {
                HStack {
                    TextField(name, text: $typed, prompt: Text(hint)).accessibilityLabel(name).frame(width: 220).focused($typing).onSubmit(done)
                    Button("OK", action: done).keyboardShortcut(.defaultAction)
                }
                .padding(14).onAppear { typing = true }
            }
    }
    private func done() { open = false; text = typed.trimmingCharacters(in: .whitespaces) }
}
private struct DateFilter: View {
    @Binding var since: Date?
    @Binding var until: Date?
    @State private var open = false
    @State private var from = Date.now
    @State private var to = Date.now
    @State private var ends = false

    private var words: String? {
        func day(_ d: Date) -> String {
            Calendar.current.isDate(d, equalTo: .now, toGranularity: .year) ? d.formatted(.dateTime.month(.abbreviated).day()) : d.formatted(date: .abbreviated, time: .omitted)
        }
        return switch (since, until) {
        case (let a?, let b?): "\(day(a)) to \(day(b))"
        case (let a?, nil): "Since \(day(a))"
        case (nil, let b?): "Until \(day(b))"
        default: nil
        }
    }
    var body: some View {
        let on = words != nil
        Button { if on { (since, until) = (nil, nil) } else { open = true } } label: { FilterLabel(name: "Date", value: words, on: on) }
            .buttonStyle(.plain).help(on ? "Remove this filter" : "Date…")
            .popover(isPresented: $open, arrowEdge: .bottom) {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach([("Last 7 days", Calendar.Component.day, -7), ("Last 30 days", .day, -30), ("Last 12 months", .year, -1)], id: \.0) { name, c, n in
                        Button(name) { since = Calendar.current.date(byAdding: c, value: n, to: .now); open = false }.buttonStyle(.plain)
                    }
                    Divider()
                    DatePicker("Since", selection: $from, in: ...Date.now, displayedComponents: .date)
                    HStack { Toggle("Until", isOn: $ends); DatePicker("Until", selection: $to, displayedComponents: .date).labelsHidden().disabled(!ends) }
                    Button("Use These Dates") {
                        (since, until) = (ends ? min(from, to) : from, ends ? max(from, to) : nil)
                        open = false
                    }
                    .keyboardShortcut(.defaultAction)
                }
                .padding(16).frame(width: 260)
            }
    }
}

/// The results. They are drawn by the same list as all mail.
struct SearchResults: View {
    let search: Searching
    @Environment(Mail.self) private var mail
    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(count).fontWeight(.semibold).accessibilityAddTraits(.isHeader)
                Spacer()
                if !mail.listing.entries.isEmpty { Text("Newest first") }
            }
            .font(.system(size: 13)).foregroundStyle(Color.ink2).padding(.horizontal, 18).padding(.vertical, 9)
            ZStack {
                MessageTable(mail: mail, compact: mail.compactList)
                if search.isEmpty {
                    ContentUnavailableView("Search all your mail", systemImage: "magnifyingglass", description: Text("Type words, part of a word or a name. Use quotation marks for an exact phrase. Text inside PDF and Office attachments is found too."))
                } else if search.answered && mail.listing.entries.isEmpty { ContentUnavailableView("Nothing found", systemImage: "magnifyingglass") }
            }
            if !search.isEmpty && !search.gaps.isEmpty { ScrollView { gaps }.scrollBounceBehavior(.basedOnSize).frame(maxHeight: 230).fixedSize(horizontal: false, vertical: true) }
        }
        .background(Color(nsColor: Theme.list)).overlay(alignment: .bottom) { NoticeBar() }
        .navigationTitle("Search").navigationSubtitle("")
    }
    private var count: String {
        if search.isEmpty || !search.answered { return " " }
        let n = Int64(mail.listing.entries.count)
        return search.hasMore ? "More than \(n.formatted()) messages" : Words.count(n, "message", "messages")
    }
    private var gaps: some View {
        VStack(spacing: 8) {
            ForEach(search.gaps, id: \.account) { g in
                let name = mail.look(g.account).name, service = mail.serviceName(g.account)
                VStack(alignment: .leading, spacing: 8) {
                    let (title, text) = GapWords.of(g, name: name)
                    Text(title).fontWeight(.semibold)
                    Text(text).fixedSize(horizontal: false, vertical: true)
                    switch search.asked[g.account] {
                    case nil: Button("Search \(name) at \(service)") { search.ask(g.account) }
                    case .waiting?: HStack { ProgressView().controlSize(.small); Text("Asking \(service)") }
                    case .found(let n)?: Text(n == 0 ? "\(service) found nothing more." : "\(service) found \(Words.count(Int64(n), "more message", "more messages")).").fontWeight(.semibold)
                    case .failed(let why)?:
                        Text("\(service) could not be searched: \(why)").fixedSize(horizontal: false, vertical: true)
                        Button("Try Again") { search.ask(g.account) }
                    }
                }
                .font(.system(size: 13)).foregroundStyle(Color.needsText).padding(.horizontal, 14).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.needs, in: .rect(cornerRadius: 11))
            }
        }
        .padding(10)
    }
}
#endif

/// What a search cannot find yet, in words.
extension Unsearched {
    /// Nothing is still arriving. Only the text of older mail is not kept on this device.
    var onlyOlder: Bool { older > 0 && unknown + withoutText - older + toIndex + files == 0 }
}
enum GapWords {
    static func of(_ g: Unsearched, name: String) -> (String, String) {
        func day(_ m: Moment) -> String { m.date.formatted(date: .long, time: .omitted) }
        if g.unknown + g.withoutText + g.toIndex == 0 {
            return ("Attachments in \(name) are still being added to search",
                    g.filesUntil.map { "Files that arrived before \(day($0)) are not all included yet." } ?? "\(Words.count(g.files, "file is", "files are")) not included yet.")
        }
        let until = [g.withoutTextUntil, g.toIndexUntil].compactMap { $0 }.max()
        var l: [String] = []
        if g.unknown > 0 { l.append("\(Words.count(g.unknown, "older message has", "older messages have")) not arrived yet.") }
        if g.withoutText + g.toIndex > 0 { l.append(until.map { "Mail from before \(day($0)) may be found only by its subject and people." } ?? "The newest mail is still being added.") }
        return ("Mail in \(name) is still being added to search", l.joined(separator: " "))
    }
}
