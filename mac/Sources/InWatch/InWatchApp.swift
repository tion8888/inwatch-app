import AppKit
import Bridge
import SwiftUI

@main struct InWatchApp: App {
    @NSApplicationDelegateAdaptor private var delegate: Delegate
    private let start: Result<Mail, Error>

    init() {
        start = Result {
            if let d = try Demo.asked() {
                DemoControl.watchForCrashes()
                let m = try Mail(folder: d.folder, keys: d, testServers: d.servers.merging(d.calendars) { a, _ in a })
                for a in d.servers.keys.sorted() where !d.empty && !m.accounts.contains(where: { $0.address == a }) { _ = try m.use(SignedIn(address: a, secret: "refresh-3"), of: d.microsoft.contains(a) ? .microsoft : .google) }
                for a in d.others.keys.sorted() where !d.empty { if let s = d.found(a) { _ = try m.use(s, password: "app-password", called: "iCloud") } }
                Delegate.control = DemoControl(d, m)
                return m
            }
            // Not "InWatch": the command line trial keeps its own database there.
            return try Mail(folder: .applicationSupportDirectory.appending(path: Vault.service), keys: KeychainKeys())
        }
        Delegate.mail = try? start.get()
    }
    var body: some Scene {
        Window("InWatch", id: "main") {
            switch start {
            case .success(let mail): MainWindow().themedWindow().dialogPreventsAppTermination(false).environment(mail).onOpenURL { mail.write(to: $0) }
            case .failure(let e): StartProblem(error: e)
            }
        }
        .defaultSize(width: 1440, height: 900)
        .commands { if let mail = Delegate.mail { Menus(mail: mail) } }
        WindowGroup("New message", id: "write", for: Int64.self) { $id in
            if let mail = Delegate.mail { WritingWindow(id: id).themedWindow().dialogPreventsAppTermination(false).environment(mail) }
        }
        .defaultSize(width: 760, height: 720).restorationBehavior(.disabled).commandsRemoved()
        Window("Accounts and Sync", id: "sync") {
            if let mail = Delegate.mail { AccountsAndSync().environment(mail) }
        }
        .defaultSize(width: 860, height: 640).restorationBehavior(.disabled)
        Window("Rule", id: "rule") {
            if let mail = Delegate.mail { RuleWindow().dialogPreventsAppTermination(false).environment(mail) }
        }
        .defaultSize(width: 640, height: 640).windowResizability(.contentMinSize).restorationBehavior(.disabled).commandsRemoved()
        Window("Keyboard Shortcuts", id: "keys") { ShortcutList() }
            .windowResizability(.contentSize).restorationBehavior(.disabled).commandsRemoved()
        Settings { if let mail = Delegate.mail { SettingsWindow().dialogPreventsAppTermination(false).environment(mail) } }
    }
}

struct StartProblem: View {
    let error: Error
    var body: some View {
        ContentUnavailableView {
            Label("InWatch could not open your mail", systemImage: "exclamationmark.triangle")
        } description: { Text(error.words).textSelection(.enabled) } actions: { Button("Quit") { NSApp.terminate(nil) } }
            .frame(minWidth: 520, minHeight: 320)
    }
}

final class Delegate: NSObject, NSApplicationDelegate {
    static var mail: Mail?
    static var control: DemoControl?
    /// Receiving and sending must not slow down when no window is in front.
    private var awake: (any NSObjectProtocol)?

    func applicationDidFinishLaunching(_: Notification) {
        awake = ProcessInfo.processInfo.beginActivity(options: .userInitiatedAllowingIdleSystemSleep, reason: "Receiving and sending mail")
        NSApp.setActivationPolicy(.regular)
        // Otherwise macOS ignores a request to quit, without a word, while a sheet or a question is open on a window.
        NotificationCenter.default.addObserver(forName: NSWindow.willBeginSheetNotification, object: nil, queue: .main) { _ in
            Task { @MainActor in for w in NSApp.windows { w.attachedSheet?.preventsApplicationTerminationWhenModal = false } }
        }
        Self.mail?.showTheme()
        Copies.removeLeftovers()
    }
    func applicationWillTerminate(_: Notification) { Copies.remove() }
    func applicationShouldTerminateAfterLastWindowClosed(_: NSApplication) -> Bool { false }

    /// Saves what is being written, and lets a message in its undo time go out first. That one was meant to be sent.
    func applicationShouldTerminate(_: NSApplication) -> NSApplication.TerminateReply {
        guard let mail = Self.mail else { return .terminateNow }
        // Messages are saved while they are written, but an event only when the person says so.
        let event = mail.planner.draft ?? mail.planner.cutOff
        mail.planner.cutOff = nil
        if let event {
            let a = NSAlert()
            a.messageText = "The open event is not saved"
            a.informativeText = "If you quit now, what you changed in it is lost."
            a.addButton(withTitle: "Keep Open")
            a.addButton(withTitle: "Quit")
            if a.runModal() == .alertFirstButtonReturn {
                mail.planner.draft = event
                return .terminateCancel
            }
        }
        Task {
            for w in mail.writings.values { await w.save() }
            await mail.settled()
            @MainActor func stays(_ title: String, _ text: String) -> Bool {
                let a = NSAlert()
                a.messageText = title
                a.informativeText = text
                a.addButton(withTitle: "Keep Open")
                a.addButton(withTitle: "Quit")
                return a.runModal() == .alertFirstButtonReturn
            }
            let patience = Date.now.addingTimeInterval(8)
            while !mail.arrivals.isEmpty, Date.now < patience { try? await Task.sleep(for: .milliseconds(100)) }
            if !mail.arrivals.isEmpty, stays("Files are still being added to a message", "If you quit now, they will be missing in the draft.") {
                return NSApp.reply(toApplicationShouldTerminate: false)
            }
            let soon = Moment.now + 60_000
            @MainActor func leaving() -> [Outgoing] {
                mail.readOutgoing()
                return mail.outgoing.filter { o in
                    [.queued, .submitting].contains(o.state) && (o.sendAt ?? 0) < soon && mail.accounts.first { $0.id == o.account }?.sendProblem == nil
                }
            }
            for o in leaving() where o.state == .queued { _ = try? mail.core.reschedule(id: o.id, at: .now) }
            let end = Date.now.addingTimeInterval(8)
            while !leaving().isEmpty, Date.now < end { try? await Task.sleep(for: .milliseconds(100)) }
            // Also those that cannot go out now, for example without a network.
            let left = mail.outgoing.count { [.queued, .submitting].contains($0.state) && ($0.sendAt ?? 0) < soon }
            if left > 0, stays(left == 1 ? "A message is not sent yet" : "\(left) messages are not sent yet",
                               "InWatch sends when it is open. If you quit now, it tries again the next time you open it.") {
                return NSApp.reply(toApplicationShouldTerminate: false)
            }
            NSApp.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}

struct Menus: Commands {
    let mail: Mail
    /// SwiftUI brings a menu up to date only when someone opens it. Until then its shortcuts would still do
    /// what they did on the other screen, such as a new message in place of a new event.
    static func renew() {
        Task {
            try? await Task.sleep(for: .milliseconds(1))
            for case let m? in NSApp.mainMenu?.items.map(\.submenu) ?? [] {
                m.delegate?.menuNeedsUpdate?(m)
                m.delegate?.menuWillOpen?(m)
                m.delegate?.menuDidClose?(m)
            }
        }
    }
    @Environment(\.openWindow) private var openWindow

    var body: some Commands {
        CommandGroup(replacing: .newItem) { NewItems(mail: mail) }
        CommandGroup(replacing: .printItem) {
            Button("Print…") { if mail.screen == .mail { mail.print() } }.keyboardShortcut("p")
        }
        CommandGroup(replacing: .undoRedo) {
            // A text being edited has its own undo.
            Button("Undo") { if !editing || !NSApp.sendAction(Selector(("undo:")), to: nil, from: nil) { mail.undo() } }.keyboardShortcut("z")
            Button("Redo") { NSApp.sendAction(Selector(("redo:")), to: nil, from: nil) }.keyboardShortcut("z", modifiers: [.command, .shift])
        }
        CommandGroup(replacing: .textEditing) {
            Button("Search All Mail…") { openMain(); mail.openSearch() }.keyboardShortcut("f", modifiers: [.command, .option])
            Button("Find in Message…") { if mail.opened != nil { mail.finding = true } }.keyboardShortcut("f")
            Button("Find Next") { mail.findStep = 1 }.keyboardShortcut("g")
            Button("Find Previous") { mail.findStep = -1 }.keyboardShortcut("g", modifiers: [.command, .shift])
        }
        CommandGroup(after: .pasteboard) {
            Button("Paste and Match Style") { NSApp.sendAction(#selector(NSTextView.pasteAsPlainText(_:)), to: nil, from: nil) }.keyboardShortcut("v", modifiers: [.command, .option, .shift])
        }
        CommandGroup(replacing: .help) {
            Button("Keyboard Shortcuts") { openWindow(id: "keys") }.keyboardShortcut("?")
            // Put there by build.sh.
            Button("Licenses") { if let r = Bundle.main.resourceURL { NSWorkspace.shared.open(r.appending(path: "Licenses")) } }
        }
        CommandGroup(before: .sidebar) {
            Button("Mail") { mail.screen = .mail; openMain() }.keyboardShortcut("1")
            Button("Calendar") { mail.screen = .calendar; openMain() }.keyboardShortcut("2")
            Divider()
        }
        // One menu for both, because they share some shortcuts.
        CommandMenu("Actions") { ActionMenu(mail: mail) }
    }
    private func openMain() { openWindow(id: "main") }
}

// What depends on the screen is in views. SwiftUI follows changes there, and not in `Commands` itself, where
// the menu kept the mail actions while the calendar was open.
private struct NewItems: View {
    let mail: Mail
    @Environment(\.openWindow) private var openWindow
    var body: some View {
        if mail.screen == .calendar {
            Button("New Event") { mail.planner.write() }.keyboardShortcut("n")
            Button("New Message") { mail.newMessage() }
        } else {
            Button("New Message") { mail.newMessage() }.keyboardShortcut("n")
            Button("New Event") { openWindow(id: "main"); mail.screen = .calendar; mail.planner.write() }
        }
    }
}
private struct ActionMenu: View {
    let mail: Mail
    var body: some View { if mail.screen == .calendar { EventMenu(plan: mail.planner) } else { MessageMenu(mail: mail) } }
}

/// Nothing here is ever dimmed: SwiftUI can be late to notice a selection, and a dimmed item swallows its
/// shortcut. An action without anything to act on does nothing.
/// Whether the cursor is in a text, where some keys mean something else.
private var editing: Bool {
    guard let r = (NSApp.keyWindow ?? (Delegate.control == nil ? nil : NSApp.orderedWindows.first { $0.isVisible && $0.canBecomeKey }))?.firstResponder else { return false }
    if r is NSTextView { return true }
    return (r as? NSView).map { v in sequence(first: v, next: \.superview).contains { ($0 as? PageView)?.onFiles != nil } } ?? false
}
/// Runs an action of the menu, unless its keys belong to the text being edited. Losing a message that way would be worse.
private func unlessEditing(_ text: Selector, _ action: () -> Void) {
    if editing { NSApp.sendAction(text, to: nil, from: nil) } else { action() }
}

private struct EventMenu: View {
    @Bindable var plan: Planner
    var body: some View {
        Button("Edit…") { if let e = plan.opened { plan.edit(e) } }.keyboardShortcut("e")
        Button("Delete…") { unlessEditing(#selector(NSResponder.deleteToBeginningOfLine(_:))) { if let e = plan.opened { plan.delete(e) } } }.keyboardShortcut(.delete)
        Divider()
        Button("Today") { plan.today() }.keyboardShortcut("t")
        Button("Next") { plan.step(1) }.keyboardShortcut(.rightArrow, modifiers: [.command, .option])
        Button("Previous") { plan.step(-1) }.keyboardShortcut(.leftArrow, modifiers: [.command, .option])
        Divider()
        ForEach(Array(Planner.View.allCases.enumerated()), id: \.element) { i, v in
            Toggle(v.words, isOn: Binding { plan.view == v } set: { _ in plan.view = v }).keyboardShortcut(KeyEquivalent(Character("\(i + 1)")), modifiers: [.command, .option])
        }
    }
}

private struct MessageMenu: View {
    let mail: Mail
    var body: some View {
        Button("Reply") { mail.answer(.sender) }.keyboardShortcut("r")
        Button("Reply All") { mail.answer(.all) }.keyboardShortcut("r", modifiers: [.command, .shift])
        Button("Forward") { mail.answer(.forward) }.keyboardShortcut("j")
        Divider()
        Button("Archive") { unlessEditing(#selector(NSResponder.moveToEndOfParagraph(_:))) { mail.archive() } }.keyboardShortcut("e", modifiers: .control)
        Button("Delete") { unlessEditing(#selector(NSResponder.deleteToBeginningOfLine(_:))) { mail.trash() } }.keyboardShortcut(.delete)
        Button("Snooze…") { if mail.canChange && (!mail.putAway || mail.spot == .snoozed) { mail.snoozePicker = true } }.keyboardShortcut("s", modifiers: .control)
        Button("Move to Folder…") { if mail.canChange { mail.movePicker = true } }.keyboardShortcut("m", modifiers: [.command, .shift])
        Button("Move to Spam") { mail.junk() }
        Button("New Rule from This Message…") { mail.newRule() }
        Divider()
        Button("Mark as Read") { mail.mark(unread: false) }.keyboardShortcut("t")
        Button("Mark as Unread") { mail.mark(unread: true) }.keyboardShortcut("t", modifiers: [.command, .shift])
        Button(mail.flagged ? "Remove Flag" : "Flag") { mail.flag() }
        Divider()
        Button("Next Message") { mail.step(1) }.keyboardShortcut("]", modifiers: .control)
        Button("Previous Message") { mail.step(-1) }.keyboardShortcut("[", modifiers: .control)
        Divider()
        AloudMenu(mail: mail)
        Divider()
        Button("Send and Receive Now") { mail.core.checkNow() }.keyboardShortcut("k", modifiers: [.command, .control])
    }
}

extension Mail {
    func print(to file: URL? = nil) {
        let w = NSApp.windows.first { $0.isVisible && $0.identifier?.rawValue.contains("main") == true }
        if let o = opened { Printing.print(o, core: core, from: w, to: file) }
    }
    func openInGmail() { if let m = opened?.messages.last { openInGmail(account: m.account, id: m.thread) } }
    func openInGmail(account: Int64, id: String) {
        guard let a = accounts.first(where: { $0.id == account }), service(a) == .google else { return }
        var c = URLComponents(string: "https://mail.google.com/mail/u/")!
        c.queryItems = [URLQueryItem(name: "authuser", value: a.address)]
        c.fragment = "all/\(id)"
        if let u = c.url { NSWorkspace.shared.open(u) }
    }
}
