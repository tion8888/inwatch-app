import AppKit
import Bridge

/// Uses the app as a person does, in demo mode only: finds a control by the name it has for a screen reader,
/// and clicks where it is drawn. Nothing here changes the app's state in any other way.
@MainActor struct ClickCheck {
    struct Control { let role: String, name: String, value: String, frame: NSRect; let window: NSWindow; var element: AnyObject? }
    let mail: Mail
    let window: NSWindow

    /// Everything on screen in a window, from top to bottom.
    static func controls(_ w: NSWindow, unnamed: Bool = false) -> [Control] {
        var found: [Control] = []
        // Asked by selector, because SwiftUI's own elements do not declare the protocol.
        func walk(_ e: AnyObject, _ depth: Int) {
            guard depth < 60 else { return }
            let label = Self.text(e, "accessibilityLabel") ?? ""
            let title = Self.text(e, "accessibilityTitle") ?? ""
            let v = Self.value(e)
            let value = (v as? String) ?? (v as? NSNumber)?.stringValue ?? ""
            let r = e.accessibilityRole?()?.rawValue ?? "", f = w.convertFromScreen(e.accessibilityFrame?() ?? .zero)
            let kids = e.accessibilityChildren?() ?? []
            let name = label.isEmpty ? title.isEmpty ? r == "AXStaticText" ? value : "" : title : label
            if unnamed || !name.isEmpty, f.width > 0, f.height > 0 { found.append(Control(role: r, name: name, value: value, frame: f, window: w, element: e)) }
            for c in kids { walk(c as AnyObject, depth + 1) }
        }
        walk(w, 0)
        // A list gives a screen reader its rows only when that asks for them.
        func tables(_ v: NSView) -> [NSTableView] { (v as? NSTableView).map { [$0] } ?? v.subviews.flatMap(tables) }
        for t in w.contentView.map(tables) ?? [] {
            let l = t.rows(in: t.visibleRect)
            for i in l.lowerBound..<l.upperBound {
                guard let v = t.rowView(atRow: i, makeIfNecessary: false) else { continue }
                var names: [String] = []
                func words(_ e: Any, _ d: Int) {
                    guard d < 30 else { return }
                    let e = e as AnyObject
                    let n = [Self.text(e, "accessibilityLabel"), Self.text(e, "accessibilityTitle"), Self.value(e) as? String].compactMap { $0 }.first { !$0.isEmpty }
                    if let n { names.append(n) } else { for c in e.accessibilityChildren?() ?? [] { words(c, d + 1) } }
                }
                for c in v.subviews { words(c, 0) }
                found.append(Control(role: "row", name: names.joined(separator: " "), value: t.isRowSelected(i) ? "selected" : "", frame: v.convert(v.bounds, to: nil), window: w))
            }
        }
        return found.sorted { ($0.frame.maxY, -$0.frame.minX) > ($1.frame.maxY, -$1.frame.minX) }
    }
    /// SwiftUI gives its rows and controls names only once somebody asks the app for them from outside, as VoiceOver and
    /// tools that move windows do. Without any of these on a Mac, the check would find nothing. So the app asks itself,
    /// which changes no setting of the Mac. Returns false if there are still no names.
    static func nameEverything(in w: NSWindow) async -> Bool {
        func tables(_ v: NSView) -> [NSTableView] { (v as? NSTableView).map { [$0] } ?? v.subviews.flatMap(tables) }
        func named(_ e: AnyObject, _ d: Int) -> Bool { text(e, "accessibilityLabel")?.isEmpty == false || d < 30 && (e.accessibilityChildren?() ?? []).contains { named($0 as AnyObject, d + 1) } }
        func ready() -> Bool {
            w.contentView.map(tables)?.contains { t in
                let l = t.rows(in: t.visibleRect)
                return !(t is MessageTable.Table) && (l.lowerBound..<l.upperBound).contains { t.rowView(atRow: $0, makeIfNecessary: false)?.subviews.contains { named($0, 0) } == true }
            } == true
        }
        func wait() async -> Bool {
            let since = ContinuousClock.now
            while !ready(), .now - since < .seconds(3) { try? await Task.sleep(for: .milliseconds(50)) }
            return ready()
        }
        var role: CFTypeRef?
        _ = AXUIElementCopyAttributeValue(AXUIElementCreateApplication(getpid()), kAXRoleAttribute as CFString, &role)
        if await wait() { return true }
        // What VoiceOver sets in an app when it begins.
        let set = NSSelectorFromString("accessibilitySetValue:forAttribute:")
        if NSApp.responds(to: set) { _ = NSApp.perform(set, with: true as NSNumber, with: "AXEnhancedUserInterface") }
        return await wait()
    }
    /// SwiftUI answers some of these with styled text, although a plain one is declared. Taking that as a string throws.
    private static func text(_ e: AnyObject, _ name: String) -> String? {
        guard e.responds(to: NSSelectorFromString(name)) else { return nil }
        let v = e.perform(NSSelectorFromString(name))?.takeUnretainedValue()
        return v as? String ?? (v as? NSAttributedString)?.string
    }
    private static func value(_ e: AnyObject) -> Any? {
        let get = NSSelectorFromString("accessibilityValue")
        let v = e.responds(to: get) ? e.perform(get)?.takeUnretainedValue() : nil
        return (v as? NSAttributedString)?.string ?? v
    }
    /// `rest` is how long to leave the app alone afterwards. It can be short where the caller waits for the result anyway.
    static func click(_ p: NSPoint, in w: NSWindow, count: Int = 1, rest: Int = 350) async {
        for n in 1...count {
            for t in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                NSApp.postEvent(NSEvent.mouseEvent(with: t, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: w.windowNumber,
                                                   context: nil, eventNumber: n, clickCount: n, pressure: t == .leftMouseDown ? 1 : 0)!, atStart: false)
            }
        }
        try? await Task.sleep(for: .milliseconds(rest))
    }
    /// A click as a hand makes it: the button stays down for a while, and the app goes on with its work meanwhile.
    static func press(_ p: NSPoint, in w: NSWindow, meanwhile: () async -> Void) async {
        func post(_ t: NSEvent.EventType) {
            NSApp.postEvent(NSEvent.mouseEvent(with: t, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: w.windowNumber,
                                               context: nil, eventNumber: 1, clickCount: 1, pressure: t == .leftMouseDown ? 1 : 0)!, atStart: false)
        }
        // The Mac does not count a button as down for an event that a program made.
        let real = MessageTable.Table.pressed
        MessageTable.Table.pressed = { $0.window === w && $0.visibleRect.contains($0.convert(p, from: nil)) }
        post(.leftMouseDown)
        try? await Task.sleep(for: .milliseconds(80))
        await meanwhile()
        try? await Task.sleep(for: .milliseconds(80))
        post(.leftMouseUp)
        MessageTable.Table.pressed = real
        try? await Task.sleep(for: .milliseconds(350))
    }
    /// The same as macOS 26 does it: the row is marked as soon as the button goes down, and the table tells of its choice when the button comes up.
    /// Newer ones do both at the end, so this plays it to the table.
    static func pressMarking(_ row: Int, _ t: MessageTable.Table, _ c: MessageTable.Coordinator, meanwhile: () async -> Void) async {
        let real = MessageTable.Table.pressed, was = t.selectedRowIndexes
        MessageTable.Table.pressed = { $0 === t }
        t.delegate = nil
        t.selectRowIndexes([row], byExtendingSelection: false)
        t.delegate = c
        c.tableViewSelectionIsChanging(Notification(name: NSTableView.selectionIsChangingNotification, object: t))
        try? await Task.sleep(for: .milliseconds(80))
        await meanwhile()
        try? await Task.sleep(for: .milliseconds(80))
        MessageTable.Table.pressed = real
        if t.selectedRowIndexes != was { c.tableViewSelectionDidChange(Notification(name: NSTableView.selectionDidChangeNotification, object: t)) }
        try? await Task.sleep(for: .milliseconds(350))
    }
    /// Waits until something is so, at most five seconds. A busy Mac may take a moment. A click that is lost never arrives.
    private func until(_ ok: () -> Bool) async -> Bool {
        let since = ContinuousClock.now
        while !ok(), .now - since < .seconds(5) { try? await Task.sleep(for: .milliseconds(20)) }
        return ok()
    }

    // MARK: The sidebar

    private var sidebar: NSTableView? {
        func tables(_ v: NSView) -> [NSTableView] { (v as? NSTableView).map { [$0] } ?? v.subviews.flatMap(tables) }
        return window.contentView.map(tables)?.first { !($0 is MessageTable.Table) && ($0.enclosingScrollView?.frame.width ?? 999) < 300 }
    }
    private func isHeader(_ row: Int, _ t: NSTableView) -> Bool { t.view(atColumn: 0, row: row, makeIfNecessary: true).map { "\(type(of: $0))".contains("Header") } ?? false }
    /// Scrolls until the row is well inside of what can be seen. The first and last rows would otherwise be half under the buttons there.
    private func show(_ row: Int, _ t: NSTableView) {
        guard let v = t.enclosingScrollView else { return }
        let r = t.rect(ofRow: row), top = v.contentInsets.top, room = v.contentView.bounds.height - top - v.contentInsets.bottom
        let y = v.contentView.bounds.minY + top
        guard r.minY < y + 20 || r.maxY > y + room - 20 else { return }
        t.scroll(NSPoint(x: 0, y: max(min(r.midY - room / 2, t.bounds.height - room), 0) - top))
    }
    private func press(row: Int, _ t: NSTableView, x: CGFloat = 70, rest: Int = 350) async {
        show(row, t)
        try? await Task.sleep(for: .milliseconds(60))
        await Self.click(t.convert(NSPoint(x: x, y: t.rect(ofRow: row).midY), to: nil), in: window, rest: rest)
    }
    /// Clicks the arrow of a folder. Returns where it clicked, or nil and what the row holds if there is no arrow to be found.
    private func arrow(_ row: Int, _ t: NSTableView) async -> (at: NSRect?, said: String) {
        show(row, t)
        // By its name, because it stands before the number of unread messages, and a click on that opens the folder.
        var seen: [String] = []
        func find(_ e: AnyObject, _ d: Int) -> NSRect? {
            let f = window.convertFromScreen(e.accessibilityFrame?() ?? .zero)
            if let name = Self.text(e, "accessibilityLabel"), !name.isEmpty {
                seen.append("\"\(name)\" \(Int(f.minX)),\(Int(f.minY)) \(Int(f.width))x\(Int(f.height))")
                if name.contains(" the folders in ") { return f }
            }
            return d > 30 ? nil : (e.accessibilityChildren?() ?? []).lazy.compactMap { find($0 as AnyObject, d + 1) }.first
        }
        // A row that just scrolled into view may take a moment to have its names and its place.
        let since = ContinuousClock.now
        repeat {
            try? await Task.sleep(for: .milliseconds(60))
            seen = []
            guard let v = t.rowView(atRow: row, makeIfNecessary: true) else { continue }
            if let f = v.subviews.lazy.compactMap({ find($0, 0) }).first, f.width > 0, v.convert(v.bounds, to: nil).contains(NSPoint(x: f.midX, y: f.midY)) {
                await Self.click(NSPoint(x: f.midX, y: f.midY), in: window)
                return (f, seen.last ?? "")
            }
        } while .now - since < .seconds(2)
        return (nil, seen.isEmpty ? "nothing with a name" : seen.joined(separator: ", "))
    }
    /// Clicks every row of the sidebar and returns what went wrong.
    func folders() async -> [String] {
        guard let t = sidebar else { return ["no sidebar"] }
        var wrong: [String] = [], clicked = 0, slowest = Duration.zero
        var expected: [Spot] = [.mail(account: nil, label: "INBOX"), .mail(account: nil, label: "STARRED"), .snoozed, .drafts, .mail(account: nil, label: "SENT"), .outbox, .mail(account: nil, label: nil)]
        for a in mail.accounts {
            expected.append(.mail(account: a.id, label: "INBOX"))
            expected.append(.mail(account: a.id, label: "SENT"))
            expected += FolderRow.rows(mail.places.filter { $0.account == a.id && $0.own }).map { .mail(account: a.id, label: $0.place.label) }
            if mail.service(a) != .google { expected.append(.mail(account: a.id, label: "ARCHIVE")) }
            expected += [nil, "SPAM", "TRASH"].map { .mail(account: a.id, label: $0) }
        }
        if t.selectedRow < 0 { wrong.append("the open folder is not marked at the start") }
        let rows = (0..<t.numberOfRows).filter { !isHeader($0, t) }
        if rows.count != expected.count { wrong.append("\(rows.count) folders, not \(expected.count)") }
        // From the bottom, so that the first click already has something to change.
        for (row, spot) in zip(rows, expected).reversed() {
            let since = ContinuousClock.now
            await press(row: row, t, rest: 20)
            clicked += 1
            _ = await until { mail.spot == spot && t.selectedRow == row }
            slowest = max(slowest, .now - since)
            if mail.spot != spot { wrong.append("row \(row): expected \(spot), open is \(mail.spot)") } else if t.selectedRow != row { wrong.append("row \(row) opened, but row \(t.selectedRow) is marked") }
        }
        // A click on a heading closes its section, and another one opens it again.
        let headers = (0..<t.numberOfRows).filter { isHeader($0, t) }
        for h in headers {
            let all = t.numberOfRows, at = (headers + [all]).first { $0 > h }!
            await press(row: h, t)
            clicked += 1
            _ = await until { t.numberOfRows == all - (at - h - 1) }
            if t.numberOfRows != all - (at - h - 1) { wrong.append("heading \(h): \(t.numberOfRows) of \(all) rows left after closing") }
            await press(row: h, t)
            _ = await until { t.numberOfRows == all }
            if t.numberOfRows != all { wrong.append("heading \(h): \(t.numberOfRows) of \(all) rows after opening again") }
        }
        // The arrow of a folder with folders in it, which must not open the folder itself.
        let was = mail.spot
        for (row, spot) in zip(rows, expected) {
            guard let a = spot.account, let r = FolderRow.rows(mail.places.filter { $0.account == a && $0.own }).first(where: { $0.parent && $0.place.label == spot.label }) else { continue }
            let all = t.numberOfRows
            for closes in [true, false] {
                let a = await arrow(row, t)
                guard a.at != nil else { wrong.append("arrow of \(r.title) not found, so not clicked. Its row has \(a.said)"); break }
                clicked += 1
                let since = ContinuousClock.now
                while (t.numberOfRows < all) != closes, .now - since < .seconds(5) { try? await Task.sleep(for: .milliseconds(50)) }
                if (t.numberOfRows < all) != closes { wrong.append("arrow of \(r.title) clicked to \(closes ? "close" : "open"), but \(t.numberOfRows) of \(all) rows. Clicked \(a.said)") }
            }
            if mail.spot != was { wrong.append("arrow of \(r.title) opened \(mail.spot)") }
        }
        return ["\(clicked) folders clicked, \(wrong.count) problems, the slowest \(Int(slowest / .milliseconds(1))) ms"] + wrong.map { "- \($0)" }
    }

    // MARK: Everything else

    private var sheet: NSWindow { window.attachedSheet ?? window }
    private func wait(_ t: Duration = .milliseconds(300)) async { try? await Task.sleep(for: t) }
    /// Clicks a control by its name. False if there is none.
    private func tap(_ name: String, in w: NSWindow? = nil, count: Int = 1) async -> Bool {
        let w = w ?? window
        guard let c = Self.controls(w).first(where: { $0.name == name && $0.role != "row" && $0.frame.width < w.frame.width }) else { return false }
        await Self.click(NSPoint(x: c.frame.midX, y: c.frame.midY), in: w, count: count)
        return true
    }
    private func table(in w: NSWindow, _ which: (NSTableView) -> Bool = { _ in true }) -> NSTableView? {
        func tables(_ v: NSView) -> [NSTableView] { (v as? NSTableView).map { [$0] } ?? v.subviews.flatMap(tables) }
        return w.contentView.map(tables)?.first(where: which)
    }
    private func row(_ i: Int, of t: NSTableView, count: Int = 1) async {
        guard i < t.numberOfRows, let w = t.window else { return }
        let r = t.rect(ofRow: i)
        await Self.click(t.convert(NSPoint(x: r.width / 3, y: r.midY), to: nil), in: w, count: count)
    }
    /// The other main controls. The app's state is only set to get to a starting point.
    func others() async -> [String] {
        var wrong: [String] = [], n = 0, slowest = Duration.zero
        // A busy Mac may take a moment. What is lost never arrives, so this tells late from lost.
        func expect(_ what: String, _ ok: @autoclosure () -> Bool) async {
            n += 1
            let since = ContinuousClock.now
            while !ok(), .now - since < .seconds(5) { try? await Task.sleep(for: .milliseconds(50)) }
            if ok() { slowest = max(slowest, .now - since) } else { wrong.append(what) }
        }
        let p = mail.planner!
        // Mail and calendar, and the filters above the list.
        mail.spot = .mail(account: nil, label: "INBOX"); await wait()
        for (name, f) in [("Other", Focus.other), ("All", .all), ("Focused", .focused)] { _ = await tap(name); await expect("filter \(name)", mail.focus == f) }
        for on in [true, false] { _ = await tap("Unread only"); await expect("Unread only \(on)", mail.unreadOnly == on) }
        // Sent of all accounts is what the accounts have together, from new to old.
        func sent(_ account: Int64?) -> [Int64] {
            Listing(packed: (try? mail.core.conversations(query: Query(account: account, label: "SENT", focus: .all, unreadOnly: false), limit: 0)) ?? Data()) { Words.heading($0, now: .now) }.entries.map(\.message)
        }
        mail.spot = .mail(account: nil, label: "SENT"); await wait()
        let parts = mail.accounts.map { sent($0.id) }
        await expect("Sent of all accounts (\(parts.map(\.count)), together \(mail.listing.entries.count))", parts.allSatisfy { !$0.isEmpty } && Set(mail.listing.entries.map(\.message)) == Set(parts.joined()) && mail.listing.entries.map(\.date) == mail.listing.entries.map(\.date).sorted(by: >))
        mail.spot = .mail(account: nil, label: "INBOX"); await wait()
        // Messages.
        if let t = table(in: window, { $0 is MessageTable.Table }) {
            // Messages only. A day's heading is a row too.
            let l = (0..<min(t.numberOfRows, 12)).filter { t.delegate?.tableView?(t, shouldSelectRow: $0) == true }
            guard l.count > 3 else { return ["too few messages listed"] }
            for i in [l[0], l[2], l[1]] {
                let was = mail.opened?.key
                await row(i, of: t); await wait()
                await expect("message in row \(i)", mail.selected.count == 1 && mail.opened != nil && mail.opened?.key != was)
            }
            // Mail is checked while the button is down. The message under the pointer must open all the same.
            func key(_ r: Int) -> Int64? { t.delegate.flatMap { $0 as? MessageTable.Coordinator }?.conversation(inRow: r) }
            func middle(_ r: Int) -> NSPoint { t.convert(NSPoint(x: t.rect(ofRow: r).width / 3, y: t.rect(ofRow: r).midY), to: nil) }
            for i in [l[2], l[1], l[2]] {
                let k = key(i)
                await Self.press(middle(i), in: window) { await mail.refresh() }
                await expect("message in row \(i), while mail is checked", k != nil && mail.selected == [k!] && mail.opened?.key == k && t.selectedRowIndexes == [i])
            }
            if let t = t as? MessageTable.Table, let c = t.delegate as? MessageTable.Coordinator {
                for i in [l[1], l[2]] {
                    let k = key(i)
                    await Self.pressMarking(i, t, c) { await mail.refresh() }
                    await expect("message in row \(i), marked while mail is checked", k != nil && mail.selected == [k!] && mail.opened?.key == k && t.selectedRowIndexes == [i])
                }
            }
            // The same while the list itself changes: the message above leaves it, and the others move up.
            if let k = key(l[2]), let first = key(l[0]), let m = mail.listing.index(of: first).map({ mail.listing.entries[$0].message }), let all = try? mail.core.conversationIn(message: m, label: "INBOX") {
                await row(l[1], of: t); await wait()
                var done: [Change] = []
                await Self.press(middle(l[2]), in: window) {
                    done = (try? mail.core.change(messages: all, add: [], remove: ["INBOX"])) ?? []
                    await mail.refresh()
                }
                await expect("a message while the list changes", mail.listing.index(of: first) == nil && mail.selected == [k] && mail.opened?.key == k && t.selectedRow >= 0 && key(t.selectedRow) == k)
                try? mail.core.undo(changes: done); await mail.refresh()
                await expect("the list as before", mail.listing.index(of: first) != nil)
            }
            if let t = sidebar {
                for (r, spot) in [(5, Spot.mail(account: nil, label: "SENT")), (1, .mail(account: nil, label: "INBOX"))] {
                    show(r, t); await wait()
                    await Self.press(t.convert(NSPoint(x: 70, y: t.rect(ofRow: r).midY), to: nil), in: window) { await mail.refresh() }
                    await expect("folder in row \(r), while mail is checked", mail.spot == spot && t.selectedRow == r)
                }
            }
            for name in ["Archive", "Delete"] {
                await row(l[1], of: t); await wait()
                guard let key = mail.selected.first else { await expect(name, false); continue }
                let there = await tap(name); await wait()
                await expect("\(name) in the toolbar", there && mail.listing.index(of: key) == nil && mail.canUndo)
                mail.undo(); await wait()
                await expect("taking \(name) back", mail.listing.index(of: key) != nil)
            }
            await row(l[1], of: t); await wait()
            await expect("opening a message to flag", mail.opened != nil && mail.opened?.key == mail.selected.first)
            let flags = mail.opened?.messages.last?.flagged
            if await !tap("Flag") { _ = await tap("Remove Flag") }
            await wait()
            await expect("Flag in the toolbar", mail.opened?.messages.last?.flagged != flags)
            // Marked unread, it stays open and unread until the person comes back to it.
            func unread() -> Bool? { mail.opened?.messages.contains(where: \.unread) }
            await row(l[1], of: t); await wait(.seconds(1))
            await expect("reading marks as read", unread() == false)
            let read = mail.opened?.key
            _ = await tap("Mark as Unread"); await wait(.seconds(1))
            await expect("Mark as Unread in the toolbar", unread() == true && mail.opened?.key == read)
            _ = await tap("Mark as Read")
            await expect("Mark as Read in the toolbar", unread() == false)
            _ = await tap("Mark as Unread")
            await row(l[2], of: t); await wait()
            await expect("it stays unread", (read.flatMap { mail.listing.index(of: $0) }).flatMap { i in try? mail.core.rows(messages: [mail.listing.entries[i].message], label: "INBOX").first?.unread } == true)
            await row(l[1], of: t)
            await expect("coming back marks as read", mail.opened?.key == read && unread() == false)
            for name in ["Reply", "Reply All", "Forward"] {
                let was = mail.writings.count
                _ = await tap(name); await wait(.seconds(1))
                await expect("\(name) in the toolbar", mail.writings.count == was + 1)
                await row(name == "Reply" ? l[2] : l[3], of: t); await wait()
            }
            await row(l[1], of: t); await wait()
            for (name, kind) in [("Move", "move"), ("Snooze", "snooze")] {
                let there = await tap(name); await wait()
                guard let w = window.attachedSheet, let c = table(in: w) else { await expect("\(name) opens (\(there))", false); continue }
                for i in 0..<c.numberOfRows { await row(i, of: c); await expect("row \(i) of \(c.numberOfRows) in \(kind)", c.selectedRow == i) }
                _ = await tap("Cancel", in: w); await wait()
                if window.attachedSheet != nil { await expect("Cancel in \(kind)", false); (mail.movePicker, mail.snoozePicker) = (false, false); await wait() }
            }
            // A double click chooses a time and snoozes at once.
            _ = await tap("Snooze"); await wait()
            if let w = window.attachedSheet, let c = table(in: w) {
                let was = mail.snoozes.count
                await row(1, of: c, count: 2); await wait(.seconds(1))
                await expect("double click in snooze", window.attachedSheet == nil && mail.snoozes.count == was + 1)
                mail.snoozePicker = false
                if mail.snoozes.count > was { mail.undo() }
                await wait()
            } else { await expect("Snooze opens again", false) }
        } else { await expect("the message list", false) }
        // Drafts, chosen in their list.
        mail.spot = .drafts; await wait(.seconds(1))
        if let l = table(in: window, { $0 !== sidebar && !($0 is MessageTable.Table) }) {
            for i in 0..<min(l.numberOfRows, 3) { let was = mail.chosenOutgoing; await row(i, of: l); await expect("draft \(i)", mail.chosenOutgoing != nil && (mail.chosenOutgoing != was || i == 0)) }
        } else { await expect("the list of drafts", false) }
        mail.spot = .mail(account: nil, label: "INBOX"); await wait()
        // The calendar.
        _ = await tap("Calendar"); await wait(.seconds(1)); await expect("Calendar", mail.screen == .calendar)
        // On a weekend, Today in the working week shows the one to come. The other views must be back at today, and the working week must return to the same one.
        _ = await tap("Work Week"); await wait(); _ = await tap("Today"); await wait()
        let working = p.days
        for (name, v) in [("Day", Planner.View.day), ("Work Week", .workWeek), ("Month", .month), ("Week", .week)] { _ = await tap(name); await wait(); await expect("view \(name)", p.view == v && (v == .workWeek ? p.days == working : p.days.contains { p.calendar.isDateInToday($0) })) }
        let day = p.day
        _ = await tap("Next"); await expect("Next", p.day > day)
        _ = await tap("Previous"); await expect("Previous", p.calendar.isDate(p.day, inSameDayAs: day))
        _ = await tap("Next"); _ = await tap("Today"); await expect("Today", p.calendar.isDateInToday(p.day) || p.days.contains { p.calendar.isDateInToday($0) })
        await wait()
        if let t = sidebar {
            let boxes = (0..<t.numberOfRows).filter { !isHeader($0, t) }
            for (i, c) in zip(boxes.suffix(p.calendars.count), mail.accounts.flatMap { a in p.calendars.filter { $0.account == a.id } }) {
                await press(row: i, t); await wait()
                await expect("calendar \(c.name) hides", p.calendars.first { $0.id == c.id }?.shown == !c.shown)
                await press(row: i, t); await wait()
                await expect("calendar \(c.name) shows", p.calendars.first { $0.id == c.id }?.shown == c.shown)
            }
            if let e = p.invitations.first, let i = boxes.first { await press(row: i, t); await wait(); await expect("invitation \(e.title)", p.opened?.title == e.title) }
        }
        _ = await tap("Mail"); await wait(); await expect("Mail", mail.screen == .mail)
        return ["\(n) controls used, \(wrong.count) problems, the slowest \(Int(slowest / .milliseconds(1))) ms late"] + wrong.map { "- \($0)" }
    }
}
