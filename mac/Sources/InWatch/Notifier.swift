#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Bridge
import UserNotifications

/// Tells the person about new mail, coming events and messages that could not be sent, also when no window is in front.
final class Notifier: NSObject, UNUserNotificationCenterDelegate {
    enum Kind: Equatable {
        case mail(conversation: Int64, message: Int64)
        case several(account: Int64)
        case back(message: Int64)
        case unsent(Int64)
        case event(CalendarEvent)
    }
    struct Note: Equatable {
        let kind: Kind
        let title: String
        var subtitle = ""
        var text = ""
    }
    /// What to notify about for each account.
    enum Choice: String, CaseIterable {
        case focused, all, none
        var words: String { self == .focused ? "Focused mail" : self == .all ? "All mail" : "None" }
    }

    /// In demo mode nothing reaches the Mac's own notifications. The notes are only kept here.
    let demo: Bool
    private(set) var notes: [Note] = []
    private unowned let mail: Mail
    /// The newest message already seen in each account. Older mail that comes in during a first sync is not news.
    private(set) var newest: [Int64: (id: Int64, date: Int64)] = [:]
    private var told: Set<Int64> = []
    private var asked = false
    private var icon: String?
    private var reminding: Task<Void, Never>?
    /// Events in notifications, to open them again.
    private var reminded: [String: CalendarEvent] = [:]

    init(mail: Mail, demo: Bool) {
        (self.mail, self.demo) = (mail, demo)
        super.init()
        if !demo {
            let center = UNUserNotificationCenter.current()
            center.delegate = self
            center.setNotificationCategories([UNNotificationCategory(identifier: "join", actions: [UNNotificationAction(identifier: "join", title: "Join", options: .foreground)], intentIdentifiers: [])])
        }
        reminding = Task { [weak self] in
            while !Task.isCancelled {
                await self?.remind()
                try? await Task.sleep(for: .seconds(5))
            }
        }
        // What was already waiting when the app opened shows in the Outbox.
        told = Set(mail.needing.map(\.id))
    }

    private static var inFront: Bool {
        #if os(macOS)
        NSApp.isActive
        #else
        UIApplication.shared.applicationState == .active
        #endif
    }

    func look() {
        let count = mail.places.filter { $0.label == "INBOX" }.reduce(0) { $0 + $1.unread }
        let label = mail.dockCount && count > 0 ? "\(count)" : nil
        if label != icon {
            icon = label
            #if os(macOS)
            NSApp.dockTile.badgeLabel = label
            #else
            if !demo { UNUserNotificationCenter.current().setBadgeCount(label == nil ? 0 : Int(count)) }
            #endif
        }

        let needing = mail.needing
        for o in needing where told.insert(o.id).inserted {
            let to = (o.draft.to + o.draft.cc + o.draft.bcc).first?.short ?? "nobody"
            post(Note(kind: .unsent(o.id), title: "Not sent", subtitle: "To \(to): \(o.draft.subject.isEmpty ? "No subject" : o.draft.subject)", text: "Open the Outbox to see what to do."))
        }
        told.formIntersection(needing.map(\.id))

        back()
        // The newest mail comes first. Once some of it is here, the rest of a long first download is older, and new mail is news.
        for a in mail.accounts where a.messages > 0 && (a.headersLeft == 0 || a.messages - a.headersLeft >= 200) { news(a) }
    }
    /// Snoozed messages that came back since the last look, also while InWatch was starting.
    private func back() {
        guard let last = mail.setting("snooze.told").flatMap(Moment.init) else { mail.set("snooze.told", "\(Moment.now)"); return }
        guard let l = try? mail.core.woken(since: last), let newest = l.map(\.until).max() else { return }
        mail.set("snooze.told", "\(newest)")
        // One for a conversation, even if several of its messages were snoozed.
        var seen: Set<Int64> = []
        let new = l.map(\.message).filter { m in seen.insert((try? mail.core.conversation(message: m))?.map(\.id).min() ?? m).inserted }
        let rows = ((try? mail.core.rows(messages: new, label: "INBOX")) ?? []).filter { mail.notifies($0.account) != .none }
        if rows.count > 3 { return post(Note(kind: .several(account: rows[0].account), title: "\(rows.count) snoozed messages are back")) }
        for r in rows {
            post(Note(kind: .back(message: r.message), title: r.from.short, subtitle: r.subject.isEmpty ? "No subject" : r.subject, text: "Back from snooze"))
        }
    }
    private func news(_ a: Account) {
        let choice = mail.notifies(a.id)
        let q = Query(account: a.id, label: "INBOX", focus: choice == .focused ? .focused : .all, unreadOnly: false)
        guard let d = try? mail.core.conversations(query: q, limit: 30) else { return }
        let l = Listing(packed: d) { _ in ("", 0) }.entries
        let top = (id: l.map(\.message).max() ?? 0, date: l.map(\.date).max() ?? 0)
        guard let seen = newest[a.id] ?? before(a) else { self.seen(top, a); return }
        self.seen((max(seen.id, top.id), max(seen.date, top.date)), a)
        guard choice != .none else { return }
        let new = Self.new(l, after: seen, now: .now)
        let rows = new.isEmpty ? [] : ((try? mail.core.rows(messages: new.map(\.message), label: "INBOX")) ?? []).filter { $0.unread && !$0.own }
        if rows.count > 3 { return post(Note(kind: .several(account: a.id), title: "\(rows.count) new conversations", subtitle: mail.look(a.id).name)) }
        for r in rows {
            guard let e = new.first(where: { $0.message == r.message }) else { continue }
            let subject = r.subject.isEmpty ? "No subject" : r.subject
            post(Note(kind: .mail(conversation: e.conversation, message: r.message), title: r.from.short, subtitle: subject, text: mail.notifiesText ? r.snippet : ""))
        }
    }

    private func seen(_ n: (id: Int64, date: Int64), _ a: Account) {
        if let o = newest[a.id], o == n { return }
        newest[a.id] = n
        #if os(iOS)
        mail.set("account.\(a.id).seen", "\(n.id) \(n.date)")
        #endif
    }
    /// iOS often ends the app and starts it again to look for mail. What came in between is news, unless the person
    /// has just opened the app and sees it there.
    private func before(_ a: Account) -> (id: Int64, date: Int64)? {
        #if os(iOS)
        guard UIApplication.shared.applicationState == .background else { return nil }
        let p = (mail.setting("account.\(a.id).seen") ?? "").split(separator: " ").compactMap { Int64($0) }
        return p.count == 2 ? (p[0], p[1]) : nil
        #else
        nil
        #endif
    }

    /// What came after the last look. A message moved here, or fetched late from years ago, is new to this Mac but
    /// has an old date. A few minutes are allowed, because mail does not always come in order.
    static func new(_ l: [Entry], after seen: (id: Int64, date: Int64), now: Moment) -> [Entry] {
        l.filter { $0.message > seen.id && $0.date > max(seen.date - 600_000, now - 86_400_000) }
    }

    /// Reminders since the last look, which may have been before the Mac slept or InWatch was closed.
    private func remind() async {
        guard mail.planner?.calendars.isEmpty == false else { return }
        let now = Moment.now, core = mail.core, zone = mail.planner.zone.identifier
        // Starts here the first time, and again if the clock was set back.
        guard let last = mail.setting("calendar.reminded").flatMap(Moment.init), last <= now else { mail.set("calendar.reminded", "\(now)"); return }
        guard let l = try? await away({ try core.eventReminders(from: max(last, now - 86_400_000), to: now, zone: zone) }) else { return }
        mail.set("calendar.reminded", "\(now)")
        guard mail.reminds else { return }
        var seen: Set<String> = []
        for r in l {
            let e = r.event
            // An event that is over needs no reminder, and one meeting on two calendars needs only one.
            guard e.ends > now, !e.off, seen.insert("\(e.starts) \(e.title)").inserted else { continue }
            post(Note(kind: .event(e), title: e.title, subtitle: mail.planner.when(e, mail.planner.zone), text: e.joinUrl == nil ? e.fields.place : ""))
        }
    }

    private func post(_ n: Note) {
        notes.append(n)
        if demo { return }
        let c = UNMutableNotificationContent()
        (c.title, c.subtitle, c.body, c.sound) = (n.title, n.subtitle, n.text, .default)
        let id: String
        switch n.kind {
        case .mail(let key, let m): id = "mail \(key) \(m)"
        case .several(let a): id = "several \(a)"
        case .back(let m): id = "back \(m)"
        case .unsent(let o): id = "unsent \(o)"
        case .event(let e):
            id = "event \(e.starts) \(e.at.hashValue)"
            reminded[id] = e
            if e.joinUrl?.hasPrefix("https://") == true { c.categoryIdentifier = "join" }
        }
        let first = !asked
        asked = true
        Task {
            let center = UNUserNotificationCenter.current()
            // Asks the person once, when there is first something to tell.
            if first { _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge]) }
            try? await center.add(UNNotificationRequest(identifier: id, content: c, trigger: nil))
        }
    }
    // Not the async forms of these two: they answer the system on another thread, and UIKit then ends the app.
    nonisolated func userNotificationCenter(_: UNUserNotificationCenter, willPresent n: UNNotification, withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void) {
        // Mail that comes in while the person looks at the list needs no banner. An unsent message and an event always do.
        let always = n.request.identifier.hasPrefix("unsent") || n.request.identifier.hasPrefix("event")
        nonisolated(unsafe) let done = done
        Self.onMain { done(Self.inFront && !always ? [.list] : [.banner, .list, .sound]) }
    }
    nonisolated func userNotificationCenter(_: UNUserNotificationCenter, didReceive r: UNNotificationResponse, withCompletionHandler done: @escaping () -> Void) {
        let id = r.notification.request.identifier, join = r.actionIdentifier == "join"
        nonisolated(unsafe) let done = done
        Self.onMain {
            if join, let u = self.reminded[id]?.joinUrl.flatMap(URL.init) { Links.open(u) } else { self.open(id) }
            done()
        }
    }
    private nonisolated static func onMain(_ run: @escaping @MainActor () -> Void) {
        if Thread.isMainThread { MainActor.assumeIsolated(run) } else { DispatchQueue.main.async(execute: run) }
    }
    func open(_ id: String) {
        let p = id.split(separator: " ")
        #if os(macOS)
        NSApp.activate()
        #endif
        // Last, because the window shows what is open by then.
        defer { mail.openWindow?("main", nil) }
        guard p.count > 1, let n = Int64(p[1]) else { return }
        mail.screen = p[0] == "event" ? .calendar : .mail
        #if os(iOS)
        // There is room for one thing only.
        if p[0] != "event" { mail.close(); mail.chosenOutgoing = nil }
        #endif
        switch p[0] {
        case "unsent": mail.spot = .outbox; mail.chosenOutgoing = n
        case "event": if let e = reminded[id] { mail.planner.find(e) } else { mail.planner.go(to: n.date) }
        case "several": mail.spot = .mail(account: n, label: "INBOX")
        default:
            mail.spot = .mail(account: nil, label: "INBOX")
            mail.focus = .all
            mail.unreadOnly = false
            // A snoozed message is known by its own number, new mail by its conversation as well.
            mail.show(message: p.last.flatMap { Int64($0) } ?? n)
        }
    }
}

extension Mail {
    func notifies(_ account: Int64) -> Notifier.Choice { setting("account.\(account).notify").flatMap(Notifier.Choice.init) ?? .focused }
    var notifiesText: Bool { setting("notify.text") != "no" }
    var reminds: Bool { setting("notify.events") != "no" }
    var dockCount: Bool { setting("dock.count") != "no" }
}
