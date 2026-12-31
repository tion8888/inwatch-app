import BackgroundTasks
import Bridge
import SwiftUI

/// What the shared code asks for by this name.
enum Delegate { static var mail: Mail? }

@main struct InWatchApp: App {
    @Environment(\.scenePhase) private var phase
    private let start: Result<Mail, Error>

    init() {
        #if DEBUG
        // A tapped notification starts the app without the settings of the test, so they are kept for the next start.
        let names = ["INWATCH_DEMO", "INWATCH_DEMO_FOLDER", "INWATCH_DEMO_NOTES"], env = ProcessInfo.processInfo.environment
        if env["INWATCH_DEMO"] == nil, let l = UserDefaults.standard.dictionary(forKey: "demo") as? [String: String] { for (k, v) in l { setenv(k, v, 1) } }
        UserDefaults.standard.set(env["INWATCH_DEMO_NOTES"] == nil ? nil : env.filter { names.contains($0.key) }, forKey: "demo")
        #endif
        start = Result {
            if let d = try Demo.asked() {
                let m = try Mail(folder: d.folder, keys: d, testServers: d.servers.merging(d.calendars) { a, _ in a })
                for a in d.servers.keys.sorted() where !d.empty && !m.accounts.contains(where: { $0.address == a }) { _ = try m.use(SignedIn(address: a, secret: "refresh-3"), of: d.microsoft.contains(a) ? .microsoft : .google) }
                for a in d.others.keys.sorted() where !d.empty { if let s = d.found(a) { _ = try m.use(s, password: "app-password", called: "iCloud") } }
                return m
            }
            return try Mail(folder: .applicationSupportDirectory.appending(path: Vault.service), keys: KeychainKeys())
        }
        Delegate.mail = try? start.get()
        #if DEBUG
        if let t = ProcessInfo.processInfo.environment["INWATCH_DEMO_THEME"].flatMap(Theme.init) { Delegate.mail?.set("theme", t.rawValue) }
        #endif
        Delegate.mail?.showTheme()
        // A phone has less room than a computer. Whoever wants more chooses it under Accounts and Sync.
        if let m = Delegate.mail, m.setting("keep.chosen") == nil {
            // The invented mail is only weeks old.
            let days = Demo() == nil ? nil : ProcessInfo.processInfo.environment["INWATCH_DEMO_KEEP"].flatMap(UInt32.init)
            m.attempt { try m.core.setKeepDays(days: days ?? 90) }
            m.set("keep.chosen", "yes")
        }
        Downloads.shared.prepare()
        if let m = Delegate.mail { SyncLog.shared.begin(m) }
        // Copies of attachments opened last time.
        try? FileManager.default.removeItem(at: FileManager.default.temporaryDirectory.appending(path: "Attachments"))
    }
    var body: some Scene {
        WindowGroup {
            switch start {
            case .success(let mail): Home().environment(mail).background(Touches { mail.hurry() }).background(Always(dark: Theme.now.isDark)).onOpenURL { mail.write(to: $0) }
            case .failure(let e):
                ContentUnavailableView("InWatch could not open your mail", systemImage: "exclamationmark.triangle", description: Text(e.words))
            }
        }
        .onChange(of: phase) { _, new in
            guard let mail = Delegate.mail else { return }
            switch new {
            case .background: Away.shared.left(mail)
            case .active: Away.shared.back(mail)
            default: break
            }
        }
        .backgroundTask(.appRefresh(Away.look)) { await Away.shared.lookNow() }
    }
}

/// What happens while InWatch is not on screen. iOS stops an app a few seconds after the person leaves it, and
/// wakes it now and then for less than half a minute.
final class Away {
    static let shared = Away()
    nonisolated static let look = Bundle.main.bundleIdentifier! + ".look"
    private var leaving: Task<Void, Never>?
    private var paused = false

    /// Saves what is being written, lets a sent message go out, and then closes every connection.
    func left(_ mail: Mail) {
        let r = BGAppRefreshTaskRequest(identifier: Self.look)
        r.earliestBeginDate = .now.addingTimeInterval(15 * 60)
        try? BGTaskScheduler.shared.submit(r)
        Downloads.shared.plan(mail)
        SyncLog.shared.add("Left InWatch")
        var time = UIBackgroundTaskIdentifier.invalid
        func over() {
            UIApplication.shared.endBackgroundTask(time)
            time = .invalid
        }
        time = UIApplication.shared.beginBackgroundTask { [self] in
            leaving?.cancel()
            // A download that iOS allows goes on.
            if !Downloads.shared.runs { stop(mail) }
            over()
        }
        leaving?.cancel()
        leaving = Task {
            await finish(mail)
            if !Task.isCancelled, !Downloads.shared.runs { stop(mail) }
            over()
        }
    }
    func back(_ mail: Mail) {
        leaving?.cancel()
        leaving = nil
        SyncLog.shared.add("InWatch on screen")
        wake(mail)
    }
    func wake(_ mail: Mail) {
        guard paused else { return }
        paused = false
        mail.resume()
        SyncLog.shared.active("Connecting")
    }
    func stop(_ mail: Mail) {
        guard !paused else { return }
        paused = true
        mail.pause()
        SyncLog.shared.away("Connections closed")
    }
    private func finish(_ mail: Mail) async {
        for w in mail.writings.values { await w.save() }
        await mail.settled()
        // About as long as iOS allows, with time to spare for closing.
        let end = Moment.now + 20_000
        while !mail.arrivals.isEmpty, .now < end, !Task.isCancelled { try? await Task.sleep(for: .milliseconds(200)) }
        func going() -> [Outgoing] {
            mail.readOutgoing()
            return mail.outgoing.filter { o in
                [.queued, .submitting].contains(o.state) && (o.sendAt ?? 0) < end + 40_000 && mail.accounts.first { $0.id == o.account }?.sendProblem == nil
            }
        }
        // A long undo time would end after iOS has stopped the app.
        for o in going() where o.state == .queued && (o.sendAt ?? 0) > .now + 8_000 { _ = try? mail.core.reschedule(id: o.id, at: .now + 8_000) }
        while !going().isEmpty, .now < end, !Task.isCancelled { try? await Task.sleep(for: .milliseconds(200)) }
    }

    /// iOS lets the app look for new mail. It decides itself how often.
    func lookNow() async {
        guard let mail = Delegate.mail, UIApplication.shared.applicationState != .active else { return }
        let began = Moment.now
        SyncLog.shared.add("iOS lets InWatch look for new mail")
        wake(mail)
        while .now < began + 20_000, !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(500))
            await mail.refresh()
            if mail.accounts.allSatisfy({ $0.receiveProblem != nil || !$0.connected || ($0.receivedAt ?? 0) > began }) { break }
        }
        // The person may have opened the app in the meantime.
        if UIApplication.shared.applicationState != .active { left(mail) }
    }
}

extension Mail {
    func showTheme() {
        settleTheme(dark: UITraitCollection.current.userInterfaceStyle == .dark)
        Theme.now = theme
    }
}

/// Keeps the window as light or dark as the theme, sheets included, whatever the phone is.
private struct Always: UIViewRepresentable {
    let dark: Bool
    func makeUIView(context: Context) -> Holder { Holder() }
    func updateUIView(_ v: Holder, context: Context) { v.dark = dark }
    final class Holder: UIView {
        var dark = false { didSet { apply() } }
        override func didMoveToWindow() { super.didMoveToWindow(); isUserInteractionEnabled = false; apply() }
        private func apply() { window?.overrideUserInterfaceStyle = dark ? .dark : .light }
    }
}

/// Tells of every touch in the window, sheets included, and leaves each to whoever it is for.
private struct Touches: UIViewRepresentable {
    let touched: () -> Void
    func makeUIView(context: Context) -> Watcher { Watcher(touched) }
    func updateUIView(_: Watcher, context: Context) {}

    final class Watcher: UIView, UIGestureRecognizerDelegate {
        private let sensor: Sensor
        init(_ touched: @escaping () -> Void) {
            sensor = Sensor(touched)
            super.init(frame: .zero)
            isUserInteractionEnabled = false
            sensor.delegate = self
        }
        required init?(coder: NSCoder) { nil }
        override func didMoveToWindow() {
            super.didMoveToWindow()
            sensor.view?.removeGestureRecognizer(sensor)
            window?.addGestureRecognizer(sensor)
        }
        func gestureRecognizer(_: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith _: UIGestureRecognizer) -> Bool { true }
    }
    final class Sensor: UIGestureRecognizer {
        private let touched: () -> Void
        init(_ touched: @escaping () -> Void) {
            self.touched = touched
            super.init(target: nil, action: nil)
            (cancelsTouchesInView, delaysTouchesBegan, delaysTouchesEnded) = (false, false, false)
        }
        override func touchesBegan(_: Set<UITouch>, with _: UIEvent) { touched(); state = .failed }
    }
}
