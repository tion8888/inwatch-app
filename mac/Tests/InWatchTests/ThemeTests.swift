import AppKit
import Bridge
import Testing
@testable import InWatch

/// Every text of every theme can be read, and what color means stays clear. Serialized with the tests of pages, because the theme is one for the whole app.
extension ShadeTests {
    /// There were other themes before, and Light or Dark was chosen apart from them.
    @Test func earlierChoicesBecomeOneOfTheThree() {
        #expect(Theme.allCases.map(\.words) == ["Light", "Dark", "Winamp 98 Tribute"])
        for old in [nil, "standard", "fabrikant"] {
            #expect(Theme(before: old, dark: true) == .dark)
            #expect(Theme(before: old, dark: false) == .light)
        }
        for t in Theme.allCases { for dark in [true, false] { #expect(Theme(before: t.rawValue, dark: dark) == t) } }
    }
    private static func light(_ v: UInt32) -> Double {
        [(16, 0.2126), (8, 0.7152), (0, 0.0722)].reduce(0) { t, p in
            let c = Double(v >> UInt32(p.0) & 255) / 255
            return t + p.1 * (c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4))
        }
    }
    private static func contrast(_ a: UInt32, _ b: UInt32) -> Double { (max(light(a), light(b)) + 0.05) / (min(light(a), light(b)) + 0.05) }
    private static func value(_ c: NSColor, dark: Bool) -> UInt32 {
        var v: UInt32 = 0
        NSAppearance(named: dark ? .darkAqua : .aqua)!.performAsCurrentDrawingAppearance {
            let s = c.usingColorSpace(.sRGB)!
            v = [s.redComponent, s.greenComponent, s.blueComponent].reduce(0) { $0 << 8 | UInt32(($1 * 255).rounded()) }
        }
        return v
    }

    @Test(arguments: Theme.allCases) func everyColorOfAThemeCanBeRead(theme: Theme) {
        let dark = theme.isDark
        let p = theme.palette
        func v(_ x: Theme.Pair) -> UInt32 { dark ? x.dark : x.light }
        func check(_ text: String, _ a: UInt32, on: String, _ b: UInt32, _ least: Double = 4.5) {
            let c = Self.contrast(a, b)
            #expect(c >= least, "\(theme): \(text) on \(on) has \(c)")
        }
        let areas = [("reading", v(p.reading)), ("list", v(p.list)), ("selection", v(p.selection)), ("off", v(p.off)), ("sidebar", v(p.sidebar))]
        for (on, b) in areas {
            for (name, c) in [("ink", p.ink), ("ink2", p.ink2), ("ink3", p.ink3), ("needsText", p.needsText)] { check(name, v(c), on: on, b) }
            // What is not text needs 3 to 1. On a chosen row it may be a little less, because the address always stands beside it.
            for t in Theme.tints { check("the \(t.name) dot", Self.value(t.dot, dark: dark), on: on, b, on == "selection" ? 2.8 : 3) }
        }
        check("ink", v(p.ink), on: "needs", v(p.needs))
        check("needsText", v(p.needsText), on: "needs", v(p.needs))
        check("mainText", v(p.mainText), on: "main", v(p.main))
        check("main", v(p.main), on: "reading", v(p.reading), 3)
        check("the white tick", 0xFFFFFF, on: "tick", v(p.tick))
        for t in Theme.tints { check("\(t.name) text", Self.value(t.text, dark: dark), on: "its fill", Self.value(t.fill, dark: dark)) }
        check("displayText", Theme.displayText, on: "display", Theme.display)
        check("displayNeeds", Theme.displayNeeds, on: "display", Theme.display)
    }
    @Test(arguments: Theme.allCases) func everyTextCanBeReadInEveryTheme(theme: Theme) async throws {
        Theme.now = theme
        defer { Theme.now = .light }
        for m in Self.mails {
            let p = try await Self.page(Pages.reading(Body(text: nil, html: m.html, remotePictures: false), pictures: false), dark: theme.isDark)
            let r = try #require(await p.run(Self.weak))
            #expect(r["weak"] == "" && Int(r["count"]!)! > 0, "\(m.name), \(theme): \(r["weak"]!)")
        }
    }
    @Test func aWhiteMessageHasThePaperOfTheTheme() async throws {
        Theme.now = .light
        defer { Theme.now = .light }
        let p = try await Self.page(Pages.reading(Body(text: nil, html: "<div id=a style='background:#fff'>Text</div><div style='background:#eef;padding:9px'><p id=b style='background:#fff'>A card</p></div>", remotePictures: false), pictures: false), dark: false)
        let r = await p.run("const c = s => getComputedStyle(document.querySelector(s)).backgroundColor; return {a: c('#a'), b: c('#b'), page: c('html')}")
        #expect(r == ["a": "rgb(246, 245, 242)", "b": "rgb(255, 255, 255)", "page": "rgb(246, 245, 242)"])
    }
    /// The page follows the theme, and what is sent keeps the colors it was written with.
    @Test func aTextBeingWrittenFollowsTheTheme() async throws {
        defer { Theme.now = .light }
        let quote = "<div>Mine</div><div class=\"inwatch-quote\"><p style=\"color: rgb(0, 0, 0); background-color: white;\">Theirs</p></div>"
        let p = try await Self.page(Pages.editing(quote, inline: false), dark: false)
        _ = await p.run("document.body.firstChild.textContent = 'Changed'")
        for t in [Theme.winamp, .light, .dark, .winamp, .dark, .light] {
            Theme.now = t
            p.appearance = NSAppearance(named: t.isDark ? .darkAqua : .aqua)
            let c = t.isDark ? t.palette.reading.dark : t.palette.reading.light, want = "rgb(\(c >> 16 & 255), \(c >> 8 & 255), \(c & 255))"
            var got: String?
            for _ in 0..<80 {
                got = await p.run("return {p: getComputedStyle(document.documentElement).backgroundColor}")?["p"]
                if got == want { break }
                try await Task.sleep(for: .milliseconds(25))
            }
            #expect(got == want, "\(t)")
            #expect(await p.run(Self.weak)?["weak"] == "", "\(t)")
            #expect(await p.run("return {h: shades.html()}")?["h"] == quote.replacing("Mine", with: "Changed"))
        }
    }
}
