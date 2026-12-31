import Bridge
import Foundation

/// Who keeps the mail of an account.
enum Service: String, CaseIterable {
    case google, microsoft
    /// Any service that speaks IMAP, such as iCloud or Fastmail. `Mail.serviceName` knows which one.
    case other = "imap"
    var name: String { self == .google ? "Google" : self == .microsoft ? "Microsoft" : "the mail service" }
}

/// Where the app gets its secrets: the Keychain, or fixed values when it shows invented mail.
protocol Keys {
    func database(exists: Bool) throws -> Data
    /// What identifies InWatch itself, as opposed to the person: a file from Google, a client ID from Microsoft.
    func registration(_ s: Service) throws -> String?
    func save(registration: String, _ s: Service) throws
    /// The servers of an account at another service.
    func servers(of account: Int64) throws -> String?
    func save(servers: String, of account: Int64) throws
    func secret(of account: Int64) throws -> String?
    func save(secret: String, of account: Int64) throws
    /// Forgets the sign-in of an account.
    func remove(_ account: Int64) throws
}

struct KeychainKeys: Keys {
    let vault = Vault()
    func database(exists: Bool) throws -> Data { try vault.databaseKey(exists: exists) }
    /// One that the person entered comes first: a sign-in only works with the registration it was made with.
    func registration(_ s: Service) throws -> String? { try text("\(s.rawValue)-registration") ?? Self.builtIn(s) }
    /// The one that `build.sh` put into the app, if there was one.
    static func builtIn(_ s: Service, in folder: URL? = Bundle.main.resourceURL) -> String? {
        folder.flatMap { try? String(contentsOf: $0.appending(path: "Registrations/\(s.rawValue)"), encoding: .utf8) }.flatMap { $0.isEmpty ? nil : $0 }
    }
    func save(registration: String, _ s: Service) throws { try vault.save("\(s.rawValue)-registration", Data(registration.utf8)) }
    func secret(of account: Int64) throws -> String? { try text("sign-in-\(account)") }
    func save(secret: String, of account: Int64) throws { try vault.save("sign-in-\(account)", Data(secret.utf8)) }
    func servers(of account: Int64) throws -> String? { try text("servers-\(account)") }
    func save(servers: String, of account: Int64) throws { try vault.save("servers-\(account)", Data(servers.utf8)) }
    func remove(_ account: Int64) throws { vault.remove("sign-in-\(account)"); vault.remove("servers-\(account)") }
    private func text(_ name: String) throws -> String? { try vault.read(name).map { String(decoding: $0, as: UTF8.self) } }
}

/// For looking at the app with the fake server. It touches neither the Keychain nor the person's mail.
/// Set `INWATCH_DEMO` to "address=http://127.0.0.1:port", with a space between several and "microsoft:"
/// before the address of a Microsoft account. "imap:address=imap://127.0.0.1:port/port" is one with servers of its own. "calendar:address=http://…" adds its calendar. Set also `INWATCH_DEMO_FOLDER` to an empty folder.
/// The natural voice is kept there too. To use one that is already on this Mac, set `INWATCH_VOICES` to its folder.
/// An iPhone app that is not for testing has no demo, and neither has a Mac app built with `INWATCH_NO_DEMO=1`.
struct Demo: Keys {
    let servers: [String: String]
    let microsoft: Set<String>
    /// Calendar servers, as "calendar:" and the address.
    let calendars: [String: String]
    /// Accounts at other services: where they receive and send.
    let others: [String: String]
    private let kept = Kept()
    /// What the Keychain would keep, by account.
    final class Kept { var servers: [Int64: String] = [:], secrets: [Int64: String] = [:] }
    /// Starts without accounts, to try adding one.
    let empty: Bool
    let folder: URL

    /// The demo that was asked for, or nil when none was. One that cannot start is an error: the app must never open the
    /// person's own mail in its place, where a script or a recording expects made-up mail.
    static func asked(_ env: [String: String] = ProcessInfo.processInfo.environment) throws -> Demo? {
        guard env.keys.contains(where: { $0.hasPrefix("INWATCH_DEMO") }) else { return nil }
        guard let d = Demo(env) else {
            throw VaultError("Demo mode was asked for, but this copy of InWatch was built without it, or its settings are wrong. Your own mail was not opened.")
        }
        return d
    }
    init?(_ env: [String: String] = ProcessInfo.processInfo.environment) {
        #if NO_DEMO || (os(iOS) && !DEBUG)
        return nil
        #else
        guard let s = env["INWATCH_DEMO"], let f = env["INWATCH_DEMO_FOLDER"], !f.isEmpty else { return nil }
        #if os(macOS)
        folder = URL(filePath: f)
        #else
        // An app on a phone can write only in places of its own, so there it is a name.
        folder = .applicationSupportDirectory.appending(path: "Demo/\(f)")
        #endif
        // demo.sh and check.sh look for this name in the finished app, to see whether it has a demo.
        empty = env["INWATCH_DEMO_EMPTY"] != nil
        let all = s.split(separator: " ").map { $0.split(separator: "=", maxSplits: 1).map(String.init) }
        guard !all.isEmpty, all.allSatisfy({ $0.count == 2 }) else { return nil }
        // Only servers on this computer.
        guard all.allSatisfy({ ["127.0.0.1", "localhost"].contains(URLComponents(string: $0[1])?.host) }) else { return nil }
        let mark = "microsoft:"
        microsoft = Set(all.filter { $0[0].hasPrefix(mark) }.map { String($0[0].dropFirst(mark.count)) })
        calendars = Dictionary(all.filter { $0[0].hasPrefix("calendar:") }.map { ($0[0], $0[1]) }) { $1 }
        others = Dictionary(all.filter { $0[0].hasPrefix("imap:") }.map { (String($0[0].dropFirst(5)), $0[1]) }) { $1 }
        let pairs = all.filter { !$0[0].hasPrefix("calendar:") && !$0[0].hasPrefix("imap:") }.map { [$0[0].hasPrefix(mark) ? String($0[0].dropFirst(mark.count)) : $0[0], $0[1]] }
        servers = Dictionary(pairs.map { ($0[0], $0[1]) }) { $1 }
        #endif
    }
    func database(exists: Bool) throws -> Data { Data(repeating: 7, count: 32) }
    func server(_ s: Service) -> String? { servers.filter { microsoft.contains($0.key) == (s == .microsoft) }.values.sorted().first }
    func registration(_ s: Service) throws -> String? {
        if s == .microsoft { return "app" }
        let s = servers.values.sorted().first ?? "http://127.0.0.1:1"
        return #"{"installed":{"client_id":"app","client_secret":"public","auth_uri":"\#(s)/auth","token_uri":"\#(s)/token"}}"#
    }
    func save(registration: String, _ s: Service) throws {}
    func servers(of account: Int64) throws -> String? { kept.servers[account] }
    func save(servers: String, of account: Int64) throws { kept.servers[account] = servers }
    func secret(of account: Int64) throws -> String? { kept.secrets[account] ?? "refresh-3" }
    func save(secret: String, of account: Int64) throws { kept.secrets[account] = secret }
    func remove(_ account: Int64) throws { kept.servers[account] = nil; kept.secrets[account] = nil }
    /// The fake servers of an account, as if they had been looked up. The fake calendar knows only one name.
    func found(_ address: String) -> Servers? {
        guard let u = others[address].flatMap(URLComponents.init), let host = u.host, let port = u.port.flatMap(UInt16.init), let out = UInt16(u.path.dropFirst()) else { return nil }
        func at(_ p: UInt16) -> MailServer { MailServer(host: host, port: p, protection: .none, user: address) }
        return Servers(address: address, receiving: at(port), sending: at(out), calendars: calendars["calendar:\(address)"], calendarUser: "me@example.com", aliases: [])
    }
}
