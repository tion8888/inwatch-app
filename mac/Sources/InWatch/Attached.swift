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
            let folder = FileManager.default.temporaryDirectory.appending(path: "Attachments/\(a.id)")
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            #if os(macOS)
            var u = folder.appending(path: Self.safe(a.name))
            try d.write(to: u)
            var v = URLResourceValues()
            v.quarantineProperties = [kLSQuarantineTypeKey as String: kLSQuarantineTypeEmailAttachment as String, kLSQuarantineAgentNameKey as String: "InWatch"]
            try? u.setResourceValues(v)
            Copies.made(u)
            #else
            let u = folder.appending(path: Self.safe(a.name))
            try d.write(to: u, options: .completeFileProtection)
            #endif
            return u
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
/// The copies of attachments that other apps can open.
enum Copies {
    private nonisolated static let made = Mutex<[URL: Date]>([:])
    private nonisolated static func changed(_ u: URL) -> Date? {
        (try? FileManager.default.attributesOfItem(atPath: u.path(percentEncoded: false)))?[.modificationDate] as? Date
    }
    nonisolated static func made(_ u: URL) { let d = changed(u); made.withLock { $0[u] = d } }
    /// Removes them when InWatch quits. One that was changed in another app stays until the next start, because that app
    /// may still have it open.
    static func remove() {
        for (u, d) in made.withLock({ $0 }) where changed(u) == d { try? FileManager.default.removeItem(at: u) }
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
