import Bridge
import Foundation
#if os(iOS)
import UIKit
#endif

/// The HTML around message texts. The core has already removed scripts and anything else that acts.
enum Pages {
    #if os(macOS)
    private static let font = "font: 14.5px/1.5 -apple-system, system-ui, sans-serif"
    private static let view = "width=device-width"
    private static let larger = "", writingFont = font, notesFont = "font:13px/1.45 -apple-system,system-ui,sans-serif"
    #else
    /// Smaller text would make the phone zoom in as soon as someone types.
    private static let font = "font: 16px/1.5 -apple-system, system-ui, sans-serif"
    /// `PageView` makes wide mail fit, and must be the only one to do so.
    private static let view = "width=device-width, initial-scale=1, shrink-to-fit=no"
    /// Mail has its own text sizes, which grow with the size chosen in Settings.
    private static var larger: String { "html{-webkit-text-size-adjust:\(Int(UIFontMetrics(forTextStyle: .body).scaledValue(for: 100)))%}" }
    private static let notesFont = font
    /// That does nothing where text can be edited.
    private static var writingFont: String { font.replacing("16px", with: "\(Int(UIFontMetrics(forTextStyle: .body).scaledValue(for: 16)))px") }
    #endif

    /// What a page may load: nothing but its own pictures, unless the person asked for more.
    static func head(_ pictures: Bool, _ style: String, web: [String] = []) -> String {
        """
        <!doctype html><meta charset="utf-8"><meta name="viewport" content="\(view)">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src cid: data:\(pictures ? " https:" : web.map { " " + $0 }.joined())">
        <meta name="referrer" content="no-referrer"><style id="inwatch-theme">\(colors)</style><style>\(style)\(larger)</style>
        """
    }

    /// The colors of the theme. An open page gets new ones when the theme changes.
    static var colors: String {
        let p = Theme.now.palette
        return ":root{--inwatch-paper:\(p.reading.css);--inwatch-ink:\(p.ink.css);--inwatch-ink2:\(p.ink2.css);--inwatch-line:\(p.line.css)}"
    }

    // MARK: Reading

    /// Mail often makes itself as tall as the window, and the window here is as tall as the mail. The page has to follow its text
    /// instead, also where that floats. An important rule in a layer wins over every rule of the message.
    private static let whole = "@layer inwatch-whole{html,body{height:auto!important;min-height:0!important;max-height:none!important;float:none!important}body{display:flow-root!important;position:relative!important;inset:auto!important}}"
    static func reading(_ b: Body, pictures: Bool) -> String {
        let style = whole + "html{color-scheme:light dark;background:var(--inwatch-paper);color:var(--inwatch-ink);overflow-y:hidden}body{margin:0;\(font);\(b.html == nil ? "white-space:pre-wrap;" : "")overflow-wrap:\(b.html == nil ? "anywhere" : "break-word")}img{max-width:100%;height:auto}a{color:light-dark(#0E4A8C,#BBDAFF)}blockquote{margin:0 0 0 8px;padding-left:10px;border-left:2px solid var(--inwatch-line)}"
        if let html = b.html { return head(pictures, style) + Shades.mark(pictures: pictures) + html }
        return head(false, style) + Shades.mark(pictures: false) + linked(b.text ?? "")
    }
    /// An event's notes, in the narrow details pane.
    static func notes(_ html: String) -> String {
        let style = whole + "html{color-scheme:light dark;background:var(--inwatch-paper);color:var(--inwatch-ink);overflow-y:hidden}body{margin:0;\(notesFont);overflow-wrap:anywhere}img{max-width:100%;height:auto}a{color:light-dark(#0E4A8C,#BBDAFF)}"
        return head(false, style) + Shades.mark(pictures: false) + html
    }
    /// Plain text with its web addresses made clickable.
    static func linked(_ text: String) -> String {
        let detector = try! NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue)
        let whole = text as NSString
        var out = "", at = 0
        for m in detector.matches(in: text, range: NSRange(location: 0, length: whole.length)) {
            guard let url = m.url, ["http", "https", "mailto"].contains(url.scheme) else { continue }
            out += Words.escape(whole.substring(with: NSRange(location: at, length: m.range.location - at)))
            out += "<a href=\"\(Words.escape(url.absoluteString))\">\(Words.escape(whole.substring(with: m.range)))</a>"
            at = m.range.location + m.range.length
        }
        return out + Words.escape(whole.substring(from: at))
    }

    /// A picture that came with one of these messages.
    static func picture(_ name: String, in messages: [Message], core: Core) async -> (Data, String)? {
        let ends = CharacterSet(charactersIn: "<>"), wanted = name.trimmingCharacters(in: ends)
        for m in messages {
            guard let a = m.attachments.first(where: { $0.contentId?.trimmingCharacters(in: ends) == wanted }) else { continue }
            if !a.ready { try? await core.download(account: m.account, attachment: a.id) }
            return (try? await away { try core.attachmentData(attachment: a.id) }).flatMap { $0.map { ($0, a.mime) } }
        }
        return nil
    }

    // MARK: Writing

    /// Around a draft while it is edited. None of this is sent.
    /// `web` has the only pictures it may load from the internet: those of the person's own signatures.
    static func editing(_ content: String, inline: Bool, web: [String] = [], scrolls: Bool = false) -> String {
        let style = """
        html{color-scheme:light dark;background:var(--inwatch-paper);color:var(--inwatch-ink);\(inline && !scrolls ? "overflow-y:hidden" : "")}
        body{margin:0;padding:12px \(inline ? 14 : 20)px;\(writingFont);outline:none;min-height:\(inline ? 110 : 200)px;overflow-wrap:break-word;box-sizing:border-box}
        img{max-width:100%;height:auto}a{color:light-dark(#0E4A8C,#BBDAFF)}
        blockquote{margin:0 0 0 8px;padding-left:10px;border-left:2px solid var(--inwatch-line)}
        .inwatch-quote{color:var(--inwatch-ink2)}
        html.folded .inwatch-quote{display:none}
        """
        return head(false, style, web: web) + Shades.mark(pictures: false, editing: true) + content
    }
    static let empty = "<div><br></div>"
    private static func signed(_ s: String) -> String { "<div class=\"inwatch-signature\">\(s)</div>" }

    static func fresh(signature: String, text: String = "") -> String {
        let lines = text.isEmpty ? empty : text.split(separator: "\n", omittingEmptySubsequences: false).map { "<div>\($0.isEmpty ? "<br>" : Words.escape(String($0)))</div>" }.joined()
        return lines + (signature.isEmpty ? signed("") : empty + signed(signature))
    }
    /// The start of an answer: room to write, the signature and the message it answers.
    static func answer(to m: Message, body: Body, how: Answer, signature: String) -> String {
        let original = body.html.map(withoutSheets) ?? "<div style=\"white-space:pre-wrap\">\(Words.escape(body.text ?? ""))</div>"
        let quote: String
        if how == .forward {
            let l = [("From", m.from.long), ("Date", Words.full(m.date)), ("Subject", m.subject), ("To", m.to.map(\.long).joined(separator: ", "))]
            quote = "<div>Forwarded message</div>" + l.map { "<div><b>\($0.0):</b> \(Words.escape($0.1))</div>" }.joined() + "<br>" + original
        } else {
            quote = "<div>On \(Words.escape(Words.full(m.date))), \(Words.escape(m.from.long)) wrote:</div><blockquote>\(original)</blockquote>"
        }
        return fresh(signature: signature) + "<br><div class=\"inwatch-quote\">\(quote)</div>"
    }
    /// A quoted message's style sheet would also change the new text.
    static func withoutSheets(_ html: String) -> String {
        html.replacing(#/(?is)<style\b.*?</style\s*>/#, with: "")
    }
}
