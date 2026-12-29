import AppKit
import Bridge

/// Prints the open conversation: every message that is unfolded, as black text on white paper.
enum Printing {
    private static var running: (PageView, NSWindow)?

    static func page(_ o: Opened) -> String {
        let l = o.messages.filter { o.expanded.contains($0.id) && o.bodies[$0.id] != nil }
        let subject = o.messages.last?.subject ?? ""
        let messages = l.map { m -> String in
            let b = o.bodies[m.id]!
            var lines = [("From", m.from.long), ("To", m.to.map(\.long).joined(separator: ", ")), ("Date", Words.full(m.date))]
            let files = m.attachments.filter { $0.contentId == nil }.map(\.name)
            if !files.isEmpty { lines.append(("Files", files.joined(separator: ", "))) }
            let text = b.html ?? "<div style=\"white-space:pre-wrap\">\(Words.escape(b.text ?? ""))</div>"
            // Each message keeps to itself, so that the style of one does not change another.
            return "<section><table>" + lines.map { "<tr><th>\($0.0)</th><td>\(Words.escape($0.1))</td></tr>" }.joined()
                + "</table><div class=\"text\"><template shadowrootmode=\"open\"><style>img{max-width:100%;height:auto}</style>\(text)</template></div></section>"
        }
        let style = """
        html{color-scheme:light;background:#fff;color:#000;print-color-adjust:exact;-webkit-print-color-adjust:exact}body{margin:0;font:11pt/1.45 -apple-system,system-ui,sans-serif;overflow-wrap:break-word}
        h1{font-size:15pt;margin:0 0 10pt}section{border-top:1px solid #999;padding:9pt 0}table{border-spacing:0;font-size:9.5pt;margin-bottom:9pt}
        th{font-weight:400;color:#555;text-align:left;vertical-align:top;padding-right:9pt}td{overflow-wrap:anywhere}
        """
        return Pages.head(!o.pictures.isEmpty, style) + "<title>\(Words.escape(subject))</title><h1>\(Words.escape(subject.isEmpty ? "No subject" : subject))</h1>" + messages.joined()
    }

    /// Asks for the printer. With `to`, it writes a PDF there instead and asks nothing.
    static func print(_ o: Opened, core: Core, from window: NSWindow?, to file: URL? = nil) {
        guard let window, running == nil, o.messages.contains(where: { o.bodies[$0.id] != nil && o.expanded.contains($0.id) }) else { return }
        let v = PageView(), messages = o.messages
        // A page is laid out only inside a window. This one is never shown.
        let hidden = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 700, height: 900), styleMask: .borderless, backing: .buffered, defer: false)
        hidden.isReleasedWhenClosed = false
        // Paper is white, also when the window is dark.
        hidden.appearance = NSAppearance(named: .aqua)
        hidden.contentView = v
        running = (v, hidden)
        v.onLoaded = {
            v.onLoaded = nil
            let info = NSPrintInfo.shared.copy() as! NSPrintInfo
            (info.topMargin, info.bottomMargin, info.leftMargin, info.rightMargin) = (48, 48, 48, 48)
            info.horizontalPagination = .fit
            info.verticalPagination = .automatic
            info.isVerticallyCentered = false
            if let file {
                info.jobDisposition = .save
                info.dictionary()[NSPrintInfo.AttributeKey.jobSavingURL] = file
            }
            let op = v.printOperation(with: info)
            op.view?.frame = v.bounds
            op.jobTitle = messages.last?.subject ?? "Message"
            op.showsPrintPanel = file == nil
            op.showsProgressPanel = file == nil
            op.runModal(for: window, delegate: Done.shared, didRun: #selector(Done.printed), contextInfo: nil)
        }
        v.show(page(o)) { await Pages.picture($0, in: messages, core: core) }
    }
    private final class Done: NSObject {
        static let shared = Done()
        @objc nonisolated func printed(_: NSPrintOperation, _: Bool, _: UnsafeMutableRawPointer?) { Task { @MainActor in Printing.running = nil } }
    }
}
