import AppKit
import Bridge
import SwiftUI

/// Asks before an account is removed, and shows what would be lost.
struct RemoveAccount: View {
    let account: Account
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var here: [OnlyHere]?
    @State private var problem: String?
    @State private var working = false
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Remove \(account.address)?").font(.system(size: 17, weight: .bold))
            Text("Its mail and calendars are deleted from this Mac. Nothing changes at \(mail.serviceName(account.id)).").foregroundStyle(Color.ink2)
            if let here {
                if !here.isEmpty {
                    Text("This exists only on this Mac and would be lost:").fontWeight(.semibold)
                    ScrollView {
                        VStack(alignment: .leading, spacing: 12) { ForEach(OnlyHere.groups, id: \.1) { g in group(g.1, here.filter { $0.kind == g.0 }) } }
                            .frame(maxWidth: .infinity, alignment: .leading).padding(14)
                    }
                    .frame(maxHeight: 220).fixedSize(horizontal: false, vertical: true)
                    .background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 8))
                    HStack {
                        Button("Save a Copy…", action: copy)
                        if copied { Label("Saved", systemImage: "checkmark").foregroundStyle(Color.ink2) }
                    }
                }
            } else { ProgressView().controlSize(.small) }
            if let problem { Text(problem).foregroundStyle(Color.needsText).fixedSize(horizontal: false, vertical: true) }
            HStack {
                if working { ProgressView().controlSize(.small) }
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Remove Account", role: .destructive, action: remove).disabled(here == nil || working)
            }
        }
        .font(.system(size: 13)).padding(24).frame(width: 460).disabled(working)
        .task { await read() }
    }
    @ViewBuilder private func group(_ title: String, _ l: [OnlyHere]) -> some View {
        if !l.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                Text("\(title) (\(l.count.formatted()))").fontWeight(.medium)
                ForEach(l.prefix(50), id: \.key) { Text($0.name).foregroundStyle(Color.ink2).lineLimit(1) }
                if l.count > 50 { Text("And \((l.count - 50).formatted()) more").foregroundStyle(Color.ink2) }
            }
        }
    }
    private func read() async {
        await mail.saveWritings(of: account.id)
        let core = mail.core, id = account.id
        do { here = try await away { try core.onlyHere(account: id) } } catch { problem = error.words }
    }
    private func remove() {
        guard let here else { return }
        working = true
        problem = nil
        Task {
            do { try await mail.remove(account, seen: here); dismiss() } catch {
                await read()
                problem = error.words
            }
            working = false
        }
    }
    private func copy() {
        guard let here else { return }
        let p = NSOpenPanel()
        (p.canChooseFiles, p.canChooseDirectories, p.canCreateDirectories, p.prompt) = (false, true, true, "Save Here")
        p.message = "InWatch makes a new folder here with every message as a file, and a list of the rest."
        guard p.runModal() == .OK, let folder = p.url else { return }
        do { try Self.write(here, of: account.address, core: mail.core, into: folder); copied = true } catch { problem = "The copy could not be saved: \(error.words)" }
    }
    /// Never replaces a file that is there already.
    static func write(_ here: [OnlyHere], of address: String, core: Core, into parent: URL) throws {
        let clean = { (s: String) in String(s.map { "/:\\\n\r\0".contains($0) ? "-" : $0 }.prefix(80)) }
        var folder = parent.appending(path: clean("InWatch, \(address)")), n = 2
        while FileManager.default.fileExists(atPath: folder.path) { folder = parent.appending(path: clean("InWatch, \(address)") + " \(n)"); n += 1 }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        var text = ""
        for (kind, title) in OnlyHere.groups {
            let l = here.filter { $0.kind == kind }
            if !l.isEmpty { text += "\(title)\n" + l.map { "- \($0.name)\n" }.joined() + "\n" }
        }
        try Data(text.utf8).write(to: folder.appending(path: "List.txt"), options: .withoutOverwriting)
        for (i, x) in here.filter({ $0.outgoing != nil }).enumerated() {
            guard let d = try core.copyOfOutgoing(id: x.outgoing!) else { continue }
            try d.write(to: folder.appending(path: "\(i + 1) \(clean(x.name)).eml"), options: .withoutOverwriting)
        }
    }
}
