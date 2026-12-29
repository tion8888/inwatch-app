import AppKit
import Bridge
import SwiftUI

/// Belongs to no actor. A handler that asks Swift which one it is on can hang there instead of leaving a trace.
nonisolated private func crashed(_ n: Int32) {
    var frames = [UnsafeMutableRawPointer?](repeating: nil, count: 64)
    backtrace_symbols_fd(&frames, backtrace(&frames, 64), STDERR_FILENO)
    _exit(128 + n)
}

/// Lets a script look at every screen, in demo mode only. It writes lines to the file `do` in the demo
/// folder and reads the answers from `done`. Keys go through the app as real key presses.
final class DemoControl {
    private let folder: URL
    private let mail: Mail
    private var read = 0
    /// Keeps sign-in pages from the browser, so that a script can answer them.
    static var takes: ((URL) -> Void)?
    private var page: URL?
    private var said = ""

    /// Before anything else in demo mode, so that a crash at the start is covered too.
    static func watchForCrashes() {
        // A crash in a test leaves its trace in the log, and no macOS window for someone to close.
        for n in [SIGTRAP, SIGILL, SIGSEGV, SIGBUS, SIGABRT, SIGFPE] {
            signal(n, crashed)
        }
    }
    init(_ d: Demo, _ m: Mail) {
        (folder, mail) = (d.folder, m)
        // The app goes on after one of these, but Swift's own notes on what runs where are wrong from then on.
        // AppKit would only log it and go on.
        let report: @convention(block) (AnyObject, NSException) -> Void = { _, e in
            FileHandle.standardError.write(Data("EXCEPTION \(e.name.rawValue): \(e.reason ?? "")\n\(e.callStackSymbols.prefix(24).joined(separator: "\n"))\n".utf8))
            _exit(3)
        }
        if let m = class_getInstanceMethod(NSApplication.self, #selector(NSApplication.reportException(_:))) { method_setImplementation(m, imp_implementationWithBlock(report)) }
        Task {
            while true {
                try? await Task.sleep(for: .milliseconds(50))
                guard let s = try? String(contentsOf: folder.appending(path: "do"), encoding: .utf8) else { continue }
                let l = s.split(separator: "\n").map(String.init)
                while read < l.count {
                    let answer = await run(l[read])
                    read += 1
                    try? "\(read) \(answer)".write(to: folder.appending(path: "done"), atomically: true, encoding: .utf8)
                }
            }
        }
    }
    private func run(_ line: String) async -> String {
        let (word, rest) = line.split(separator: " ", maxSplits: 1).map(String.init).withUnsafeBufferPointer { ($0[0], $0.count > 1 ? $0[1] : "") }
        switch word {
        case "show":
            let p = rest.split(separator: "/", maxSplits: 1).map(String.init)
            mail.spot = rest == "drafts" ? .drafts : rest == "snoozed" ? .snoozed : rest == "outbox" ? .outbox : .mail(account: Int64(p[0]), label: p.count > 1 ? p[1] : nil)
        case "select":
            guard let i = Int(rest), mail.listing.entries.indices.contains(i) else { return "no such row" }
            mail.select([mail.listing.entries[i].conversation])
        case "search":
            // "search words", "search" for the state, "search close", "search ask 1", "search from pat".
            let w = rest.split(separator: " ", maxSplits: 1).map(String.init)
            switch w.first {
            case nil: break
            case "close": mail.closeSearch()
            case "ask": mail.searching.ask(Int64(w[1])!)
            case "from": mail.searching.filters.from = w.count > 1 ? w[1] : ""
            case "files": mail.searching.filters.files.toggle()
            default: mail.openSearch(); mail.searching.text = rest
            }
            try? await Task.sleep(for: .milliseconds(600))
            let e = mail.listing.entries
            return "\(e.count) more \(mail.searching.hasMore) gaps \(mail.searching.gaps.count) asked \(mail.searching.asked) | " + e.prefix(4).map { x in
                let h = mail.searching.hits[x.message]
                return "\(h?.fileName ?? "-") p\(h?.filePage ?? 0): " + (h?.excerpt.map { $0.hit ? "[\($0.text)]" : $0.text }.joined() ?? "-")
            }.joined(separator: " | ")
        case "snooze":
            // "snooze 5" for so many seconds, "snooze" for the list.
            if let n = Double(rest) { mail.snooze(until: Moment(Date.now.addingTimeInterval(n))) }
            return mail.snoozes.map { "\($0.messages) until \($0.until - .now)" }.joined(separator: "; ") + " | listed \(mail.listing.entries.count) notice \(mail.notice.map { "\($0)" } ?? "-")"
        case "undo": mail.undo()
        case "rule":
            // "rule" opens one for the open message, "rule read", "rule move Name", "rule save", "rule" lists: "rules".
            if rest.isEmpty { mail.newRule() }
            guard let r = mail.rule else { return "no rule" }
            if rest == "read" { r.add(.read) }
            if rest.hasPrefix("move "), let p = mail.ownFolders(r.account).first(where: { $0.name == String(rest.dropFirst(5)) }) { r.add(.move(p.label)) }
            return "\(r.rule)"
        case "remove":
            // "remove 2" says what would be lost, "remove 2 yes" does it, "remove 2 copy folder" saves a copy.
            let w = rest.split(separator: " ", maxSplits: 2).map(String.init)
            guard let a = mail.accounts.first(where: { String($0.id) == w.first }), let here = try? mail.core.onlyHere(account: a.id) else { return "no account" }
            if w.count > 2 { do { try RemoveAccount.write(here, of: a.address, core: mail.core, into: URL(filePath: w[2])) } catch { return "\(error)" } }
            if w.count == 2 { Task { do { try await mail.remove(a, seen: here) } catch { mail.problem = error.words } } }
            return here.map { "\($0.kind) \($0.name)" }.joined(separator: "; ")
        case "rules":
            return mail.accounts.map { a in ((try? mail.core.rules(account: a.id)) ?? []).map { "\(a.id) \($0.rule.name) \($0.runs) \($0.rule.add) \($0.rule.remove) \($0.problem ?? "")" }.joined(separator: "; ") }.joined(separator: " || ")
        case "outgoing": mail.chosenOutgoing = mail.outgoing.first { ($0.state == .draft) == (mail.spot == .drafts) }?.id
        case "focus": mail.focus = rest == "other" ? .other : rest == "all" ? .all : .focused
        case "window": mail.openWindow?(rest, nil)
        case "theme":
            guard let t = Theme(rawValue: rest) else { return Theme.allCases.map(\.rawValue).joined(separator: " ") }
            mail.setTheme(t)
        case "size":
            let n = rest.split(separator: " ").compactMap { Double($0) }
            NSApp.windows.first { $0.identifier?.rawValue.contains("main") == true }?.setContentSize(NSSize(width: n[0], height: n[1]))
        case "key": return press(rest)
        case "aloud":
            let r = Aloud.shared.reader
            if rest == "silent" { r.volume = 0 }
            if rest == "get" { Aloud.shared.getKokoro() }
            if rest == "play" { Aloud.shared.playOrPause() }
            if rest.hasPrefix("voice ") { Aloud.shared.chosen = String(rest.dropFirst(6)) }
            if let n = Double(rest) { Aloud.shared.speed = n }
            return "\(r.state) at \(r.position) of \(r.duration) word \(r.word?.text ?? "-") speed \(r.speed) chosen \(Aloud.shared.chosen) using \(Aloud.shared.using?.name ?? "-") natural \(Aloud.shared.hasKokoro) download \(Aloud.shared.download)"
        case "type":
            for c in rest { send(String(c), c == "\t" ? 48 : 0, []) ; try? await Task.sleep(for: .milliseconds(25)) }
        case "menu":
            for m in NSApp.mainMenu?.items ?? [] { m.submenu?.update() }
            return NSApp.mainMenu?.items.flatMap { ($0.submenu?.items ?? []).map { "\($0.title)[\($0.keyEquivalentModifierMask.rawValue >> 17)\($0.keyEquivalent)]\($0.isEnabled ? "" : "-")" } }.joined(separator: " ") ?? ""
        case "click":
            // Points from the top left of the front window.
            let n = rest.split(separator: " ").compactMap { Double($0) }
            guard n.count == 2, let w = NSApp.windows.first(where: { $0.isVisible && $0.className.contains("Popover") }) ?? front else { return "no window or not two numbers" }
            for (i, kind) in [NSEvent.EventType.leftMouseDown, .leftMouseUp].enumerated() {
                NSApp.postEvent(NSEvent.mouseEvent(with: kind, location: NSPoint(x: n[0], y: w.frame.height - n[1]), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime + Double(i) * 0.05,
                                                   windowNumber: w.windowNumber, context: nil, eventNumber: i, clickCount: 1, pressure: i == 0 ? 1 : 0)!, atStart: false)
            }
        case "clicks":
            guard let w = NSApp.windows.first(where: { $0.isVisible && $0.toolbar != nil && $0.contentView?.subviews.isEmpty == false && $0.frame.width >= 1000 }) else { return "no window" }
            guard await ClickCheck.nameEverything(in: w) else { return "1 problems\n- nothing in the window has a name for a screen reader, so nothing can be found" }
            if ["writing", "search", "rules", "settings", "proposals"].contains(rest) { return await ClickScreens(mail: mail, window: w).run(rest).joined(separator: "\n") }
            let c = ClickCheck(mail: mail, window: w)
            return await (rest == "others" ? c.others() : c.folders()).joined(separator: "\n")
        case "controls":
            guard let w = front else { return "no window" }
            return "\n" + ClickCheck.controls(w, unnamed: rest == "all").map { "- \($0.role) \"\($0.name)\" \($0.value.prefix(30)) \(Int($0.frame.minX)),\(Int(w.frame.height - $0.frame.maxY)) \(Int($0.frame.width))x\(Int($0.frame.height))" }.joined(separator: "\n")
        case "choose":
            // Presses a button of the question that is open, by its title.
            func buttons(_ v: NSView) -> [NSButton] { ((v as? NSButton).map { [$0] } ?? []) + v.subviews.flatMap(buttons) }
            guard let b = NSApp.modalWindow?.contentView.map(buttons)?.first(where: { $0.title == rest }) else { return "no such button" }
            // Not from inside a task, for the same reason as "quit".
            RunLoop.main.perform(inModes: [.modalPanel, .common]) { MainActor.assumeIsolated { b.performClick(nil) } }
        case "event": return mail.planner.draft.map { "open \($0.title)" } ?? "none"
        case "windows":
            return "\n" + NSApp.orderedWindows.map { "- \($0.title) visible \($0.isVisible) key \($0.isKeyWindow) main \($0.isMainWindow)" }.joined(separator: "\n") + "\n- active \(NSApp.isActive)"
        case "page":
            // A page of the settings window.
            guard let i = front?.toolbar?.items.first(where: { $0.label == rest }), let a = i.action else { return "no such page" }
            NSApp.sendAction(a, to: i.target, from: i)
        case "writes":
            // How long a small write waits for the database, over so many seconds.
            let end = Date.now.addingTimeInterval(Double(rest) ?? 5), core = mail.core
            return await Task.detached {
                var l: [Double] = []
                while Date.now < end {
                    let t = ContinuousClock.now
                    try? core.setSetting(name: "demo.write", value: "\(l.count)")
                    l.append(Double((ContinuousClock.now - t).components.attoseconds) / 1e15 + Double((ContinuousClock.now - t).components.seconds) * 1000)
                    try? await Task.sleep(for: .milliseconds(20))
                }
                l.sort()
                return "\(l.count) writes, median \(Int(l[l.count / 2])) ms, 95% \(Int(l[l.count * 95 / 100])) ms, longest \(Int(l.last!)) ms"
            }.value
        case "changes":
            // How long marking as read and archiving hold up the main thread, one conversation at a time.
            var took: [String: [Double]] = [:]
            let l = mail.listing.entries.prefix(Int(rest) ?? 40).map(\.message)
            for m in l {
                for (name, add, remove) in [("unread", ["UNREAD"], []), ("read", [], ["UNREAD"]), ("archive", [], ["INBOX"])] as [(String, [String], [String])] {
                    let t = ContinuousClock.now
                    do { _ = try mail.core.change(messages: [m], add: add, remove: remove) } catch { return "\(name) failed: \(error)" }
                    took[name, default: []].append(Double((ContinuousClock.now - t).components.attoseconds) / 1e15 + Double((ContinuousClock.now - t).components.seconds) * 1000)
                    try? await Task.sleep(for: .milliseconds(30))
                }
            }
            guard !l.isEmpty else { return "nothing listed" }
            return took.sorted { $0.key < $1.key }.map { name, v in
                let v = v.sorted()
                return "\(name): median \(Int(v[v.count / 2])) ms, 95% \(Int(v[v.count * 95 / 100])) ms, longest \(Int(v.last!)) ms"
            }.joined(separator: "; ")
        case "calendar":
            // "calendar" shows it. Also: "calendar view week", "pick Title", "edit", "write", "title New title", "guest pat@example.org", "save", "choose 0" (of a question's buttons), "delete", "reply accepted", "move 1 30".
            let p = mail.planner!, w = rest.split(separator: " ", maxSplits: 1).map(String.init), more = w.count > 1 ? w[1] : ""
            mail.screen = .calendar
            switch w.first {
            case "view": p.view = Planner.View(rawValue: more) ?? .week
            case "zone": p.toggle(TimeZone(identifier: more)!)
            case "main": p.setZone(more.isEmpty ? nil : TimeZone(identifier: more))
            case "pick": p.choose(p.events.first { $0.title == more })
            case "edit": if let e = p.opened { p.edit(e) }
            case "write": p.write()
            case "title": p.draft?.title = more
            case "guest": p.draft?.guests.append(Address(name: "", address: more))
            case "remind": p.draft?.reminders = [Int64(more)!]
            case "today": p.today()
            case "step": p.step(Int(more)!)
            case "repeat": p.draft?.rule.every = RepeatRule.Every(rawValue: more) ?? .never
            case "save": if let d = p.draft { p.save(d) }
            case "delete": if let e = p.opened { p.delete(e) }
            case "reply": if let e = p.opened { p.answer(e, more == "accepted" ? .accepted : more == "declined" ? .declined : .tentative, tell: true) }
            case "move": let n = more.split(separator: " ").compactMap { Int($0) }; if let e = p.opened { p.move(e, days: n[0], minutes: n[1], endOnly: n.count > 2) }
            case "choose":
                let q = p.question
                p.question = nil
                switch q {
                case .guests(_, _, let run): run(more == "0" ? .everyone : .nobody)
                case .scope(_, _, let run): run([EventScope.one, .following, .all][Int(more)!])
                case .delete(_, let run): run()
                case nil: return "no question"
                }
            default: break
            }
            try? await Task.sleep(for: .milliseconds(300))
            let q = switch p.question { case .guests(let a, let r, _): "guests \(a ? "always" : "") \(r ? "removing" : "")"; case .scope(_, let one, _): "scope \(one)"; case .delete: "delete"; case nil: "-" }
            let only = p.events.filter { more.isEmpty ? w.isEmpty : $0.title == p.opened?.title || $0.saved != .yes }
            return "\(p.title): \(only.map { "\($0.title) \(p.when($0, p.zone)) \($0.saved == .yes ? "" : "\($0.saved)")\($0.waiting ? " waiting" : "")\($0.conflict ? " conflict" : "")" }.joined(separator: "; ")) | open \(p.opened?.title ?? "-") | draft \(p.draft?.title ?? "-") | question \(q) | unsaved \(p.unsaved.map { "\($0.what) \($0.reason ?? "")" }) | invitations \(p.invitations.count) | problem \(mail.problem ?? "-") arriving \(p.arriving)"
        case "answer":
            // "answer" alone keeps the next sign-in page here. "answer code=code-1" is what its page would send back.
            if rest.isEmpty { Self.takes = { [weak self] in self?.page = $0 }; return "ready" }
            guard let page, let q = URLComponents(url: page, resolvingAgainstBaseURL: false)?.queryItems, let to = q.first(where: { $0.name == "redirect_uri" })?.value,
                  let state = q.first(where: { $0.name == "state" })?.value, let u = URL(string: "\(to)?state=\(state)&\(rest)") else { return "no page" }
            guard let (d, _) = try? await URLSession.shared.data(from: u) else { return "no answer" }
            return String(decoding: d, as: UTF8.self)
        case "zones":
            // The list of every time zone, in a window of its own.
            let w = NSWindow(contentViewController: NSHostingController(rootView: ZonePicker { [weak self] in self?.said = $0.identifier }))
            w.isReleasedWhenClosed = false
            w.title = "Zones"
            w.orderFront(nil)
        case "signature":
            // "signature" shows the editor for the first sender. More text is run in its page. "signature picture /path" adds one.
            if rest.isEmpty {
                let w = NSWindow(contentViewController: NSHostingController(rootView: SignatureEditor(sender: mail.senders[0]).padding().frame(width: 520).environment(mail)))
                w.isReleasedWhenClosed = false
                w.title = "Signature"
                w.orderFront(nil)
                return "ok"
            }
            guard let v = NSApp.windows.first(where: { $0.title == "Signature" && $0.isVisible })?.contentView.flatMap(Self.page) else { return "no page" }
            if rest.hasPrefix("picture ") { v.onFiles?([URL(filePath: String(rest.dropFirst(8)))]); return "ok" }
            return (await v.run(rest))?.description ?? "nothing"
        case "from":
            guard let w = mail.writings.values.first, let s = mail.senders.first(where: { $0.address == rest }) else { return mail.senders.map(\.address).joined(separator: " ") }
            w.setFrom(s)
        case "print":
            mail.print(to: URL(filePath: rest))
        case "adding":
            // Adding an account in a window of its own. "adding again 3" signs in again.
            let id = Int64(rest.dropFirst(6))
            let w = NSWindow(contentViewController: NSHostingController(rootView: AddAccount(again: mail.accounts.first { $0.id == id }).environment(mail)))
            w.isReleasedWhenClosed = false
            w.title = "Adding"
            w.orderFront(nil)
        case "field":
            // "field 0 text" replaces the text of a field in the front window, counted from the top.
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            func all(_ v: NSView) -> [NSTextField] { ((v as? NSTextField).map { $0.isEditable ? [$0] : [] } ?? []) + v.subviews.flatMap(all) }
            let l = (front?.contentView.map(all) ?? []).sorted { $0.convert($0.bounds, to: nil).maxY > $1.convert($1.bounds, to: nil).maxY }
            guard let i = p.first.flatMap(Int.init), l.indices.contains(i) else { return "\(l.count) fields: \(l.map(\.stringValue))" }
            front?.makeFirstResponder(l[i])
            l[i].currentEditor()?.selectAll(nil)
            (l[i].currentEditor() as? NSTextView)?.insertText(p.count > 1 ? p[1] : "", replacementRange: NSRange(location: NSNotFound, length: 0))
        case "said": return said
        case "attach":
            mail.writings.values.first?.attach([URL(filePath: rest)])
        case "notes": return "\(NSApp.dockTile.badgeLabel ?? "no number") " + "\(mail.notifier.newest) " + mail.notifier.notes.map { "\($0.title) / \($0.subtitle) / \($0.text)" }.joined(separator: "; ")
        case "set": mail.set(String(rest.split(separator: " ")[0]), String(rest.split(separator: " ")[1]))
        case "quit":
            // Not from inside a task. Quitting waits for tasks, and would wait for this one.
            RunLoop.main.perform { MainActor.assumeIsolated { NSApp.terminate(nil) } }
        case "times":
            // "times open", "times add 2 9:00 90" (day on screen, start, minutes), "times week 1", "times zone main|other Asia/Tokyo", "times insert"
            guard let w = mail.writings.values.first else { return "nothing" }
            let p = rest.split(separator: " ").map(String.init)
            guard let what = p.first else { return "times what?" }
            if what == "open" { w.offersTimes = true; return "ok" }
            guard let o = w.offering else { return "closed" }
            switch what {
            case "add":
                let t = p[2].split(separator: ":").compactMap { Int($0) }, m = t[0] * 60 + t[1], d = o.days[Int(p[1])!]
                o.times = tidyTimes(times: o.times + [Block(start: o.rule.moment(m, in: d), end: o.rule.moment(m + Int(p[3])!, in: d))], now: o.now)
            case "week": o.step(Int(p[1])!)
            case "zone": if p[1] == "main" { o.main = TimeZone(identifier: p[2])! } else { o.other = TimeZone(identifier: p[2]) }
            case "insert": try? await w.offer(o); w.offersTimes = false
            default: break
            }
            return "\(o.times.count) times, replaces \(o.replaces)"
        // Clicks count only in the app in front.
        case "front": NSApp.activate(ignoringOtherApps: true); front?.makeKeyAndOrderFront(nil)
        case "drag":
            // From and to, in points from the front window's top left corner.
            let n = rest.split(separator: " ").compactMap { Double($0) }
            guard n.count == 4, let w = front, let h = w.contentView?.frame.height else { return "no window or not four numbers" }
            for i in 0...10 {
                let t = Double(i) / 10, p = NSPoint(x: n[0] + (n[2] - n[0]) * t, y: h - (n[1] + (n[3] - n[1]) * t))
                let kind: NSEvent.EventType = i == 0 ? .leftMouseDown : i == 10 ? .leftMouseUp : .leftMouseDragged
                if let e = NSEvent.mouseEvent(with: kind, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: w.windowNumber,
                                              context: nil, eventNumber: 0, clickCount: 1, pressure: kind == .leftMouseUp ? 0 : 1) { NSApp.sendEvent(e) }
                try? await Task.sleep(for: .milliseconds(15))
            }
        case "script": return await (mail.writings.values.first?.page?.run(rest))?.description ?? "nothing"
        case "stall":
            // The longest the main thread kept anything waiting since the last time.
            let l = Self.pulse.take()
            return "longest \(l.first ?? 0) ms, over 16 ms: \(l.count { $0 > 16 }), over 50 ms: \(l.count { $0 > 50 })"
        case "steps":
            // Opens one conversation after another, as with a held-down arrow key.
            let n = Int(rest)!, t = ContinuousClock().now
            for _ in 0..<n { mail.step(1); try? await Task.sleep(for: .milliseconds(30)) }
            return "\((ContinuousClock().now - t) / n - .milliseconds(30)) each, beyond the pause"
        case "scroll":
            guard let v = front?.contentView.flatMap(Self.table), let c = v.enclosingScrollView?.contentView else { return "no table" }
            let end = v.bounds.height - c.bounds.height, n = max(Int(rest) ?? 1, 1)
            for i in 0...n { v.scroll(NSPoint(x: 0, y: end * Double(i) / Double(n))); try? await Task.sleep(for: .milliseconds(8)) }
            v.scroll(.zero)
            return "\(v.numberOfRows) rows"
        case "bottom":
            func find(_ v: NSView) -> NSScrollView? { (v as? NSScrollView).flatMap { ($0.documentView?.frame.height ?? 0) > $0.frame.height ? $0 : nil } ?? v.subviews.lazy.compactMap(find).first }
            guard let c = front?.contentView.flatMap(find), let d = c.documentView else { return "nothing to scroll" }
            d.scroll(NSPoint(x: 0, y: d.isFlipped ? d.frame.height : 0))
        case "places":
            let t = ContinuousClock(), core = mail.core
            return "folders \(t.measure { _ = try? core.places() }) accounts \(t.measure { _ = try? core.accounts() }) first screen \(t.measure { _ = try? core.conversations(query: Query(account: nil, label: "INBOX", focus: .focused, unreadOnly: false), limit: 60) }) all \(t.measure { _ = try? core.conversations(query: Query(account: nil, label: "INBOX", focus: .focused, unreadOnly: false), limit: 0) })"
        case "accounts": return mail.accounts.map { "\($0.messages) headers left \($0.headersLeft) content left \($0.contentLeft)" }.joined(separator: "; ")
        case "state":
            return "listed \(mail.listing.entries.count) selected \(mail.selected.count) opened \(mail.opened?.messages.count ?? 0) notice \(mail.notice.map { "\($0)" } ?? "-") outgoing \(mail.outgoing.map { "\($0.state)" }) writing \(mail.writings.count) problem \(mail.problem ?? "-") focus \(front?.firstResponder.map { String(describing: type(of: $0)) } ?? "-") subject \(mail.opened?.messages.last?.subject ?? "-")"
        default: return "unknown"
        }
        return "ok"
    }
    private static func table(_ v: NSView) -> NSTableView? { v as? MessageTable.Table ?? v.subviews.lazy.compactMap(table).first }
    private static func page(_ v: NSView) -> PageView? { v as? PageView ?? v.subviews.lazy.compactMap(page).first }
    private static let pulse = Pulse()
    private var front: NSWindow? {
        let l = NSApp.orderedWindows.filter { $0.isVisible && $0.canBecomeKey }
        return l.first?.attachedSheet ?? l.first
    }
    // Pages go by the key's place on the keyboard, not by its letter.
    private static let codes: [String: UInt16] = ["a": 0, "s": 1, "f": 3, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "i": 34, "j": 38, "n": 45, "m": 46, "p": 35, "u": 32, ",": 43]
    /// Such as "cmd+shift+r".
    private func press(_ s: String) -> String {
        let parts = s.split(separator: "+").map(String.init), names: [String: (String, UInt16)] = [
            "return": ("\r", 36), "delete": ("\u{7F}", 51), "tab": ("\t", 48), "down": ("\u{F701}", 125), "up": ("\u{F700}", 126), "escape": ("\u{1B}", 53),
        ]
        var flags: NSEvent.ModifierFlags = []
        if parts.contains("cmd") { flags.insert(.command) }
        if parts.contains("shift") { flags.insert(.shift) }
        if parts.contains("opt") { flags.insert(.option) }
        if parts.contains("ctrl") { flags.insert(.control) }
        let (c, code) = names[parts.last!] ?? (parts.last!, Self.codes[parts.last!] ?? 0)
        return send(c, code, flags)
    }
    @discardableResult private func send(_ c: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags) -> String {
        // The app stays behind the person's own windows, so it has no key window to ask for.
        guard let w = front else { return "no window" }
        let shortcut = !flags.isDisjoint(with: [.command, .control])
        for kind in [NSEvent.EventType.keyDown, .keyUp] {
            guard let e = NSEvent.keyEvent(with: kind, location: .zero, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: w.windowNumber,
                                           context: nil, characters: c, charactersIgnoringModifiers: c, isARepeat: false, keyCode: code) else { continue }
            if shortcut {
                if kind == .keyUp { continue }
                if w.performKeyEquivalent(with: e) { return "window took it" }
                return NSApp.mainMenu?.performKeyEquivalent(with: e) == true ? "menu took it" : "nobody took it"
            }
            // Through the queue, because a list of suggestions runs an event loop of its own.
            NSApp.postEvent(e, atStart: false)
        }
        return "ok"
    }
}

/// Asks the main thread for a sign of life all the time, and notes how long each one took.
private nonisolated final class Pulse: @unchecked Sendable {
    private let lock = NSLock()
    private var late: [Int] = []
    init() {
        Thread.detachNewThread { [self] in
            while true {
                let t = ContinuousClock.now, done = DispatchSemaphore(value: 0)
                DispatchQueue.main.async { done.signal() }
                done.wait()
                let took = Int((ContinuousClock.now - t) / .milliseconds(1))
                if took > 4 { lock.withLock { late.append(took) } }
                Thread.sleep(forTimeInterval: 0.004)
            }
        }
    }
    func take() -> [Int] { lock.withLock { defer { late = [] }; return late.sorted(by: >) } }
}
