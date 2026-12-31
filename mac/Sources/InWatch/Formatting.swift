#if os(macOS)
import AppKit
#else
import PhotosUI
#endif
import Bridge
import SwiftUI
import UniformTypeIdentifiers

#if os(macOS)
/// Bold, lists, links and so on, for the text of a page being edited.
struct FormatBar: View {
    let page: () -> PageView?
    let changed: () -> Void
    @State private var linking = false
    @State private var address = ""

    var body: some View {
        HStack(spacing: 4) {
            format("Bold", "bold", "bold")
            format("Italic", "italic", "italic")
            format("Underline", "underline", "underline")
            format("Bulleted List", "list.bullet", "insertUnorderedList")
            format("Numbered List", "list.number", "insertOrderedList")
            Button("Link", systemImage: "link") {
                Task { address = await page()?.run("return {link: linkHere()}")?["link"] ?? ""; linking = true }
            }
            .labelStyle(.iconOnly).buttonStyle(.accessoryBar).foregroundStyle(Color.ink).help("Link")
            .popover(isPresented: $linking, arrowEdge: .bottom) {
                HStack {
                    TextField("Web address", text: $address, prompt: Text("example.com")).accessibilityLabel("Web address").textFieldStyle(.roundedBorder).frame(width: 240).onSubmit(link)
                    Button("Add Link", action: link).disabled(Self.link(address) == nil)
                }
                .padding(12)
            }
            format("Remove Formatting", "textformat", "removeFormat")
        }
    }
    private func format(_ title: String, _ icon: String, _ command: String) -> some View {
        Button(title, systemImage: icon) {
            Task { await page()?.run("document.execCommand(command)", ["command": command]); changed() }
        }
        .labelStyle(.iconOnly).buttonStyle(.accessoryBar).foregroundStyle(Color.ink).help(title)
    }
    private func link() {
        guard let to = Self.link(address) else { return }
        linking = false
        Task { await page()?.run("addLink(to, shown)", ["to": to, "shown": address.trimmingCharacters(in: .whitespaces)]); changed() }
    }
    /// What was typed, as an address a link can lead to.
    static func link(_ typed: String) -> String? {
        let s = typed.trimmingCharacters(in: .whitespaces)
        guard !s.isEmpty, !s.contains(where: \.isWhitespace) else { return nil }
        let full = s.firstMatch(of: #/^[A-Za-z][A-Za-z0-9+.-]*:(?!\d)/#) != nil ? s : s.contains("@") && !s.contains("/") ? "mailto:\(s)" : "https://\(s)"
        guard let u = URL(string: full), let kind = u.scheme?.lowercased(), ["http", "https", "mailto"].contains(kind), kind == "mailto" || u.host()?.contains(".") == true else { return nil }
        return u.absoluteString
    }
}
#endif

/// Pictures inside a signature. They are kept in its text, and each message gets its own copy.
enum Embedded {
    nonisolated static let widest = 600
    /// Small enough to go along with every message.
    nonisolated static func small(_ data: Data) -> (Data, String, Int)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true, kCGImageSourceThumbnailMaxPixelSize: widest,
              ] as CFDictionary) else { return nil }
        #if os(macOS)
        let r = NSBitmapImageRep(cgImage: image), png = r.representation(using: .png, properties: [:])
        func jpeg() -> Data? { r.representation(using: .jpeg, properties: [.compressionFactor: 0.85]) }
        #else
        let r = UIImage(cgImage: image), png = r.pngData()
        func jpeg() -> Data? { r.jpegData(compressionQuality: 0.85) }
        #endif
        let clear = ![.none, .noneSkipLast, .noneSkipFirst].contains(image.alphaInfo)
        if let png, clear || png.count < 150_000 { return (png, "image/png", image.width) }
        return jpeg().map { ($0, "image/jpeg", image.width) }
    }
    static func tag(_ p: (Data, String, Int)) -> String { "<img src=\"data:\(p.1);base64,\(p.0.base64EncodedString())\" width=\"\(min(p.2, 240))\">" }

    /// Gives every picture inside the text to `keep`, and puts the name it returns in its place. Many mail
    /// services remove pictures that are part of the text.
    static func moved(_ html: String, _ keep: (Data, String) -> String?) -> String {
        html.replacing(#/src\s*=\s*"data:(image\/[a-z+.-]+);base64,([A-Za-z0-9+\/=\s]+)"/#) { m in
            guard let d = Data(base64Encoded: String(m.2), options: .ignoreUnknownCharacters), let name = keep(d, String(m.1)) else { return String(m.0) }
            return "src=\"cid:\(name)\""
        }
    }
    /// Addresses of a signature's pictures on the web, in a form that a page's rules accept.
    static func onWeb(_ html: String) -> [String] {
        html.matches(of: #/(?i)<img\b[^>]*?\bsrc\s*=\s*"(https:\/\/[^"?#]+)/#).map { String($0.1) }.filter { $0.wholeMatch(of: #/[A-Za-z0-9:\/._~%=@+-]+/#) != nil }
    }
}

/// Saved as it is typed.
struct SignatureEditor: View {
    let sender: Sender
    @Environment(Mail.self) private var mail
    @State private var page: PageView?
    @State private var saving: Task<Void, Never>?
    @State private var saved = true
    @State private var problem: String?
    #if os(iOS)
    @State private var photo: PhotosPickerItem?
    #endif
    private var gmail: Bool { mail.service(of: sender.account) == .google }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 4) {
                #if os(macOS)
                FormatBar(page: { page }, changed: typed)
                Button("Picture", systemImage: "photo", action: choosePicture).labelStyle(.iconOnly).buttonStyle(.accessoryBar).foregroundStyle(Color.ink).help("Add a picture")
                #else
                FormatMenu(page: { page }, changed: typed)
                PhotosPicker(selection: $photo, matching: .images) { Label("Picture", systemImage: "photo") }.labelStyle(.iconOnly).frame(minWidth: 44, minHeight: 44)
                    .onChange(of: photo) { _, p in
                        guard let p else { return }
                        photo = nil
                        Task { if let d = try? await p.loadTransferable(type: Data.self) { add(d) } else { problem = "This picture could not be read." } }
                    }
                #endif
                Spacer()
                Text(saved ? "" : "Saving…").font(.note).foregroundStyle(Color.ink2)
            }
            SignaturePage(html: sender.signature, page: $page, typed: typed) { add($0) }
                .frame(height: 130).clipShape(.rect(cornerRadius: 7)).overlay { RoundedRectangle(cornerRadius: 7).stroke(Color.line) }
                .accessibilityLabel("Signature for \(sender.address)")
            if let problem { Text(problem).font(.note).foregroundStyle(Color.needsText) }
            Toggle("Add it to replies", isOn: Binding { mail.signsReplies(sender) } set: { mail.setSignsReplies(sender, $0) })
            HStack {
                Text(gmail ? "Starts as your Gmail signature. Changes here stay on \(Words.here)." : "Microsoft does not share the signature from Outlook. This one stays on \(Words.here).").font(.note).foregroundStyle(Color.ink2)
                Spacer()
                if gmail {
                    Button("Use Gmail's") {
                        saving?.cancel()
                        saved = true
                        store(nil)
                        let now = mail.senders.first { $0.account == sender.account && $0.address == sender.address }?.signature ?? ""
                        Task { await page?.run("document.body.innerHTML = html", ["html": now]) }
                    }
                }
            }
        }
        // What was typed last is not lost when the window closes.
        .onDisappear { if !saved { saving?.cancel(); keep(after: .zero) } }
    }
    private func typed() { saved = false; keep(after: .milliseconds(500)) }
    private func keep(after: Duration) {
        saving?.cancel()
        let page = page
        saving = Task {
            try? await Task.sleep(for: after)
            if Task.isCancelled { return }
            guard let html = await page?.run(Shades.onlyIfThere + "return {html: document.body.innerText.trim() || document.querySelector('img') ? \(Shades.html) : ''}")?["html"], !Task.isCancelled else { return }
            store(html)
            saved = true
        }
    }
    private func store(_ html: String?) { mail.attempt { try mail.core.setSignature(account: sender.account, address: sender.address, html: html); mail.readSenders() } }
    #if os(macOS)
    private func choosePicture() {
        let p = NSOpenPanel()
        p.allowedContentTypes = [.image]
        p.prompt = "Add"
        if p.runModal() == .OK, let u = p.url { if let d = try? Data(contentsOf: u) { add(d) } else { problem = "“\(u.lastPathComponent)” could not be opened." } }
    }
    #endif
    private func add(_ d: Data) {
        problem = nil
        Task {
            guard let p = await Task.detached(operation: { Embedded.small(d) }).value else { problem = "This picture could not be read."; return }
            await page?.run("document.body.focus(); document.execCommand('insertHTML', false, html)", ["html": Embedded.tag(p)])
            typed()
        }
    }
}

#if os(macOS)
private struct SignaturePage: NSViewRepresentable {
    let html: String
    @Binding var page: PageView?
    let typed: () -> Void
    let picture: (Data) -> Void

    func makeNSView(context: Context) -> PageView {
        let v = PageView(script: Editor.script)
        v.growing = false
        v.onEvent = { kind, m in
            if kind == "typed" { typed() }
            if kind == "picture", let s = m["data"] as? String, let d = Data(base64Encoded: s) { picture(d) }
        }
        v.onFiles = { l in if let d = l.first.flatMap({ try? Data(contentsOf: $0) }) { picture(d) } }
        // Only at the start: from then on the page is where the text lives.
        v.show(Pages.editing(html.isEmpty ? Pages.empty : html, inline: true, web: Embedded.onWeb(html), scrolls: true)) { _ in nil }
        Task { page = v }
        return v
    }
    func updateNSView(_: PageView, context: Context) {}
}
#else
private struct SignaturePage: UIViewRepresentable {
    let html: String
    @Binding var page: PageView?
    let typed: () -> Void
    let picture: (Data) -> Void

    func makeUIView(context: Context) -> PageView {
        let v = PageView(script: Editor.script)
        v.growing = false
        v.onEvent = { kind, m in
            if kind == "typed" { typed() }
            if kind == "picture", let s = m["data"] as? String, let d = Data(base64Encoded: s) { picture(d) }
        }
        v.accessibilityLabel = "Signature"
        // Only at the start: from then on the page is where the text lives.
        v.show(Pages.editing(html.isEmpty ? Pages.empty : html, inline: true, web: Embedded.onWeb(html), scrolls: true)) { _ in nil }
        Task { page = v }
        return v
    }
    func updateUIView(_: PageView, context: Context) {}
}
#endif
