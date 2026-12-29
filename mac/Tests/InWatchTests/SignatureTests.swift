import AppKit
import Foundation
import Testing
@testable import InWatch

struct SignatureTests {
    @Test func picturesInsideTheTextBecomeFiles() {
        var kept: [String] = []
        let h = Embedded.moved("<b>Pat</b><img src=\"data:image/png;base64,aGVsbG8=\" width=\"9\"><img src=\"https://example.com/a.png\">") { d, m in
            kept.append("\(String(decoding: d, as: UTF8.self)) \(m)")
            return "one@inwatch"
        }
        #expect(kept == ["hello image/png"])
        #expect(h == "<b>Pat</b><img src=\"cid:one@inwatch\" width=\"9\"><img src=\"https://example.com/a.png\">")
    }
    @Test func onlyPlainWebAddressesOfPicturesAreAllowed() {
        #expect(Embedded.onWeb("<img alt=x src=\"https://example.com/mail-sig/AI_b-1?w=3&amp;h=4\"><img src=\"http://example.com/a\"><a href=\"https://example.com/b\">") == ["https://example.com/mail-sig/AI_b-1"])
        // Nothing in an address may add a rule of its own.
        #expect(Embedded.onWeb("<img src=\"https://example.com/a; script-src *\"><img src=\"https://example.com/a,b\">").isEmpty)
        let page = Pages.editing("", inline: true, web: ["https://example.com/a"])
        #expect(page.contains("img-src cid: data: https://example.com/a\">"))
    }
    @Test func picturesAreMadeSmall() throws {
        let r = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 2000, pixelsHigh: 500, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        let png = try #require(r.representation(using: .png, properties: [:]))
        let p = try #require(Embedded.small(png))
        #expect(p.2 == Embedded.widest && p.1 == "image/png")
        #expect(Embedded.small(Data("not a picture".utf8)) == nil)
    }
    @Test func linksThatLeadSomewhere() {
        #expect(FormatBar.link("example.com/a") == "https://example.com/a")
        #expect(FormatBar.link("pat@example.com") == "mailto:pat@example.com")
        #expect(FormatBar.link("http://example.com") == "http://example.com")
        #expect(FormatBar.link("example.com:8080/x") == "https://example.com:8080/x")
        for s in ["", "two words", "javascript:alert(1)", "file:///etc/hosts", "word"] { #expect(FormatBar.link(s) == nil) }
    }
}
