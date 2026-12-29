import AppKit
import Bridge

/// The rest of the app used by clicks and keys, in demo mode only: writing, search, rules and settings.
@MainActor final class ClickScreens {
    private let mail: Mail, window: NSWindow
    private var wrong: [String] = [], n = 0
    private weak var opened: NSWindow?
    init(mail: Mail, window: NSWindow) { (self.mail, self.window) = (mail, window) }

    func run(_ what: String) async -> [String] {
        switch what {
        case "writing": await writing()
        case "search": await search()
        case "rules": await rules()
        case "proposals": await proposals()
        default: await settings()
        }
        return ["\(n) things tried, \(wrong.count) problems"] + wrong.map { "- \($0)" }
    }
    /// A busy Mac may take a moment. What is lost never arrives, so this waits at most five seconds.
    private func expect(_ what: @autoclosure () -> String, _ ok: @autoclosure () -> Bool) async {
        n += 1
        let since = ContinuousClock.now
        while !ok(), .now - since < .seconds(5) { await wait(20) }
        if !ok() { wrong.append(what()) }
    }
    private func wait(_ ms: Int = 500) async { try? await Task.sleep(for: .milliseconds(ms)) }
    /// Waits for something that takes its own time, at most ten seconds.
    private func until(_ ok: () -> Bool) async -> Bool { for _ in 0..<100 { if ok() { return true }; await wait(100) }; return ok() }
    /// The window in front, or what lies over it.
    private var front: NSWindow {
        let w = opened.flatMap { $0.isVisible ? $0 : nil } ?? NSApp.orderedWindows.first { $0.isVisible && $0.canBecomeKey } ?? window
        let over = w.attachedSheet ?? w
        return over.childWindows?.last { $0.isVisible && $0.className.contains("Popover") } ?? over
    }
    /// Opens a window and goes on in it. The order of the windows does not tell which one is new: after a pop-over has closed, macOS
    /// puts a new window of an app in the background behind the one that was there.
    private func opening(_ ms: Int, _ open: () async -> Void) async {
        func all() -> [NSWindow] { NSApp.orderedWindows.filter { $0.isVisible && $0.canBecomeKey } }
        let old = Set(all().map(ObjectIdentifier.init))
        await open()
        _ = await until { all().contains { !old.contains(ObjectIdentifier($0)) } }
        opened = all().first { !old.contains(ObjectIdentifier($0)) }
        await wait(ms)
    }
    /// A control by its own name, or by the words on the same line, as people find it.
    private func find(_ name: String, in w: NSWindow, last: Bool = false) -> ClickCheck.Control? {
        let all = ClickCheck.controls(w, unnamed: true).filter { $0.role != "AXWindow" }
        let plain = ["AXStaticText", "row", "AXHeading"]
        let own = all.filter { $0.name == name && !plain.contains($0.role) }
        if let c = last ? own.last : own.first { return c }
        // A button with more words after its name, such as a time.
        if let c = own.first ?? all.first(where: { $0.role == "AXButton" && $0.name.hasPrefix(name + ", ") }) { return c }
        guard let t = all.first(where: { $0.name == name }) else { return nil }
        let same = all.filter { ["AXCheckBox", "AXPopUpButton", "AXTextField", "AXMenuButton"].contains($0.role) && $0.frame.minY < t.frame.midY && $0.frame.maxY > t.frame.midY }
        return same.min { abs($0.frame.midX - t.frame.midX) < abs($1.frame.midX - t.frame.midX) } ?? t
    }
    @discardableResult private func tap(_ name: String, in w: NSWindow? = nil, last: Bool = false) async -> Bool {
        let w = w ?? front
        _ = await until { find(name, in: w, last: last) != nil }
        guard let c = find(name, in: w, last: last) else { wrong.append("no \"\(name)\" in \(w.title)"); return false }
        (w.contentView.map(Self.scrollers) ?? []).forEach { if let d = $0.documentView, $0.convert($0.bounds, to: nil).contains(CGPoint(x: c.frame.midX, y: $0.convert($0.bounds, to: nil).midY)) { d.scrollToVisible(d.convert(c.frame, from: nil)) } }
        await wait(150)
        let at = find(name, in: w, last: last) ?? c
        let p = NSPoint(x: at.frame.midX, y: at.frame.midY)
        // In the background, macOS uses the first click on one of its own buttons, as in an alert, only to bring the app forward.
        if !NSApp.isActive, let v = w.contentView, let b = v.hitTest(v.superview?.convert(p, from: nil) ?? p) as? NSButton, !b.acceptsFirstMouse(for: nil) {
            b.performClick(nil)
            await wait(150)
        } else { await ClickCheck.click(p, in: w, rest: 150) }
        return true
    }
    private static func scrollers(_ v: NSView) -> [NSScrollView] { ((v as? NSScrollView).map { [$0] } ?? []) + v.subviews.flatMap(scrollers) }
    /// Clicks a menu and takes the item as soon as the menu opens, before it is drawn, because it would lie over the person's own windows.
    @discardableResult private func choose(_ item: String, from name: String, in w: NSWindow? = nil) async -> Bool {
        final class Seen { var titles: [String]?, took = false }
        let seen = Seen()
        let o = NotificationCenter.default.addObserver(forName: NSMenu.didBeginTrackingNotification, object: nil, queue: nil) { n in
            // Menus open on the main thread only.
            nonisolated(unsafe) let opened = n.object as? NSMenu
            MainActor.assumeIsolated {
                guard let m = opened, seen.titles == nil else { return }
                m.update()
                seen.titles = m.items.map(\.title)
                if let i = m.items.firstIndex(where: { $0.title == item }) { seen.took = true; m.performActionForItem(at: i) }
                // It can only be closed once it is following the mouse. Until then it is not seen.
                RunLoop.main.perform(inModes: [.eventTracking]) {
                    MainActor.assumeIsolated {
                        for w in NSApp.windows where w.className.contains("Menu") { w.alphaValue = 0 }
                        opened?.cancelTrackingWithoutAnimation()
                    }
                }
            }
        }
        defer { NotificationCenter.default.removeObserver(o) }
        guard await tap(name, in: w) else { return false }
        _ = await until { seen.titles != nil }
        // The menu needs a moment to close.
        await wait(200)
        if seen.titles == nil { wrong.append("the menu \"\(name)\" does not open") } else if !seen.took { wrong.append("no \"\(item)\" in the menu \(name): \(seen.titles!)") }
        return seen.took
    }
    private func type(_ s: String) async {
        for c in s {
            for kind in [NSEvent.EventType.keyDown, .keyUp] {
                if let e = NSEvent.keyEvent(with: kind, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: front.windowNumber, context: nil,
                                            characters: String(c), charactersIgnoringModifiers: String(c), isARepeat: false, keyCode: c == "\t" ? 48 : c == "\r" ? 36 : 0) { NSApp.postEvent(e, atStart: false) }
            }
            await wait(25)
        }
        await wait(100)
    }
    /// Typing into the text of a message. macOS gives a page neither clicks nor keys while the app is in the background, as it is
    /// in this check, so there the letters are handed to the page where macOS would hand them.
    private func write(_ s: String, _ w: Writing) async {
        if NSApp.isActive { return await type(s) }
        front.makeFirstResponder(w.page)
        if w.draft.text.contains("Hello") == false { await w.page?.run("start()") }
        for c in s { (w.page as AnyObject as? NSTextInputClient)?.insertText(String(c), replacementRange: NSRange(location: NSNotFound, length: 0)); await wait(25) }
        await wait(100)
    }
    private func menu(_ title: String) {
        for m in NSApp.mainMenu?.items.compactMap(\.submenu) ?? [] {
            m.update()
            if let i = m.items.firstIndex(where: { $0.title == title }) { return m.performActionForItem(at: i) }
        }
        wrong.append("no menu item \(title)")
    }

    // MARK: Writing

    private func writing() async {
        mail.screen = .mail; mail.spot = .mail(account: nil, label: "INBOX"); await wait()
        for ways in ["now", "later", "discard"] {
            let old = Set(mail.writings.keys)
            await opening(1200) { await tap("New message", in: window) }
            guard let id = Set(mail.writings.keys).subtracting(old).first, let w = mail.writings[id] else { await expect("New message opens", false); return }
            await expect("New message opens", front !== window)
            let subject = "Checked by clicks \(ways) \(id)"
            // A new message starts in "To".
            await type("pat@example.org,")
            await expect("typing an address (\(w.to.map(\.address)))", w.to.map(\.address) == ["pat@example.org"])
            await tap("Cc Bcc"); await wait(300)
            await expect("Cc Bcc", find("Bcc", in: front) != nil)
            await tap("Subject"); await type(subject)
            await expect("typing a subject (\(w.subject))", w.subject == subject)
            await tap("Message text")
            await write("Hello by hand", w)
            await w.save()
            await expect("typing the text (\(w.draft.text.prefix(40)))", w.draft.text.contains("Hello by hand"))
            await tap("Bold"); await write(" strong", w); await w.save()
            await expect("Bold (\(w.draft.html?.prefix(200) ?? "-"))", w.draft.html?.contains(/(<b>|<strong>|bold[^>]*>)[^<]*strong/) ?? false)
            if ways == "now", let s = mail.senders.first(where: { $0.account != w.account }) {
                await choose("\(s.address)  \(mail.look(s.account).name)", from: "From \(w.draft.from.address), \(mail.look(w.account).name)")
                await expect("choosing the sender", w.account == s.account && w.draft.from.address == s.address)
            }
            if ways == "discard" {
                await tap("Availability"); await wait(200)
                await expect("Availability opens", w.offersTimes)
                await tap("Cancel"); await wait()
                await expect("Availability closes", !w.offersTimes)
                await tap("Delete Draft"); await wait(600)
                let page = w.page?.window
                await tap("Delete Draft"); await wait(200)
                await expect("Delete Draft closes the window", page?.isVisible == false)
                await expect("Delete Draft (in \(front.className) \(front.title), open \(mail.writings[id] != nil), kept \(mail.outgoing.contains { $0.id == id }))", mail.writings[id] == nil && !mail.outgoing.contains { $0.id == id })
                continue
            }
            if ways == "later" {
                await tap("Send later"); await wait(600)
                await tap("Tomorrow morning"); await wait(200)
                await expect("Send later waits in the outbox", mail.outgoing.contains { $0.id == id && $0.state != .draft })
                mail.spot = .outbox; await wait(800)
                continue
            }
            await tap("Send"); await wait(200)
            await expect("Send closes the window", mail.writings[id] == nil)
            await expect("Send shows Undo", find("Undo", in: window) != nil)
            await opening(1000) { await tap("Undo", in: window) }
            await expect("Undo opens it again", mail.writings[id] != nil)
            await tap("Send"); await wait(800)
            // A clock, not a count of looks: the undo time alone is ten seconds, and then the service has to answer.
            let sent = ContinuousClock.now
            var gone = false
            while !gone, ContinuousClock.now - sent < .seconds(mail.undoSeconds + 20) { gone = !mail.outgoing.contains { $0.id == id }; if !gone { await wait(100) } }
            let took = ContinuousClock.now - sent
            await expect("it is sent (\(mail.outgoing.first { $0.id == id }.map { "\($0.state)" } ?? "gone") after \(took))", gone)
            mail.spot = .mail(account: nil, label: "SENT")
            func first() -> String? { mail.listing.entries.first.flatMap { e in try? mail.core.rows(messages: [e.message], label: nil).first }?.subject }
            let there = await until { first() == subject }
            await expect("it is in Sent (\(first() ?? "-"), expected \(subject))", there)
        }
        mail.spot = .mail(account: nil, label: "INBOX")
    }

    // MARK: Search

    private func search() async {
        mail.screen = .mail; mail.spot = .mail(account: nil, label: "INBOX"); await wait()
        let s = mail.searching!
        await tap("Search", in: window); await wait(200)
        await expect("Search opens", mail.spot == .search)
        await type("budget")
        await expect("typing words (\(s.text))", s.text == "budget")
        _ = await until { s.answered && !mail.listing.entries.isEmpty }
        let all = mail.listing.entries.count
        await expect("it finds something", all > 0)
        func tables(_ v: NSView) -> [NSTableView] { (v as? NSTableView).map { [$0] } ?? v.subviews.flatMap(tables) }
        if let t = window.contentView.map(tables)?.first(where: { $0 is MessageTable.Table }), let r = (0..<t.numberOfRows).first(where: { t.delegate?.tableView?(t, shouldSelectRow: $0) == true }) {
            await ClickCheck.click(t.convert(NSPoint(x: 120, y: t.rect(ofRow: r).midY), to: nil), in: window); await wait(200)
            await expect("a result opens", mail.opened?.messages.isEmpty == false)
        } else { await expect("the list of results", false) }
        for (name, on) in [("Has attachment", { s.filters.files }), ("Unread", { s.filters.unread }), ("Flagged", { s.filters.flagged })] as [(String, () -> Bool)] {
            await tap(name, in: window); await expect("\(name) on", on())
            await tap(name, in: window); await expect("\(name) off", !on())
        }
        await choose("Sent", from: "Folder", in: window); await expect("Folder", s.filters.folder?.label == "SENT")
        await tap("Folder: Sent. Remove this filter", in: window); await expect("Folder off", s.filters.folder == nil)
        if let a = mail.accounts.last {
            let name = mail.look(a.id).name
            await choose("\(name), \(a.address)", from: "All accounts", in: window); await expect("account", s.filters.account == a.id)
            await tap("All accounts: \(name). Remove this filter", in: window); await expect("account off", s.filters.account == nil)
        }
        await tap("From", in: window); await wait(500)
        await type("samir")
        await tap("OK"); await wait(200)
        await expect("From (\(s.filters.from))", s.filters.from == "samir")
        // Filters stay when the search closes, and would hide what the next part looks for.
        await tap("From: samir", in: window); await expect("From off", s.filters.from.isEmpty)
        await tap("Close Search", in: window); await wait(200)
        await expect("Close Search", mail.spot != .search)
    }

    // MARK: Proposed new times

    /// Finds a message of each kind and reads what stands above it.
    private func proposals() async {
        let l = [("Roadmap review", "Pat Example proposed", "Waiting for your answer."), ("Supplier call", "Pat Example proposed", "Accepted."), ("Office tour", "Pat Example proposed", "Not accepted."),
                 ("Vendor review", "You proposed", "Not accepted yet."), ("Budget check", "You proposed", "Accepted."), ("Hiring sync", "You proposed", "Not accepted.")]
        for (title, who, status) in l {
            mail.screen = .mail; mail.spot = .mail(account: nil, label: "INBOX"); await wait()
            await tap("Search", in: window); await wait(600)
            await type(title)
            func tables(_ v: NSView) -> [NSTableView] { (v as? NSTableView).map { [$0] } ?? v.subviews.flatMap(tables) }
            func row() -> (NSTableView, Int)? {
                guard let t = window.contentView.map(tables)?.first(where: { $0 is MessageTable.Table }) else { return nil }
                return (0..<t.numberOfRows).first { t.delegate?.tableView?(t, shouldSelectRow: $0) == true }.map { (t, $0) }
            }
            _ = await until { mail.searching.answered && mail.listing.entries.count == 1 && row() != nil }
            guard mail.listing.entries.count == 1, let (t, r) = row() else { await expect("one message about \(title) (\(mail.listing.entries.count))", false); continue }
            await ClickCheck.click(t.convert(NSPoint(x: 120, y: t.rect(ofRow: r).midY), to: nil), in: window)
            func seen() -> [String] { ClickCheck.controls(window).map(\.name) }
            _ = await until { seen().contains { $0.contains(status) } }
            let s = seen()
            await expect("\(title) says \(who), \(status): \(s.filter { $0.contains("ccepted") || $0.contains("roposed") })", s.contains { $0.hasPrefix(who) } && s.contains { $0.hasPrefix(status) })
            await expect("\(title) has both times", ["Original: ", "Proposed: "].allSatisfy { n in s.contains { $0.hasPrefix(n) && $0.count > n.count + 10 } })
            await tap("Close Search", in: window); await wait(500)
        }
    }

    // MARK: Rules

    private func rules() async {
        guard let a = mail.accounts.first, let f = mail.ownFolders(a.id).first else { return await expect("an account with folders", false) }
        func saved() -> [SavedRule] { (try? mail.core.rules(account: a.id)) ?? [] }
        let before = saved().count
        await opening(1000) { menu("Settings…") }
        let settings = front
        await tap("Rules", in: settings); await wait(1200)
        await opening(1000) { await tap("New Rule…", in: settings) }
        guard let d = mail.rule else { return await expect("New Rule opens", false) }
        let w = front
        await expect("the rule window is in front", w !== settings)
        await choose("With the subject", from: "Add a Condition", in: w)
        await expect("a condition (\(d.conditions.map(\.kind.words)))", !d.conditions.isEmpty)
        if let c = d.conditions.last { await tap(c.kind.words, in: w); await type("zebra"); await expect("words of a condition", d.conditions.last?.text == "zebra") }
        await choose("Mark as read", from: "Add an Action", in: w); await expect("mark as read", d.acts.contains(.read))
        await choose("Move to a folder", from: "Add an Action", in: w); await expect("move", d.acts.contains(.move(f.label)))
        await choose("Flag", from: "Add an Action", in: w); await expect("flag", d.acts.contains(.flag))
        await tap("Remove this action", in: w); await expect("removing an action (\(d.acts))", d.acts.count == 2)
        await tap("Name", in: w); await type("Zebras"); await expect("a name", d.name == "Zebras")
        await wait(500)
        await tap("Create Rule", in: w); await wait(200)
        await expect("Create Rule", mail.rule == nil && saved().count == before + 1)
        await wait(2500)
        func mine() -> SavedRule? { saved().first { $0.rule.name == "Zebras" } }
        await tap("Zebras", in: settings); await wait(200)
        await expect("turning it off", mine()?.rule.enabled == false)
        await wait(2500)
        await tap("Zebras", in: settings); await wait(200)
        await expect("turning it on", mine()?.rule.enabled == true)
        await wait(2500)
        await opening(1000) { await tap("Edit…", in: settings) }
        await expect("Edit", mail.rule?.name == "Zebras")
        await tap("Cancel", in: front); await wait(200)
        await expect("Cancel", mail.rule == nil)
        await tap("Delete Zebras", in: settings); await wait(800)
        await tap("Delete", in: settings.attachedSheet ?? front); await wait(200)
        await expect("Delete", mine() == nil)
        await askFirst(settings)
        settings.close()
    }

    /// Before the first rule goes to Microsoft, InWatch asks.
    private func askFirst(_ settings: NSWindow) async {
        guard let a = mail.accounts.first(where: { mail.service(of: $0.id) == .microsoft }) else { return await expect("a Microsoft account", false) }
        func mine() -> SavedRule? { (try? mail.core.rules(account: a.id))?.first { $0.rule.name == "Okapis" } }
        func create() async {
            let d = RuleDraft(account: a.id)
            (d.name, d.conditions[0].text) = ("Okapis", "okapi@example.org")
            await opening(1000) { mail.edit(d) }
            await tap("Create Rule", in: front); await wait(800)
        }
        func here() -> Bool { if case .inInwatch? = mine()?.runs { true } else { false } }
        await create()
        let w = front
        await tap("Cancel", in: w); await wait(800)
        await expect("Cancel saves nothing", mine() == nil && mail.rule != nil)
        if let d = opened { await tap("Create Rule", in: d); await wait(800) }
        await tap("Only in InWatch", in: front)
        await expect("a rule only in InWatch", mail.rule == nil && here())
        await wait(3000)
        await expect("it stays in InWatch", here())
        await tap("Keep at Microsoft…", in: settings); await wait(800)
        await tap("Keep at Microsoft", in: settings.attachedSheet ?? front)
        await expect("a rule at Microsoft", mine()?.runs == .atService)
        if let r = mine() { mail.delete(r) }
    }

    // MARK: Settings

    private func settings() async {
        await opening(1000) { menu("Settings…") }
        let w = front
        await expect("Settings opens (\(NSApp.orderedWindows.map { "\($0.title) \($0.isVisible)" }))", w !== window)
        guard w !== window else { return }
        await tap("General", in: w); await wait(700)
        /// Clicks a switch twice, and it ends as it was.
        func flip(_ name: String, _ on: () -> Bool) async {
            let was = on()
            await tap(name, in: w); await wait(200); await expect("\(name) changes", on() != was)
            await tap(name, in: w); await wait(200); await expect("\(name) changes back", on() == was)
        }
        // Not clicked: opening at login and the default mail app, which change this Mac.
        await flip("Show the number of unread messages in the Dock") { mail.dockCount }
        await flip("Remind me of events") { mail.reminds }
        await flip("Show the start of the message") { mail.notifiesText }
        for t in Theme.allCases.reversed() { await choose(t.words, from: "Theme", in: w); await expect("theme \(t.words)", mail.theme == t && Theme.now == t) }
        if let a = mail.accounts.first { for c in Notifier.Choice.allCases.reversed() { await choose(c.words, from: "Notify me for \(mail.look(a.id).name)", in: w); await expect("notify \(c.words)", mail.notifies(a.id) == c) } }
        await tap("Writing", in: w); await wait(700)
        await flip("Warn me when I mention an attachment and there is none") { mail.warnsOfFile }
        for t in [30, 0, 10] { await choose(t == 0 ? "Off" : "\(t) seconds", from: "Time to undo sending", in: w); await expect("undo \(t)", mail.undoSeconds == t) }
        for all in [true, false] { await choose(all ? "Replies to everyone" : "Replies to the sender", from: "The Reply button under a message", in: w); await expect("reply button \(all)", mail.repliesToAll == all) }
        for s in mail.senders.reversed() { await choose(s.address, from: "Address for new messages", in: w); await expect("new messages from \(s.address)", mail.newFrom?.address == s.address) }
        await tap("Calendar", in: w); await wait(700)
        let p = mail.planner!
        await choose("Monday", from: "First day of the week", in: w); await expect("Monday first", p.firstDay == 2)
        await choose("As on this Mac", from: "First day of the week", in: w); await expect("first day as on this Mac", p.firstDay == nil)
        let start = p.working.lowerBound
        await choose("7:00\u{202F}AM", from: "Working hours start", in: w); await expect("hours start (\(p.working))", p.working.lowerBound == 420)
        p.setWorking(from: start, to: p.working.upperBound)
        if let c = p.calendars.first(where: \.canEdit) { await choose("\(c.name), \(mail.look(c.account).name)", from: "Calendar for new events", in: w); await expect("calendar for new events", p.newIn == c.id) }
        await choose("The one I used last", from: "Calendar for new events", in: w)
        await flip("Follow this Mac when I travel") { p.followsMac }
        await tap("Reading", in: w); await wait(700)
        await flip("Compact message list") { mail.compactList }
        if let a = mail.accounts.last {
            await tap(mail.look(a.id).name, in: w, last: true); await wait(1000)
            let look = mail.look(a.id), other = (look.color + 3) % Theme.tints.count
            await choose(Theme.tints[other].name, from: "Color", in: w); await expect("color", mail.look(a.id).color == other)
            await choose(Theme.tints[look.color % Theme.tints.count].name, from: "Color", in: w)
            await tap("Name", in: w); await type("X"); await expect("name (\(mail.look(a.id).name))", mail.look(a.id).name.contains("X"))
            mail.setLook(look, for: a.id)
            // macOS lets no click through to a button that destroys something while the app is in the background, so it is pressed as a screen reader does.
            if NSApp.isActive { await tap("Remove Account…", in: w) } else { _ = find("Remove Account…", in: w)?.element?.accessibilityPerformPress?() }
            await wait(200)
            await expect("Remove Account asks first", w.attachedSheet != nil)
            await tap("Cancel", in: w.attachedSheet ?? w); await wait(200)
            await expect("Cancel keeps it", w.attachedSheet == nil && mail.accounts.contains { $0.id == a.id })
        }
        w.close()
    }
}
