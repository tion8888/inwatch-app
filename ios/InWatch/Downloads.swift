import BackgroundTasks
import Bridge
import SwiftUI

/// Goes on getting older mail while InWatch is not on screen: when the person asks for it, and at night while the
/// phone is charging. Both end when iOS says so, and the next one continues where the last one stopped.
@Observable final class Downloads {
    static let shared = Downloads()
    // iOS takes only names that begin with the app's own, as in Info.plist.
    nonisolated static let asked = Bundle.main.bundleIdentifier! + ".download."
    nonisolated static let night = Bundle.main.bundleIdentifier! + ".night"
    /// What iOS lets run at the moment. InWatch stays connected as long.
    @ObservationIgnored private var task: BGTask?
    @ObservationIgnored private var work: Task<Void, Never>?
    /// True from the tap on the button until it is all here or iOS ends it.
    private(set) var going = false
    @ObservationIgnored private var share = Share()
    @ObservationIgnored private var moved = Date.now
    private static let title = "Getting older mail"
    var runs: Bool { task != nil }

    /// iOS wants to know this before the app has finished starting.
    func prepare() { register(Self.night) }
    @discardableResult private func register(_ id: String) -> Bool {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: id, using: .main) { t in
            nonisolated(unsafe) let t = t
            MainActor.assumeIsolated { Self.shared.run(t) }
        }
    }

    static func waits(_ mail: Mail) -> Bool { mail.accounts.contains { $0.connected && (!$0.complete || $0.headersLeft + $0.contentLeft > 0) } }

    /// The person asked for it, with InWatch on screen. iOS shows how far it is, and a way to stop it.
    func start(_ mail: Mail) {
        guard !going else { return }
        // Each needs a name of its own.
        let id = Self.asked + UUID().uuidString
        let r = BGContinuedProcessingTaskRequest(identifier: id, title: Self.title, subtitle: Self.words(mail))
        // Not later: the person is about to leave.
        r.strategy = .fail
        guard register(id) else { return refused(mail, "register") }
        do { try BGTaskScheduler.shared.submit(r) } catch { return refused(mail, "\((error as NSError).code)") }
        going = true
        SyncLog.shared.add("Download asked to go on in the background")
    }
    private func refused(_ mail: Mail, _ why: String) {
        SyncLog.shared.add("iOS refused to go on in the background (\(why))")
        mail.problem = "iOS does not allow this right now. InWatch goes on while it is open, and while your iPhone is charging."
    }
    /// For the night, or whenever the phone is charging and not in use.
    func plan(_ mail: Mail) {
        guard Self.waits(mail) else { return }
        let r = BGProcessingTaskRequest(identifier: Self.night)
        (r.requiresNetworkConnectivity, r.requiresExternalPower) = (true, true)
        try? BGTaskScheduler.shared.submit(r)
    }

    private func run(_ t: BGTask) {
        guard let mail = Delegate.mail else { return t.setTaskCompleted(success: false) }
        if task != nil {
            // One is enough, and the one that the person asked for lasts longer.
            guard t is BGContinuedProcessingTask else { return t.setTaskCompleted(success: true) }
            let night = task
            work?.cancel()
            (task, work) = (nil, nil)
            night?.setTaskCompleted(success: true)
        }
        task = t
        // iOS calls this on a thread of its own.
        let id = ObjectIdentifier(t)
        t.expirationHandler = { @Sendable in DispatchQueue.main.async { MainActor.assumeIsolated { Self.shared.end(.stopped, id) } } }
        Away.shared.wake(mail)
        SyncLog.shared.add(t is BGContinuedProcessingTask ? "Background download began" : "Background download began while charging")
        work = Task {
            // The accounts were read while their connections were closed, and would look as if nothing were left.
            await mail.refresh()
            guard !Task.isCancelled else { return }
            (share, moved) = (Share(), .now)
            while !Task.isCancelled, Self.waits(mail) {
                if share.count(mail.accounts.filter(\.connected)) { moved = .now }
                if let c = t as? BGContinuedProcessingTask {
                    c.progress.totalUnitCount = share.all
                    c.progress.completedUnitCount = share.done
                    // iOS may ask whether to go on when nothing came for a while. Then this says why.
                    let slow = mail.accounts.first { $0.connected && $0.receiveProblem?.contains("slow down") == true }
                    c.updateTitle(Self.title, subtitle: Self.words(mail) + (slow.map { ", waiting for \(mail.serviceName($0.id))" } ?? ""))
                }
                // Without a connection to any account there is nothing to wait for.
                if mail.accounts.allSatisfy({ !$0.connected || $0.receiveProblem.map(OutboxState.needsSignIn) == true }) { return end(.failed, id) }
                try? await Task.sleep(for: .seconds(2))
            }
            if !Task.isCancelled { end(.finished, id) }
        }
    }
    private enum End { case finished, stopped, failed }
    private func end(_ how: End, _ id: ObjectIdentifier) {
        guard let t = task, ObjectIdentifier(t) == id else { return }
        let line = switch how {
        case .finished: "Background download finished"
        // iOS does not say which. It also ends one that brings nothing new for a while.
        case .stopped: "Background download ended by iOS or by you, \(Int(Date.now.timeIntervalSince(moved))) s after the last progress (\(share.done) of \(share.all))"
        case .failed: "Background download ended: no account can connect"
        }
        SyncLog.shared.add(line)
        work?.cancel()
        (task, work) = (nil, nil)
        if let c = t as? BGContinuedProcessingTask {
            going = false
            if how == .stopped { c.updateTitle(Self.title, subtitle: "Continues when you open InWatch") }
        }
        // Closes the connections first, because iOS stops the app right after this.
        if let mail = Delegate.mail, UIApplication.shared.applicationState != .active {
            Away.shared.stop(mail)
            plan(mail)
        }
        // Being stopped is no failure: nothing is lost, and the rest follows. "false" would have iOS show an alarm.
        t.setTaskCompleted(success: how != .failed)
    }

    static func words(_ mail: Mail) -> String {
        let l = mail.accounts.filter { $0.connected && $0.headersLeft > 0 }
        guard !l.isEmpty else { return waits(mail) ? "The text of your messages" : "All here" }
        let all = l.reduce(0) { $0 + $1.messages }, left = l.reduce(0) { $0 + $1.headersLeft }
        return "\((all - left).formatted()) of \(all.formatted())\(l.allSatisfy(\.complete) ? "" : "+")"
    }
}

/// Under the bars of an account whose older mail is still coming.
struct Downloading: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        let d = Downloads.shared
        Section {
            if d.going {
                Label("Goes on when you leave InWatch", systemImage: "checkmark")
            } else {
                Button("Go On When I Leave InWatch", systemImage: "arrow.down.circle") { d.start(mail) }
            }
        } footer: {
            Text("The newest mail comes first, and new mail does not wait. Older mail follows while InWatch is open or your iPhone is charging. It always continues where it stopped.")
        }
    }
}
