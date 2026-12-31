import Bridge
import Foundation
@testable import InWatch
import Testing

/// What the page script takes from a message, and that a position leads back to the same word.
@Suite(.serialized) struct ReadAloudPages {
    private func page(_ html: String) async throws -> PageView {
        let p = PageView()
        p.frame = CGRect(x: 0, y: 0, width: 600, height: 400)
        p.show("<!doctype html><meta charset=utf-8>" + html) { _ in nil }
        for _ in 0..<200 {
            if await p.run("return globalThis.aloud && document.readyState === 'complete' ? {ok: ''} : null") != nil { return p }
            try await Task.sleep(for: .milliseconds(25))
        }
        throw CocoaError(.fileReadUnknown)
    }
    /// The spoken text, after checking every word against the page.
    private func read(_ html: String) async throws -> [String] {
        let p = try await page(html)
        let text = try #require(await p.run("return {text: aloud.read()}")?["text"])
        let units = Array(text.utf16), l = spokenPhrases(text: text)
        for f in l {
            for w in f.words {
                let r = await p.run("return aloud.mark(a, b, c, d)", ["a": Int(w.start), "b": Int(w.end), "c": Int(f.words[0].start), "d": Int(f.words.last!.end)])
                #expect(r?["word"] == String(decoding: units[Int(w.start)..<Int(w.end)], as: UTF16.self))
                #expect(Double(r?["bottom"] ?? "0")! > 0)
            }
        }
        return l.map { $0.words.map(\.text).filter { !$0.isEmpty }.joined(separator: " ") }
    }

    @Test func formattedText() async throws {
        let l = try await read("<p>Hi Dana,</p><p>The <b>third</b> qu<i>arter</i> is\n done. Caf\u{e9} \u{1F600} at 3.</p><ul><li>One</li><li>Two</li></ul>")
        #expect(l == ["Hi Dana,", "The third quarter is done.", "Caf\u{e9} at 3.", "One", "Two"])
    }
    @Test func hiddenAndQuotedTextIsLeftOut() async throws {
        let l = try await read("""
        <style>p{color:red}</style><div style="display:none">Preview</div><div style="max-height:0;overflow:hidden">Hidden</div>
        <div>Yes, that works.</div><div class="gmail_quote"><div>On Monday Sam wrote:</div><blockquote>Old text</blockquote></div>
        """)
        #expect(l == ["Yes, that works."])
    }
    @Test func aForwardedMessageIsRead() async throws {
        let l = try await read("<div>See below.</div><div class=gmail_quote><div>---------- Forwarded message ---------</div><div>The original.</div></div>")
        #expect(l.first == "See below." && l.last == "The original.")
        #expect(try await read("<blockquote type=cite>Only this.</blockquote>") == ["Only this."])
    }
    @Test func plainText() async throws {
        let l = try await read("<body style='white-space:pre-wrap'>Sounds good to me.\n\nSam\n\nOn Monday, Dana wrote:\n&gt; Is it fine?\n&gt; Thanks")
        #expect(l == ["Sounds good to me.", "Sam"])
    }
    @Test func aFewWordsKeepTheMacsLanguage() {
        let own = Locale.preferredLanguages.first.map { String($0.prefix { $0 != "-" }) } ?? "en"
        for s in ["Best,", "OK", "Hi", ""] { #expect(Aloud.language(of: s) == own) }
        #expect(Aloud.language(of: "Bonjour, merci pour votre message.") == "fr")
        #expect(Aloud.language(of: "I will send the agenda the day before.") == "en")
    }
    @Test func layoutTables() async throws {
        let l = try await read("<table><tr><td>Total</td><td>$5</td></tr><tr><td>Due</td><td>Friday</td></tr></table>")
        #expect(l == ["Total", "$5", "Due", "Friday"])
    }
    @Test func aClickedWordIsReported() async throws {
        let p = try await page("<p>One two three</p><p><a href='https://a.example'>Link</a></p>")
        var at: [Int] = [], opened: [String] = []
        Links.takes = { opened.append($0.absoluteString) }
        defer { Links.takes = nil }
        p.onEvent = { kind, b in if kind == "aloud" { at.append((b["at"] as? NSNumber)?.intValue ?? -1) } }
        let click = "const r = new Range(), n = document.querySelector(q).firstChild; r.setStart(n, i); r.setEnd(n, i + 1); const b = r.getBoundingClientRect(); n.parentElement.dispatchEvent(new MouseEvent('click', {bubbles: true, cancelable: true, clientX: b.x + 2, clientY: b.y + 5})); return null"
        await p.run(click, ["q": "p", "i": 5])
        await p.run("aloud.read(); aloud.mark(0, 3, 0, 3); return null")
        await p.run(click, ["q": "p", "i": 5])
        await p.run(click, ["q": "a", "i": 1])
        try await Task.sleep(for: .milliseconds(200))
        // Only while reading, and never on a link.
        #expect(at == [5])
        // The link opens, but not in the browser of whoever runs the tests.
        #expect(opened == ["https://a.example/"])
    }
}
