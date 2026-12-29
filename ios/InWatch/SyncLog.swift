import Bridge
import Network
import SwiftUI

/// What syncing did on this phone, to find out later why mail did not come. It stays here unless the person shares
/// it, and names no address, sender, subject or server.
@Observable final class SyncLog {
    static let shared = SyncLog()
    static let most = 256 * 1024
    let file: URL
    private(set) var changed = 0
    @ObservationIgnored private var seen: [Int64: Seen] = [:]
    @ObservationIgnored private let monitor = NWPathMonitor()
    @ObservationIgnored private var way = ""
    /// While InWatch is on screen or iOS lets it work. Otherwise nothing is expected to come in.
    @ObservationIgnored private var since: Moment? = .now

    private struct Seen {
        var problems: [String?] = []
        var error: Int64?
        var refused = 0
        var checked: Moment?
        var late = false
        var counts = ""
        var at: Moment = 0
        var done = false
    }

    init(file: URL? = nil) {
        // A trial with invented mail keeps its own.
        let folder = Demo() == nil ? URL.applicationSupportDirectory : FileManager.default.temporaryDirectory
        self.file = file ?? folder.appending(path: "Sync log.txt")
        guard file == nil else { return }
        monitor.pathUpdateHandler = { @Sendable p in
            let way = p.status != .satisfied ? "none" : p.usesInterfaceType(.wifi) ? "Wi-Fi" : p.usesInterfaceType(.cellular) ? "mobile" : "other"
            let words = way + (p.isConstrained ? ", low data mode" : "")
            DispatchQueue.main.async { MainActor.assumeIsolated { SyncLog.shared.network(words) } }
        }
        monitor.start(queue: .main)
    }

    func begin(_ mail: Mail) {
        let i = Bundle.main.infoDictionary ?? [:]
        add("InWatch \(i["CFBundleShortVersionString"] ?? "?") (\(i["CFBundleVersion"] ?? "?")) started, iOS \(UIDevice.current.systemVersion)")
        mail.refreshed = { [unowned self, unowned mail] in look(mail) }
        look(mail)
    }
    func active(_ words: String) {
        since = .now
        for k in seen.keys { seen[k]!.late = false }
        add(words)
    }
    func away(_ words: String) {
        since = nil
        add(words)
    }
    private func network(_ now: String) {
        if now != way { add("Network: \(now)") }
        way = now
    }

    /// Writes down what is different from the last time.
    func look(_ mail: Mail, now: Moment = .now) {
        for (i, a) in mail.accounts.enumerated() { look(a, "Account \(i + 1) (\(mail.service(a) == .other ? "other" : mail.service(a).name))", now) }
        let l = Set(mail.accounts.map(\.id))
        seen = seen.filter { l.contains($0.key) }
    }
    func look(_ a: Account, _ name: String, _ now: Moment) {
        var s = seen[a.id] ?? Seen()
        let first = seen[a.id] == nil
        // Connecting takes a moment.
        let connecting = !a.connected && since.map { now - $0 < 10_000 } ?? false
        let receiving = a.connected ? a.receiveProblem : connecting ? s.problems.first ?? nil : "not connected"
        let problems = [receiving, a.sendProblem, a.changesProblem]
        // Closed connections are how InWatch rests.
        if since != nil {
            for (k, what) in ["receiving", "sending", "your changes"].enumerated() where (first ? nil : s.problems[k]) != problems[k] {
                add("\(name) \(what): \(problems[k].map(Self.safe) ?? "works again")")
            }
            s.problems = problems
        } else if first { s.problems = [nil, nil, nil] }
        // What went wrong and was tried again by itself. The same thing over and over is only counted.
        if let e = a.lastError, let at = a.lastErrorAt, at != s.error {
            if !first, e != a.receiveProblem {
                if s.refused == 0 { add("\(name) tried again after: \(Self.safe(e))") }
                s.refused += 1
            }
            s.error = at
        }
        if let since, a.connected, now - max(a.receivedAt ?? 0, since) > 180_000, !s.late {
            s.late = true
            add("\(name) no successful check for 3 minutes")
        }
        if s.late, let r = a.receivedAt, let c = s.checked, r > c {
            s.late = false
            add("\(name) checked again after \((r - c) / 1000) s")
        }
        s.checked = a.receivedAt
        let counts = "\(a.messages) messages\(a.complete ? "" : " so far"), \(a.headersLeft) without sender and subject, \(a.textLeft) of the others without text"
        let done = a.complete && a.headersLeft + a.contentLeft == 0
        if first || done != s.done || (counts != s.counts && now - s.at > 300_000) {
            add("\(name) \(counts)\(done ? ", all here" : "")\(s.refused > 1 ? ", tried again \(s.refused) times" : "")\(a.setAside > 0 ? ", \(a.setAside) could not be read" : "")")
            (s.counts, s.at, s.refused) = (counts, now, 0)
        }
        s.done = done
        seen[a.id] = s
    }

    /// Leaves out everything that could name a person, a message or a server.
    static func safe(_ s: String) -> String {
        var s = s
        for (p, by) in [
            (#"[a-z]+://\S+"#, "<link>"), (#"\S+@\S+"#, "<address>"), (#""[^"]*"|“[^”]*”|'[^' ][^']*'(?!\w)|<(?!link>|address>)[^>]*>"#, "<name>"),
            (#"\b([a-z0-9-]+\.)+[a-z]{2,}\b"#, "<server>"), (#"\b\d{1,3}(\.\d{1,3}){3}\b"#, "<server>"), (#"\b(?=\w*\d)[\w-]{10,}\b"#, "<number>"),
        ] { s = s.replacingOccurrences(of: p, with: by, options: [.regularExpression, .caseInsensitive]) }
        return String(s.replacingOccurrences(of: "\n", with: " ").prefix(200))
    }

    func add(_ words: String) {
        let line = Data("\(Date.now.formatted(Date.ISO8601FormatStyle(dateTimeSeparator: .space, timeZone: .current))) \(words)\n".utf8)
        changed += 1
        if let h = try? FileHandle(forWritingTo: file) {
            defer { try? h.close() }
            guard let size = try? h.seekToEnd() else { return }
            try? h.write(contentsOf: line)
            guard size > Self.most else { return }
        } else {
            var (file, values) = (self.file, URLResourceValues())
            try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? line.write(to: file)
            values.isExcludedFromBackup = true
            try? file.setResourceValues(values)
            return
        }
        // The older half goes.
        guard let all = try? Data(contentsOf: file) else { return }
        let rest = all.suffix(Self.most / 2)
        try? Data(rest[(rest.firstIndex(of: 10).map { $0 + 1 } ?? rest.startIndex)...]).write(to: file)
    }
    var lines: [String] { (try? String(contentsOf: file, encoding: .utf8))?.split(separator: "\n").map(String.init) ?? [] }
}

/// The log as it is, so that the person sees everything they would share.
struct SyncLogScreen: View {
    private let log = SyncLog.shared
    @State private var lines: [String] = []
    var body: some View {
        ThemedList {
            Section {
                ForEach(Array(lines.enumerated().reversed()), id: \.offset) { Text($0.element).font(.caption.monospaced()) }
            } header: {
                Text("This log stays on your iPhone unless you share it. It has times, numbers and problems, but no addresses, names, subjects or text of your mail.").textCase(nil)
            }
        }
        .foregroundStyle(Color.ink).navigationTitle("Sync Log").navigationBarTitleDisplayMode(.inline)
        .toolbar { ShareLink(item: log.file) }
        .onAppear { lines = log.lines }
        .onChange(of: log.changed) { lines = log.lines }
    }
}
