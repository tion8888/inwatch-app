#if os(macOS)
import AppKit
#endif
import Bridge
import SwiftUI
import Synchronization

extension Attachment {
    /// A copy other apps can open, on a Mac marked as coming from the internet so that macOS checks it.
    func file(account: Int64, core: Core) async throws -> URL {
        let a = self
        if !a.ready { try await core.download(account: account, attachment: a.id) }
        return try await away {
            guard let d = try core.attachmentData(attachment: a.id) else { throw VaultError("The attachment could not be read.") }
            #if os(macOS)
            return try Copies.write(d, called: Self.safe(a.name), in: "\(a.id)")
            #else
            let folder = FileManager.default.temporaryDirectory.appending(path: "Attachments/\(a.id)")
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            let u = folder.appending(path: Self.safe(a.name))
            try d.write(to: u, options: .completeFileProtection)
            return u
            #endif
        }
    }
    /// The sender chose the name, so it must not lead out of the folder.
    nonisolated static func safe(_ name: String) -> String {
        let s = String(name.map { "/:\0".contains($0) || $0.isNewline ? "-" : $0 }).trimmingCharacters(in: .whitespaces)
        let t = String(s.drop { $0 == "." }.suffix(200))
        return t.isEmpty ? "Attachment" : t
    }
}

#if os(macOS)
/// The copies of attachments that other apps can open. Each running InWatch keeps its own in a folder of its own, because
/// a demo or another version may run beside it. Only copies that InWatch made and nobody changed are ever removed. macOS
/// clears the rest from its temporary folder after some days.
enum Copies {
    /// The folder of a running InWatch. The lock beside it ends with the app, also when that crashes.
    nonisolated struct Session {
        let folder: URL
        let lock: Int32
        var lockFile: URL { folder.appendingPathExtension("lock") }
    }
    nonisolated static let root = FileManager.default.temporaryDirectory.appending(path: "app.inwatch.mac.copies", directoryHint: .isDirectory)
    private nonisolated static let mine = Mutex<Session?>(nil)
    private nonisolated static let mark = "app.inwatch.made"

    nonisolated static func begin(in root: URL) throws -> Session {
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let folder = root.appending(path: UUID().uuidString)
        // The lock comes first, so that another InWatch never finds the folder without it.
        let lock = Darwin.open(path(folder.appendingPathExtension("lock")), O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC | O_EXLOCK | O_NONBLOCK, 0o600)
        guard lock >= 0 else { throw VaultError("InWatch could not make a folder for copies of attachments.") }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        return Session(folder: folder, lock: lock)
    }
    nonisolated static func write(_ d: Data, called name: String, in place: String) throws -> URL {
        let session = try mine.withLock { s in
            if let s { return s }
            let new = try begin(in: root)
            s = new
            return new
        }
        return try write(d, called: name, in: place, of: session)
    }
    nonisolated static func write(_ d: Data, called name: String, in place: String, of s: Session) throws -> URL {
        // One that was changed in another app stays as it is, and the original gets the next place.
        var u = s.folder.appending(path: "\(place)/\(name)"), n = 1
        while FileManager.default.fileExists(atPath: path(u)) {
            if untouched(u), (try? Data(contentsOf: u)) == d { return u }
            n += 1
            u = s.folder.appending(path: "\(place)-\(n)/\(name)")
        }
        try FileManager.default.createDirectory(at: u.deletingLastPathComponent(), withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        try d.write(to: u)
        var v = URLResourceValues()
        v.quarantineProperties = [kLSQuarantineTypeKey as String: kLSQuarantineTypeEmailAttachment as String, kLSQuarantineAgentNameKey as String: "InWatch"]
        try? u.setResourceValues(v)
        // When it was written, kept with the file, so that the next start can tell too.
        if let t = written(u) { _ = t.withCString { setxattr(path(u), mark, $0, strlen($0), 0, XATTR_NOFOLLOW) } }
        return u
    }
    /// Puts a copy where the person chose. A file that is there already goes only when the new one is complete beside it.
    nonisolated static func save(_ from: URL, to: URL) throws {
        let m = FileManager.default
        guard m.fileExists(atPath: path(to)) else { return try m.copyItem(at: from, to: to) }
        let side = try m.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: to, create: true)
        defer { try? m.removeItem(at: side) }
        let new = side.appending(path: to.lastPathComponent)
        try m.copyItem(at: from, to: new)
        _ = try m.replaceItemAt(to, withItemAt: new, options: .usingNewMetadataOnly)
    }
    /// Removes the copies when InWatch quits. One that was changed in another app stays, because that app may still have it open.
    static func remove() {
        guard let s = mine.withLock({ s in defer { s = nil }; return s }) else { return }
        end(s)
    }
    nonisolated static func end(_ s: Session) {
        clear(s.folder)
        unlink(path(s.lockFile))
        close(s.lock)
    }
    /// Removes what an InWatch that crashed left behind, but nothing of one that is running.
    nonisolated static func removeLeftovers(in root: URL = root) {
        for f in (try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)) ?? [] where f.pathExtension == "lock" {
            let lock = Darwin.open(path(f), O_RDWR | O_CLOEXEC | O_NOFOLLOW)
            guard lock >= 0 else { continue }
            if flock(lock, LOCK_EX | LOCK_NB) == 0 { end(Session(folder: f.deletingPathExtension(), lock: lock)) } else { close(lock) }
        }
    }
    private nonisolated static func clear(_ folder: URL) {
        let places = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        for p in places {
            for u in (try? FileManager.default.contentsOfDirectory(at: p, includingPropertiesForKeys: nil)) ?? [] where untouched(u) { unlink(path(u)) }
            // Works only on an empty folder.
            rmdir(path(p))
        }
        rmdir(path(folder))
    }
    private nonisolated static func path(_ u: URL) -> String {
        let p = u.path(percentEncoded: false)
        return p.count > 1 && p.hasSuffix("/") ? String(p.dropLast()) : p
    }
    private nonisolated static func written(_ u: URL) -> String? {
        var s = stat()
        guard lstat(path(u), &s) == 0, s.st_mode & S_IFMT == S_IFREG else { return nil }
        return "\(s.st_mtimespec.tv_sec).\(s.st_mtimespec.tv_nsec) \(s.st_size)"
    }
    /// A copy without the mark was replaced by another app, or is not one of InWatch's.
    private nonisolated static func untouched(_ u: URL) -> Bool {
        var b = [UInt8](repeating: 0, count: 64)
        let n = getxattr(path(u), mark, &b, b.count, 0, XATTR_NOFOLLOW)
        return n > 0 && String(decoding: b.prefix(n), as: UTF8.self) == written(u)
    }
}
#endif

/// Lays chips in lines, as many as fit.
struct FlowRow: Layout {
    var gap: CGFloat = 8
    /// What is wider than the row is cut to it.
    private static func size(_ v: LayoutSubview, _ width: CGFloat) -> CGSize {
        let s = v.sizeThatFits(.unspecified)
        return s.width > width ? v.sizeThatFits(.init(width: width, height: nil)) : s
    }
    private func place(_ width: CGFloat, _ l: Subviews) -> (CGSize, [CGPoint]) {
        var (x, y, tall, wide) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0)), points: [CGPoint] = []
        for v in l {
            let s = Self.size(v, width)
            if x > 0, x + s.width > width { (x, y, tall) = (0, y + tall + gap, 0) }
            points.append(CGPoint(x: x, y: y))
            x += s.width + gap
            tall = max(tall, s.height)
            wide = max(wide, x - gap)
        }
        return (CGSize(width: wide, height: y + tall), points)
    }
    func sizeThatFits(proposal p: ProposedViewSize, subviews l: Subviews, cache _: inout ()) -> CGSize { place(p.width ?? .infinity, l).0 }
    func placeSubviews(in r: CGRect, proposal _: ProposedViewSize, subviews l: Subviews, cache _: inout ()) {
        for (v, p) in zip(l, place(r.width, l).1) { v.place(at: CGPoint(x: r.minX + p.x, y: r.minY + p.y), proposal: .init(Self.size(v, r.width))) }
    }
}
