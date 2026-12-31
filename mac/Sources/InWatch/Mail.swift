#if os(macOS)
import AppKit
#endif
import Bridge
import Network
import Observation
import SwiftUI

/// What the sidebar can show.
enum Spot: Hashable {
    /// No account means all of them. No label means all mail.
    case mail(account: Int64?, label: String?)
    case drafts
    case outbox
    case snoozed
    case search

    var label: String? { if case .mail(_, let l) = self { l } else { nil } }
    var account: Int64? { if case .mail(let a, _) = self { a } else { nil } }
}

/// How an account looks in this app. Kept in the database's settings.
struct Look: Equatable {
    var name: String
    var color: Int
    var tint: Theme.Tint { Theme.tints[color % Theme.tints.count] }
}

/// The conversation in the reading pane.
struct Opened: Equatable {
    var key: Int64
    var messages: [Message]
    var bodies: [Int64: Body] = [:]
    /// New times that messages propose, as they stand now.
    var proposals: [Int64: MeetingProposal] = [:]
    var expanded: Set<Int64>
    var pictures: Set<Int64> = []
}

/// The bar at the bottom of the list.
enum Notice: Equatable {
    case changed(String, [Change], id: Int)
    case sending(draft: Int64, to: String, until: Moment)
    case said(String, id: Int)
}

private final class Bell: Listener {
    let ring: @Sendable () -> Void
    init(_ ring: @escaping @Sendable () -> Void) { self.ring = ring }
    func changed() { ring() }
}

/// Microsoft renews a sign-in now and then. In order, so that the newest is the one that stays.
nonisolated final class Renewals: SecretKeeper {
    private let save: @MainActor (Int64, String) -> Void
    init(_ save: @escaping @MainActor (Int64, String) -> Void) { self.save = save }
    func keep(account: Int64, secret: String) {
        DispatchQueue.main.async { [save] in MainActor.assumeIsolated { save(account, secret) } }
    }
}

/// Runs a blocking call to the core away from the main thread.
@concurrent func away<T: Sendable>(_ work: @Sendable () throws -> T) async rethrows -> T { try work() }

struct AlreadyOpen: LocalizedError {
    var errorDescription: String? { "InWatch is already open in another copy. Use that one, or quit it first." }
}

@Observable final class Mail {
    /// On a phone the list and a message are never on screen together, and an answer has a screen of its own.
    #if os(macOS)
    static let sideBySide = true
    #else
    static let sideBySide = false
    #endif

    let core: Core
    let keys: Keys

    private(set) var accounts: [Account] = []
    private(set) var looks: [Int64: Look] = [:]
    private(set) var places: [Place] = []
    private(set) var senders: [Sender] = []
    private(set) var outgoing: [Outgoing] = []
    private(set) var aside: [SetAside] = []
    /// Why an account could not be started, such as a refused Keychain.
    private(set) var startProblems: [Int64: String] = [:]

    /// Sections and folders in the sidebar that the person has closed.
    var folded: Set<String> { Set((setting("sidebar.closed") ?? "").split(separator: "\n").map(String.init)) }
    func fold(_ key: String, closed: Bool) {
        var l = folded
        if closed { l.insert(key) } else { l.remove(key) }
        set("sidebar.closed", l.sorted().joined(separator: "\n"))
    }

    enum Screen { case mail, calendar }
    var screen = Screen.mail { didSet {
        guard screen != oldValue else { return }
        planner.reload()
        #if os(macOS)
        Menus.renew()
        #endif
    } }
    @ObservationIgnored private(set) var planner: Planner!
    var spot = Spot.mail(account: nil, label: "INBOX") { didSet { if spot != oldValue { if spot == .search { beforeSearch = oldValue }; showList() } } }
    @ObservationIgnored private(set) var searching: Searching!
    @ObservationIgnored private var beforeSearch: Spot?
    /// Grows when the search field should have the cursor again.
    private(set) var searchAgain = 0
    private(set) var snoozes: [SnoozeLine] = []
    var snoozePicker = false
    /// The rule being written.
    var rule: RuleDraft?
    var rulesChanged = 0
    var focus = Focus.focused { didSet { if focus != oldValue { showList() } } }
    var unreadOnly = false { didSet { if unreadOnly != oldValue { showList() } } }

    private(set) var listing = Listing()
    /// Grows whenever `listing` is a different list, and `fresh` whenever rows may read differently.
    private(set) var listed = 0
    private(set) var fresh = 0
    private(set) var listComplete = false
    @ObservationIgnored private var packed = Data()
    @ObservationIgnored private var asked = 0

    /// Conversations chosen in the list.
    private(set) var selected: Set<Int64> = []
    private(set) var opened: Opened?
    var chosenOutgoing: Int64?
    private(set) var notice: Notice?
    var problem: String?
    @ObservationIgnored private var notices = 0

    /// Messages being written that show in a window of their own, not in the reading pane.
    var inWindows: Set<Int64> = []
    var writings: [Int64: Writing] = [:]
    let arrivals = Arrivals()
    var addsFiles: Bool { !arrivals.isEmpty || writings.values.contains(where: \.sending) }
    /// When the time for Undo ends, by message.
    @ObservationIgnored var undoTimes: [Int64: Moment] = [:]
    /// Whether it may leave earlier because the app is about to stop. A time that the person chose is kept.
    func mayHurry(_ o: Outgoing) -> Bool { o.state == .queued && o.sendAt != nil && undoTimes[o.id] == o.sendAt }
    var openWindow: ((String, Int64?) -> Void)?
    var movePicker = false
    var finding = false
    /// Set by the menu, and taken back by the reading pane.
    var findStep = 0
    @ObservationIgnored private(set) var notifier: Notifier!

    @ObservationIgnored private var dirty = false
    @ObservationIgnored private var refreshing = false
    @ObservationIgnored private let network = NWPathMonitor()
    /// What the list shows in full, and the core's number for it. Nothing while the app has changed the list itself.
    @ObservationIgnored private var whole: (query: Query, version: Int64)?
    /// The longer part of the pause between two looks at the database.
    @ObservationIgnored private var resting: Task<Void, Never>?
    /// For whoever keeps a record of how syncing goes.
    @ObservationIgnored var refreshed: (() -> Void)?
    /// How fast each account's older mail comes in: when counting began, and what was left then.
    @ObservationIgnored private var pace: [Int64: (at: Date, headers: Int64, content: Int64)] = [:]

    init(folder: URL, keys: Keys, testServers: [String: String] = [:]) throws {
        self.keys = keys
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        // The voices for reading aloud may have made the folder first, open to everyone on this Mac.
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path)
        #if os(macOS)
        // Two copies of the app on one mailbox could both send the same message. The lock ends with the app.
        let lock = Darwin.open(folder.appending(path: "lock").path, O_CREAT | O_RDWR | O_CLOEXEC, 0o600)
        guard lock >= 0, flock(lock, LOCK_EX | LOCK_NB) == 0 else { throw AlreadyOpen() }
        #else
        // The key never leaves this phone, so a copy of the mail would be of no use on the next one.
        var (place, values) = (folder, URLResourceValues())
        values.isExcludedFromBackup = true
        try place.setResourceValues(values)
        #endif
        let file = folder.appending(path: "mail.db")
        let key = try keys.database(exists: FileManager.default.fileExists(atPath: file.path))
        let (stream, ring) = AsyncStream.makeStream(of: Void.self, bufferingPolicy: .bufferingNewest(1))
        core = try Core.open(path: file.path, key: key, testServers: testServers, listener: Bell { ring.yield() })
        try readAll()
        core.keepSecrets(keeper: Renewals { [weak self] account, secret in
            guard let self, self.accounts.contains(where: { $0.id == account }) else { return }
            do { try self.keys.save(secret: secret, of: account) } catch { problem = "A renewed sign-in could not be saved: \(error.words)" }
        })
        // Before the accounts start, because each of them has it read its calendars.
        planner = Planner(mail: self)
        for a in accounts { start(a) }
        searching = Searching(self)
        showList()
        #if os(iOS)
        // A test can ask for real notifications.
        let quiet = !testServers.isEmpty && ProcessInfo.processInfo.environment["INWATCH_DEMO_NOTES"] == nil
        #else
        let quiet = !testServers.isEmpty
        #endif
        notifier = Notifier(mail: self, demo: quiet)
        Task { [weak self] in
            for await _ in stream {
                guard let self else { return }
                let took = await ContinuousClock().measure { await self.refresh() }
                // During a first sync the database changes all the time. Leave most of it to the person.
                try? await Task.sleep(for: max(.milliseconds(150), took * 4))
                // And most of the processor to other apps, as long as nobody clicks or types here.
                let rest = Task { _ = try? await Task.sleep(for: min(took * 15, .seconds(5))) }
                self.resting = rest
                await rest.value
            }
        }
        #if os(macOS)
        NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .keyDown]) { [weak self] e in
            self?.hurry()
            return e
        }
        #endif
        network.pathUpdateHandler = { [weak self] p in
            if p.status == .satisfied { Task { @MainActor in self?.core.checkNow() } }
        }
        network.start(queue: .global())
        #if os(macOS)
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.core.checkNow() }
        }
        #endif
    }

    /// Shows an error to the person instead of dropping it.
    @discardableResult func attempt<T>(_ work: () throws -> T) -> T? {
        do { return try work() } catch { problem = error.words; return nil }
    }

    // MARK: Accounts

    private func readAll() throws {
        accounts = try core.accounts()
        places = try core.places()
        senders = try core.senders()
        outgoing = try core.outbox()
        try readLooks()
    }
    private func readLooks() throws {
        for (i, a) in accounts.enumerated() where looks[a.id] == nil {
            let name = setting("account.\(a.id).name") ?? Self.usualName(a.address)
            let color = setting("account.\(a.id).color").flatMap(Int.init) ?? i
            looks[a.id] = Look(name: name, color: color)
        }
    }
    static func usualName(_ address: String) -> String {
        let domain = address.split(separator: "@").last.map(String.init) ?? address
        if ["gmail.com", "googlemail.com"].contains(domain) { return "Gmail" }
        if ["icloud.com", "me.com", "mac.com"].contains(domain) { return "iCloud" }
        return domain.split(separator: ".").first.map { $0.prefix(1).uppercased() + $0.dropFirst() } ?? address
    }
    func service(_ a: Account) -> Service { Service(rawValue: a.provider) ?? .google }
    func service(of account: Int64) -> Service { accounts.first { $0.id == account }.map(service) ?? .google }
    /// "Google", "iCloud", or the domain of a service that has no name here.
    func serviceName(_ account: Int64) -> String {
        guard let a = accounts.first(where: { $0.id == account }) else { return "the mail service" }
        return service(a) != .other ? service(a).name : setting("account.\(a.id).service") ?? a.address.split(separator: "@").last.map(String.init) ?? Service.other.name
    }
    /// Whether the open message can be shown on Gmail's own page.
    var atGmail: Bool { opened?.messages.last.map { service(of: $0.account) == .google } ?? false }
    /// Lists whose messages were put away, so that the way back is to the Inbox.
    var putAway: Bool { spot == .snoozed || ["TRASH", "SPAM", "ARCHIVE"].contains(spot.label) }
    func look(_ account: Int64) -> Look { looks[account] ?? Look(name: "Account", color: 0) }
    func setLook(_ l: Look, for account: Int64) {
        looks[account] = l
        set("account.\(account).name", l.name)
        set("account.\(account).color", String(l.color))
        fresh += 1
    }
    /// The account that has an address, aliases included.
    func account(having address: String) -> Int64? {
        senders.first { $0.address.caseInsensitiveCompare(address) == .orderedSame }?.account
    }

    /// Accounts that were added without calendars.
    private(set) var mailOnly: Set<Int64> = []

    private func start(_ a: Account) {
        do {
            guard let registration = try service(a) == .other ? keys.servers(of: a.id) : keys.registration(service(a)), let secret = try keys.secret(of: a.id) else {
                startProblems[a.id] = "InWatch is not signed in to this account."
                return
            }
            try core.connect(account: a.id, registration: registration, secret: secret)
            if try service(a) == .other && registeredServers(registration: registration).calendars == nil { mailOnly.insert(a.id) } else { mailOnly.remove(a.id) }
            planner.reload()
            startProblems[a.id] = nil
        } catch {
            startProblems[a.id] = error.words
        }
    }
    func restart(_ a: Account) { start(a) }
    /// A phone stops the app soon after it leaves the screen. Nothing may be half done then.
    func pause() { for a in accounts { core.disconnect(account: a.id) } }
    func resume() {
        // The time in between says nothing about the pace.
        pace = [:]
        for a in accounts { start(a) }
    }
    /// The account is gone from the database. Everything on screen that belongs to it goes too.
    func forget(_ a: Account) {
        for (id, w) in writings where w.account == a.id { writings[id] = nil; inWindows.remove(id) }
        if rule?.account == a.id { rule = nil }
        beforeSearch = nil
        notice = nil
        looks[a.id] = nil
        startProblems[a.id] = nil
        mailOnly.remove(a.id)
        attempt { try readAll() }
        spot = .mail(account: nil, label: "INBOX")
        opened = nil
        showList()
        planner.reload()
        rulesChanged += 1
        attempt { try keys.remove(a.id) }
    }
    /// After a finished sign-in, for a new account or one that needed it again.
    func use(_ s: SignedIn, of service: Service) throws -> Int64 {
        let id = try core.addAccount(provider: service.rawValue, address: s.address)
        try keys.save(secret: s.secret, of: id)
        try readAll()
        if let a = accounts.first(where: { $0.id == id }) { start(a) }
        accounts = try core.accounts()
        return id
    }

    /// The same for an account with servers of its own.
    func use(_ s: Servers, password: String, called name: String?) throws -> Int64 {
        let id = try core.addAccount(provider: Service.other.rawValue, address: s.address)
        try keys.save(servers: serverRegistration(servers: s), of: id)
        try keys.save(secret: password, of: id)
        if let name { set("account.\(id).service", name) }
        try readAll()
        if let a = accounts.first(where: { $0.id == id }) { start(a) }
        accounts = try core.accounts()
        return id
    }

    var newFrom: Sender? {
        let saved = setting("new.from")
        return senders.first { "\($0.account)|\($0.address)" == saved } ?? senders.first { $0.main } ?? senders.first
    }
    func setNewFrom(_ s: Sender) { set("new.from", "\(s.account)|\(s.address)") }
    var compactList: Bool { setting("list.compact") == "yes" }
    /// What the button under a message does. Both answers are always in the toolbar and the menu.
    var repliesToAll: Bool { setting("reply.all") == "yes" }
    var warnsOfFile: Bool { setting("attachment.warn") != "no" }
    var undoSeconds: Int { setting("undo.seconds").flatMap(Int.init) ?? 10 }

    /// Those that changed since the start. Any change redraws every view that reads a setting, and an open menu can lose a tap to that.
    private var settings: [String: String] = [:]
    func setting(_ name: String) -> String? { settings[name] ?? noted(name) }
    func set(_ name: String, _ value: String) {
        settings[name] = value
        keep(name, value)
    }
    /// What InWatch only remembers for itself, such as the last reminder. No view may read it, because it would not hear of a change.
    /// Read once, because the list asks for some settings for every row.
    func noted(_ name: String) -> String? {
        if let v = notes[name] { return v }
        let v = (try? core.setting(name: name)) ?? nil
        notes[name] = .some(v)
        return v
    }
    func note(_ name: String, _ value: String) {
        notes[name] = .some(value)
        keep(name, value)
    }
    @ObservationIgnored private var notes: [String: String?] = [:]
    private func keep(_ name: String, _ value: String) {
        // One after the other, and not on the main thread: while much mail comes in, a write can wait a second for its turn.
        let before = keeping, core = core
        keeping = Task {
            await before?.value
            do { try await away { try core.setSetting(name: name, value: value) } } catch { problem = error.words }
        }
    }
    @ObservationIgnored private var keeping: Task<Void, Never>?
    /// Every setting is on the disk.
    func settled() async { await keeping?.value }

    /// The seconds until older mail is in, once the pace is known.
    func timeLeft(_ a: Account, headers: Bool) -> TimeInterval? {
        guard let p = pace[a.id] else { return nil }
        let left = headers ? a.headersLeft : a.contentLeft
        let done = (headers ? p.headers : p.content) - left
        let took = Date.now.timeIntervalSince(p.at)
        guard took > 10, done > 0 else { return nil }
        return Double(left) / (Double(done) / took)
    }

    // MARK: Following the database

    func refresh() async {
        let core = core, wantAside = accounts.contains { $0.setAside > 0 }
        typealias News = (accounts: [Account], places: [Place], senders: [Sender], outgoing: [Outgoing], aside: [SetAside], snoozes: [SnoozeLine])
        do {
            let n: News = try await away {
                (try core.accounts(), try core.places(), try core.senders(), try core.outbox(), wantAside ? try core.setAside() : [], try Snooze.lines(core))
            }
            if accounts != n.accounts { accounts = n.accounts }
            if places != n.places { places = n.places }
            if senders != n.senders { senders = n.senders }
            if outgoing != n.outgoing { outgoing = n.outgoing }
            if aside != n.aside { aside = n.aside }
            if snoozes != n.snoozes { snoozes = n.snoozes }
            await planner.load()
            for a in accounts {
                if a.complete && a.contentLeft == 0 {
                    pace[a.id] = nil
                } else if pace[a.id] == nil || pace[a.id]!.headers < a.headersLeft || pace[a.id]!.content < a.contentLeft {
                    pace[a.id] = (.now, a.headersLeft, a.contentLeft)
                }
            }
            try readLooks()
        } catch { problem = error.words }
        followSending()
        notifier.look()
        refreshed?()
        await loadWhole()
        fresh += 1
        rereadOpened()
    }

    private var query: Query? {
        guard case .mail(let account, let label) = spot else { return nil }
        return Query(account: account, label: label, focus: label == "INBOX" ? focus : .all, unreadOnly: unreadOnly)
    }
    /// The middle pane shows messages, and not drafts or the Outbox.
    var listsMail: Bool { spot != .drafts && spot != .outbox }
    /// Someone clicks, types or waits for something, so the next look at the database should not wait.
    func hurry() { resting?.cancel() }
    /// Another list: its first screen at once, the rest a moment later.
    private func showList() {
        asked += 1
        selected = []
        listComplete = false
        if spot == .snoozed { readSnoozes(); listComplete = true; return put(Snooze.listing(snoozes)) }
        if spot == .search {
            put(Listing())
            Task { await searching.run() }
            return
        }
        if let q = query, let d = attempt({ try core.conversations(query: q, limit: 60) }) { put(d) } else { put(Data()) }
        Task { await loadWhole() }
    }
    private func loadWhole() async {
        if spot == .snoozed { return put(Snooze.listing(snoozes)) }
        if spot == .search { return await searching.run(again: true) }
        guard let q = query else { return }
        let (core, mine) = (core, asked)
        let last = whole
        // Read before the list, so that a change in between is seen the next time.
        guard let (version, d) = try? await away({
            let v = try core.listVersion()
            return (v, last?.query == q && last?.version == v ? nil : try core.conversations(query: q, limit: 0))
        }), mine == asked else { return }
        listComplete = true
        guard let d else { return }
        if d != packed { put(d) }
        whole = (q, version)
    }
    private func put(_ d: Data) {
        whole = nil
        packed = d
        let now = Date.now
        listing = Listing(packed: d) { Words.heading($0, now: now) }
        listed += 1
    }
    private func put(_ l: Listing) {
        whole = nil
        packed = Data()
        guard l != listing else { return }
        listing = l
        listed += 1
    }
    /// What a search found, from new to old.
    func show(found: [Entry]) {
        guard spot == .search else { return }
        let now = Date.now
        listComplete = true
        put(Listing(entries: found) { Words.heading($0, now: now) })
        fresh += 1
    }
    func openSearch() {
        screen = .mail
        spot = .search
        searchAgain += 1
    }
    func closeSearch() { spot = beforeSearch ?? .mail(account: nil, label: "INBOX") }
    private func readSnoozes() { if let l = attempt({ try Snooze.lines(core) }), l != snoozes { snoozes = l } }

    // MARK: Choosing and reading

    func select(_ keys: Set<Int64>) {
        guard keys != selected else { return }
        selected = keys
        guard keys.count == 1, let i = listing.index(of: keys.first!) else {
            if keys.count != 1 { opened = nil }
            return
        }
        open(listing.entries[i])
    }
    /// Opens a message wherever it is, also when the list does not have it, or not yet.
    func show(message: Int64) {
        guard let l = attempt({ try core.conversation(message: message) }), let last = l.last else { return close() }
        let ids = Set(l.map(\.id)), key = listing.entries.first { ids.contains($0.message) }?.conversation ?? message
        selected = [key]
        if opened?.key == key { opened!.expanded.insert(message); readBodies() } else { open(Entry(message: message, date: last.date, conversation: key)) }
    }
    private func open(_ e: Entry) {
        guard opened?.key != e.conversation, let l = attempt({ try core.conversation(message: e.message) }), let last = l.last else { return }
        var o = Opened(key: e.conversation, messages: l, expanded: [last.id])
        // Everything not read yet is open too.
        o.expanded.formUnion(l.filter(\.unread).map(\.id))
        // A search may have found an older one.
        o.expanded.insert(e.message)
        opened = o
        kept = nil
        readBodies()
        Task {
            try? await Task.sleep(for: .milliseconds(700))
            guard opened?.key == e.conversation, kept != e.conversation else { return }
            let unread = opened!.messages.filter { $0.unread && opened!.expanded.contains($0.id) }.map(\.id)
            if !unread.isEmpty { change(unread, remove: ["UNREAD"]) }
        }
    }
    func toggle(_ message: Int64) {
        if opened?.expanded.remove(message) == nil { opened?.expanded.insert(message) }
        readBodies()
    }
    /// Opens the folded messages that have these words.
    func unfold(having words: String) {
        guard let o = opened else { return }
        for m in o.messages where !o.expanded.contains(m.id) {
            guard let b = (try? core.body(message: m.id)) ?? nil else { continue }
            let text = b.html.map { $0.replacing(#/<[^>]*>/#, with: "") } ?? b.text ?? ""
            if text.localizedCaseInsensitiveContains(words) { opened!.expanded.insert(m.id) }
        }
        readBodies()
    }
    func showPictures(_ message: Int64) { opened?.pictures.insert(message) }
    private func readBodies() {
        guard var o = opened else { return }
        for id in o.expanded where o.bodies[id] == nil { o.bodies[id] = (try? core.body(message: id)) ?? nil }
        // The calendar may say something new about these at any time.
        for id in o.expanded { o.proposals[id] = (try? core.proposal(message: id)) ?? nil }
        if o != opened { opened = o }
    }
    private func rereadOpened() {
        guard let o = opened, let first = o.messages.last, let l = try? core.conversation(message: first.id) else { return }
        if l.isEmpty { opened = nil; return }
        if l != o.messages {
            // New answers open by themselves. The rest stays as the person left it.
            let known = Set(o.messages.map(\.id))
            opened!.messages = l
            opened!.expanded.formUnion(l.map(\.id).filter { !known.contains($0) })
        }
        readBodies()
    }
    /// The next conversation down the list, or up.
    func step(_ by: Int) {
        guard listsMail, !listing.entries.isEmpty else { return }
        let at = selected.compactMap { listing.index(of: $0) }.max()
        let i = at.map { min(max($0 + by, 0), listing.entries.count - 1) } ?? 0
        select([listing.entries[i].conversation])
    }

    // MARK: Changing mail

    /// The messages the chosen conversations have in this list.
    private func targets() -> [Int64] {
        guard canChange else { return [] }
        if spot == .snoozed { return snoozes.filter { selected.contains($0.key) }.flatMap(\.messages) }
        let l = selected.isEmpty ? opened.map { [$0.messages.last!.id] } ?? [] : selected.compactMap { k in
            listing.index(of: k).map { listing.entries[$0].message } ?? (opened?.key == k ? opened?.messages.last?.id : nil)
        }
        return attempt { try l.flatMap { try core.conversationIn(message: $0, label: spot.label) } } ?? []
    }
    var canChange: Bool { listsMail && (!selected.isEmpty || opened != nil) }

    @discardableResult private func change(_ messages: [Int64], add: [String] = [], remove: [String] = []) -> [Change] {
        attempt { try core.change(messages: messages, add: add, remove: remove) } ?? []
    }
    /// For actions that take conversations out of the list. The next one is chosen, as in Outlook.
    private func take(_ what: String, add: [String] = [], remove: [String] = []) {
        take(what, targets()) { $0.change($1, add: add, remove: remove) }
    }
    /// `work` returns what `undo` needs. What goes beyond the labels is taken back by `undoing`.
    private func take(_ what: String, _ ids: [Int64], undoing: (() -> Void)? = nil, _ work: (Mail, [Int64]) -> [Change]) {
        let n = max(selected.count, 1)
        guard !ids.isEmpty else { return }
        let gone = selected
        var next: Int64?
        if let last = gone.compactMap({ listing.index(of: $0) }).max() {
            let e = listing.entries
            next = e[(last + 1)...].first?.conversation ?? e[..<last].last { !gone.contains($0.conversation) }?.conversation
        }
        let done = work(self, ids)
        guard !done.isEmpty || undoing != nil else { return }
        opened = nil
        selected = []
        reload()
        if Self.sideBySide, let next { select([next]) }
        say(.changed(n == 1 ? what : "\(n) conversations: \(what.prefix(1).lowercased() + what.dropFirst())", done, id: 0))
        undoMore = undoing
    }
    @ObservationIgnored private var undoMore: (() -> Void)?
    /// The first screen again right away, so that an action shows at once even in a huge list.
    private func reload() {
        if spot == .snoozed { readSnoozes(); return put(Snooze.listing(snoozes)) }
        if spot == .search { Task { await searching.run(again: true) }; return }
        guard let q = query else { return }
        asked += 1
        if listing.entries.count < 5000 {
            if let d = attempt({ try core.conversations(query: q, limit: 0) }) { put(d) }
        } else {
            Task { await loadWhole() }
        }
    }

    func apply(_ r: MailRule, to messages: [Int64]) {
        let done = change(messages, add: r.add, remove: r.remove)
        guard !done.isEmpty else { return }
        reload()
        say(.changed("Rule applied to \(Words.count(Int64(messages.count), "message", "messages"))", done, id: 0))
    }
    /// The same key brings back what was put away.
    func archive() { if putAway { toInbox() } else { take("Archived", remove: ["INBOX"]) } }
    func trash() { take("Deleted", add: ["TRASH"], remove: ["INBOX", "SPAM"]) }
    func junk() { take("Moved to Spam", add: ["SPAM"], remove: ["INBOX"]) }
    func toInbox() {
        if spot == .snoozed { return wake() }
        take("Moved to Inbox", add: ["INBOX"], remove: ["TRASH", "SPAM"])
    }
    /// Only what is in the Inbox leaves it. A message found elsewhere is snoozed by itself.
    func snooze(until: Moment) {
        guard until > .now else { problem = "Choose a time that has not passed."; return }
        var ids = targets()
        let before = snoozes.filter { selected.contains($0.key) }
        if spot != .snoozed {
            let inbox = attempt { try ids.filter { try core.conversationIn(message: $0, label: "INBOX").contains($0) } } ?? []
            ids = inbox.isEmpty ? chosenMessages : inbox
        }
        let again: (() -> Void)? = spot == .snoozed ? { [weak self] in self?.restore(before) } : nil
        take("Snoozed until \(Words.planned(until.date))", ids, undoing: again) { m, ids in m.attempt { try m.core.snooze(messages: ids, until: until) } ?? [] }
        readSnoozes()
    }
    private func wake() {
        let before = snoozes.filter { selected.contains($0.key) }
        take("Moved to Inbox", before.flatMap(\.messages), undoing: { [weak self] in self?.restore(before) }) { m, ids in
            m.attempt { try m.core.wake(messages: ids) }
            return []
        }
    }
    private func restore(_ l: [SnoozeLine]) {
        for s in l { attempt { try core.snooze(messages: s.messages, until: s.until) } }
        readSnoozes()
    }
    /// The one message each chosen line stands for.
    private var chosenMessages: [Int64] { selected.compactMap { k in listing.index(of: k).map { listing.entries[$0].message } } }
    func move(to p: Place) {
        // A folder in the person's mind: it leaves where it was.
        let from = spot.label.flatMap { l in places.first { $0.label == l && $0.own } }.map(\.label)
        take("Moved to \(p.name)", add: [p.label], remove: (["INBOX", "TRASH", "SPAM"] + [from].compactMap { $0 }).filter { $0 != p.label })
    }
    /// Folders for the chosen mail. A folder belongs to one account.
    var moveTargets: [Place] {
        let chosen = selected.compactMap { k in listing.index(of: k).map { listing.entries[$0].message } }
        let of = Set((try? core.rows(messages: chosen, label: spot.label))?.map(\.account) ?? []).union(chosen.isEmpty ? opened.map { [$0.messages[0].account] } ?? [] : [])
        guard of.count == 1 else { return [] }
        return places.filter { $0.own && $0.account == of.first && $0.label != spot.label }
    }
    func mark(unread: Bool) {
        let ids = unread ? selected.compactMap { k in listing.index(of: k).map { listing.entries[$0].message } } : targets()
        guard !ids.isEmpty else { return }
        #if os(macOS)
        // The message stays open beside the list, and unread until the person comes back to it.
        kept = unread ? opened?.key : nil
        #else
        if unread { opened = nil }
        #endif
        change(ids, add: unread ? ["UNREAD"] : [], remove: unread ? [] : ["UNREAD"])
        rereadOpened()
        fresh += 1
    }
    /// The open conversation, when the person marked it unread while reading it.
    private var kept: Int64?
    /// Not for one that was just opened, which is marked as read in a moment.
    var keptUnread: Bool { opened.map { $0.key == kept && $0.messages.contains(where: \.unread) } ?? false }
    var flagged: Bool { opened?.messages.contains(where: \.flagged) ?? false }
    func flag() {
        guard listsMail, let o = opened else { return }
        let on = o.messages.filter(\.flagged).map(\.id)
        if on.isEmpty { change([o.messages.last!.id], add: ["STARRED"]) } else { change(on, remove: ["STARRED"]) }
        rereadOpened()
        fresh += 1
    }
    /// For a swipe or a menu on a row that need not be the chosen one.
    func act(on conversation: Int64, _ action: () -> Void) {
        if !selected.contains(conversation) { select([conversation]) }
        action()
    }

    /// The same where a message opens on a screen of its own: the rows are acted on without being opened and read.
    func swipe(_ conversations: Set<Int64>, _ action: () -> Void) {
        opened = nil
        selected = conversations
        action()
        selected = []
    }
    /// A flag belongs to the message that the row stands for. Taking it off takes it off all of them.
    func flagChosen(_ on: Bool) {
        change(on ? chosenMessages : targets(), add: on ? ["STARRED"] : [], remove: on ? [] : ["STARRED"])
        fresh += 1
    }
    /// The message is no longer on screen.
    func close() { opened = nil; selected = [] }

    // MARK: Notices and undo

    func say(_ n: Notice) {
        notices += 1
        undoMore = nil
        let id = notices
        switch n {
        case .changed(let s, let c, _): notice = .changed(s, c, id: id)
        case .said(let s, _): notice = .said(s, id: id)
        case .sending: notice = n; return
        }
        if case .changed(let s, _, _) = notice { AccessibilityNotification.Announcement("\(s). Undo is available.").post() }
        let shown = notice
        Task {
            try? await Task.sleep(for: .seconds(n.isChange ? 8 : 4))
            if notice == shown { notice = nil }
        }
    }
    func dismissNotice() { notice = nil }
    var canUndo: Bool { if case .said? = notice { false } else { notice != nil } }
    func undo() {
        switch notice {
        case .changed(_, let c, _)?:
            if !c.isEmpty { attempt { try core.undo(changes: c) } }
            undoMore?()
            undoMore = nil
            notice = nil
            readSnoozes()
            reload()
            fresh += 1
            rereadOpened()
        case .sending(let id, _, _)?: takeBack(id)
        default: break
        }
    }

    // MARK: Writing

    /// Drafts that answer the conversation in the reading pane.
    var answers: [Outgoing] {
        guard let m = opened?.messages.last else { return [] }
        return outgoing.filter { $0.state == .draft && $0.account == m.account && $0.draft.thread == m.thread && !inWindows.contains($0.id) }
    }
    func readOutgoing() { if let l = attempt({ try core.outbox() }), l != outgoing { outgoing = l } }

    func writing(_ id: Int64) -> Writing? {
        if let w = writings[id] { w.closed = false; return w }
        guard let o = attempt({ try core.outgoing(id: id) }) ?? nil, o.state == .draft else { return nil }
        let w = Writing(o, mail: self)
        writings[id] = w
        return w
    }
    func newMessage(to: [Address] = [], subject: String = "", text: String = "") {
        guard let from = newFrom else { problem = "Add an account first."; return }
        let draft = Draft(
            from: Address(name: from.name, address: from.address), to: to, cc: [], bcc: [], subject: subject, text: "",
            html: Pages.fresh(signature: from.signature, text: text), inReplyTo: nil, references: [], thread: nil)
        guard let id = attempt({ try core.newDraft(account: from.account, draft: draft) }) else { return }
        showWindow(id)
    }
    func showWindow(_ id: Int64) {
        inWindows.insert(id)
        readOutgoing()
        openWindow?("write", id)
    }
    func answer(_ how: Answer, to message: Message? = nil) {
        guard listsMail, let m = message ?? opened?.messages.last else { return }
        guard let body = attempt({ try core.body(message: m.id) }) ?? nil else {
            problem = "This message is still being downloaded. Please try again in a moment."
            return
        }
        guard let id = attempt({ try core.answer(message: m.id, how: how) }) ?? nil,
              var d = (attempt { try core.outgoing(id: id) } ?? nil)?.draft
        else { problem = "This message cannot be answered yet."; return }
        let from = senders.first { $0.account == m.account && $0.address.caseInsensitiveCompare(d.from.address) == .orderedSame }
        let signature = from.map { how == .forward || signsReplies($0) ? $0.signature : "" } ?? ""
        d.html = Pages.answer(to: m, body: body, how: how, signature: signature)
        attempt { try core.saveDraft(id: id, draft: d) }
        if how == .forward || !Self.sideBySide { showWindow(id) } else { readOutgoing() }
        guard how == .forward || body.html?.contains("cid:") == true else { return }
        arrivals.add(to: id) { [self] in
            defer { writings[id]?.readFiles() }
            do { try await core.copyAttachments(message: m.id, draft: id, onlyInline: how != .forward) } catch {
                problem = "Not every attachment could be added: \(error.words)"
                return false
            }
            return true
        }
    }

    func readSenders() { if let l = attempt({ try core.senders() }), l != senders { senders = l } }
    func signsReplies(_ s: Sender) -> Bool { setting("signature.\(s.account).\(s.address).replies") != "no" }
    func setSignsReplies(_ s: Sender, _ on: Bool) { set("signature.\(s.account).\(s.address).replies", on ? "yes" : "no") }

    func sent(_ id: Int64, to: String, at: Moment?) {
        writings[id] = nil
        inWindows.remove(id)
        readOutgoing()
        if let at { say(.said("Will be sent \(Words.planned(at.date))", id: 0)) } else {
            let until = outgoing.first { $0.id == id }?.sendAt ?? .now
            notice = .sending(draft: id, to: to, until: until)
            AccessibilityNotification.Announcement("Sending. Undo is available.").post()
        }
    }
    private func followSending() {
        guard case .sending(let id, let to, _)? = notice else { return }
        guard let o = try? core.outgoing(id: id) else { notice = nil; return }
        switch o.state {
        case .confirmed: say(.said("Sent to \(to)", id: 0))
        case .failed, .uncertain: say(.said("Not sent. See the Outbox.", id: 0))
        case .draft: notice = nil
        default: break
        }
    }
    /// Back to a draft, open for writing again.
    func takeBack(_ id: Int64) {
        if case .sending(id, _, _)? = notice { notice = nil }
        switch attempt({ try core.takeBack(id: id) }) {
        case .done?:
            readOutgoing()
            if !Self.sideBySide || !answers.contains(where: { $0.id == id }) { showWindow(id) }
        case .checking?: say(.said("Checking whether it was already sent", id: 0))
        case .alreadySent?: say(.said("It was already sent", id: 0))
        case nil: break
        }
        readOutgoing()
    }
    /// What needs the person, for the amber number.
    var needing: [Outgoing] { outgoing.filter { $0.needsPerson(self) } }
}

extension Notice {
    fileprivate var isChange: Bool { if case .changed = self { true } else { false } }
}

extension Outgoing {
    func needsPerson(_ m: Mail) -> Bool {
        switch state {
        case .failed, .uncertain: true
        case .queued, .submitting: (sendAt ?? 0) < .now && m.accounts.first { $0.id == account }?.sendProblem != nil
        default: false
        }
    }
}
