import AppKit
import Bridge
import Testing
@testable import InWatch

/// Messages follow the window, and every text in them can be read, in light and in dark. All of the mail here is invented.
@Suite(.serialized) struct ShadeTests {
    static let logo = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='40'%3E%3Ctext x='4' y='28' font-size='24' font-family='Helvetica'%3EFernway%3C/text%3E%3C/svg%3E"
    static let photo = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='400' height='100'%3E%3Crect width='400' height='100' fill='%23fff'/%3E%3C/svg%3E"
    static let mails: [(name: String, html: String)] = [
        ("newsletter", """
        <style>.t{color:#333}.muted{color:#999;font-size:12px}@media(max-width:400px){.t{font-size:18px}}</style>
        <table width="100%" bgcolor="#f4f4f4" cellpadding="20"><tr><td align="center"><table width="520" bgcolor="#ffffff" cellpadding="24" style="border:1px solid #dddddd"><tr><td>
        <img src="\(logo)" alt="Fernway"><h1 class="t">Winter coats are back</h1><p class="t">All sizes, while they last. <a href="https://example.com" style="color:#0000ee">See the coats</a></p>
        <a href="https://example.com" style="display:inline-block;background:#ff6a00;color:#fff;padding:12px 24px;border-radius:6px">Shop now</a>
        <a href="https://example.com" style="display:inline-block;background:#1da1f2;color:#ffffff;padding:12px 24px;border-radius:6px">Follow us</a>
        <p class="muted">You get this because you asked for it. <a href="https://example.com" style="color:#bbbbbb">Unsubscribe</a></p></td></tr></table></td></tr></table>
        """),
        ("office", """
        <style>p.MsoNormal{margin:0;font-family:Calibri,sans-serif;font-size:11pt}</style>
        <div style="background:white"><p class="MsoNormal"><span style="color:black">Hi Alex,</span></p><p class="MsoNormal"><span style="color:#1F497D">The numbers are below.</span></p>
        <table style="border-collapse:collapse"><tr><td style="border:1px solid windowtext;background:#D9E2F3;padding:6px"><b>Item</b></td><td style="border:1px solid black;background:#FFFF00;padding:6px">Total</td></tr>
        <tr><td style="border:1px solid black;padding:6px"><font color="#C00000">Late</font></td><td style="border:1px solid black;padding:6px"><font color="navy">12 EUR</font></td></tr></table></div>
        """),
        ("lost body", "<div style=\"color:#ffffff\">The sender's black page is gone, only the white text is left. <a href=\"https://example.com\" style=\"color:#ffee00\">A yellow link</a></div>"),
        ("dark only", "<div style=\"background:#111;color:#eee;padding:20px\"><h2 style=\"color:#fff\">Night edition</h2><p style=\"color:#444\">Hard to read for everyone</p><span style=\"background:#fff;color:#000\">A white label</span></div>"),
        ("own dark rules", "<style>.c{background:#fff;color:#111}@media(prefers-color-scheme:dark){.c{background:#222!important;color:#eee!important}}</style><div class=\"c\" style=\"padding:16px\">It has colors for both. <span style=\"color:#111\">Except here.</span></div>"),
        ("important", "<style>#x p.y{color:#000!important;background:#fff!important}</style><div id=\"x\"><p class=\"y\">From a sheet</p><p style=\"color:#000 !important;background:#ffffff !important\">In the element</p></div>"),
        ("gradients", """
        <div style="background:linear-gradient(90deg,#fff,#dde8ff);padding:20px;color:#223">Light to blue</div><div style="background:linear-gradient(90deg,#000,#fff);padding:20px;color:#888">Black to white</div>
        <div style="background:linear-gradient(90deg,#7c3aed,#db2777);-webkit-background-clip:text;background-clip:text;-webkit-text-fill-color:transparent;font-size:30px">Painted words</div>
        """),
        ("faded", "<div style=\"opacity:.4\">Faded</div><div style=\"color:rgba(0,0,0,.3)\">Weak</div><div style=\"background:rgba(0,0,0,.05);padding:8px\">On a hint of gray</div><p style=\"color:hsl(210 100% 90%)\">Pale blue on white</p><div style=\"color:color(display-p3 0 0 0.5)\">Wide color</div><div style=\"color:oklch(0.9 0.05 200);background:oklch(0.97 0.02 90)\">Another way to write colors</div>"),
        ("picture behind", "<table width=\"100%\"><tr><td background=\"\(photo)\" bgcolor=\"#203040\" style=\"color:#fff;padding:30px\">On a picture with a color</td></tr></table><div style=\"height:300px\"></div><div style=\"background-image:url(&quot;\(photo)&quot;);color:#fff;padding:20px\">White on a white picture</div>"),
        ("quotes", "<div>Sounds good.</div><div class=\"gmail_quote\"><div style=\"color:#888\">On Monday Sam wrote:</div><blockquote style=\"border-left:1px solid #ccc;padding-left:8px;margin:0\"><div style=\"color:rgb(34,34,34);background-color:rgb(255,255,255)\">Is it fine?</div><ul><li><span style=\"color:#000\">One</span></li></ul></blockquote></div>"),
        ("nothing", "<div>Hello, <b>no colors</b> here. <a href=\"https://example.com\">A link</a></div>"),
    ]

    static func page(_ html: String, dark: Bool, width: CGFloat = 640) async throws -> PageView {
        let p = PageView()
        p.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        p.frame = CGRect(x: 0, y: 0, width: width, height: 600)
        p.show(html) { _ in nil }
        for _ in 0..<200 {
            if p.ready, await p.run("return document.readyState === 'complete' ? {ok: ''} : null") != nil { return p }
            try await Task.sleep(for: .milliseconds(25))
        }
        throw CocoaError(.fileReadUnknown)
    }
    private static func message(_ html: String) -> String { Pages.reading(Body(text: nil, html: html, remotePictures: false), pictures: false) }

    /// Reads the finished page, with none of the app's own calculations: each text and all that is behind it.
    static let weak = """
    const pen = new OffscreenCanvas(1, 1).getContext('2d');
    const num = s => { if (!s.startsWith('rgb')) { pen.clearRect(0, 0, 1, 1); pen.fillStyle = s; pen.fillRect(0, 0, 1, 1); const p = pen.getImageData(0, 0, 1, 1).data; return [p[0], p[1], p[2], p[3] / 255]; } const n = s.match(/[\\d.]+/g).map(Number); return [n[0], n[1], n[2], n[3] ?? 1]; };
    const lum = c => [0.2126, 0.7152, 0.0722].reduce((t, k, i) => { const v = c[i] / 255; return t + k * (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4); }, 0);
    const mix = (a, b) => [0, 1, 2].map(i => a[i] * a[3] + b[i] * (1 - a[3]));
    const out = [], walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let n, count = 0, low = 99;
    while (n = walk.nextNode()) {
        const e = n.parentElement;
        if (!n.data.trim() || e.closest('style') || !e.getClientRects().length) continue;
        const up = []; for (let x = e; x; x = x.parentElement) up.unshift(getComputedStyle(x));
        let backs = [[255, 255, 255]], fade = 1;
        for (const c of up) {
            fade *= c.opacity;
            backs = backs.map(b => mix(num(c.backgroundColor), b));
            if (c.backgroundImage.includes('gradient(') && !c.backgroundImage.includes('url(')) backs = c.backgroundImage.match(/rgba?\\([^)]*\\)/g).map(s => mix(num(s), backs[0]));
        }
        const c = num(up.at(-1).webkitTextFillColor); c[3] *= fade;
        for (const b of backs) {
            const x = lum(mix(c, b)), y = lum(b), r = (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
            low = Math.min(low, r);
            if (r < 4.45) out.push(`${r.toFixed(2)} "${n.data.trim()}" ${c} on ${b.map(Math.round)}`);
        }
        count++;
    }
    return {weak: out.join('\\n'), count: String(count), low: String(low)};
    """
    @Test(arguments: [false, true]) func everyTextCanBeRead(dark: Bool) async throws {
        for m in Self.mails {
            let p = try await Self.page(Self.message(m.html), dark: dark)
            let r = try #require(await p.run(Self.weak))
            #expect(r["weak"] == "" && Int(r["count"]!)! > 0, "\(m.name), dark \(dark): \(r["weak"]!)")
            if let to = ProcessInfo.processInfo.environment["INWATCH_PICTURES"] {
                let i = try await p.takeSnapshot(configuration: nil)
                try NSBitmapImageRep(data: i.tiffRepresentation!)!.representation(using: .png, properties: [:])!.write(to: URL(filePath: to).appending(path: "\(m.name)-\(dark ? "dark" : "light").png"))
            }
        }
    }
    private func colors(_ p: PageView, _ of: String) async throws -> String {
        try #require(await p.run("const c = getComputedStyle(document.querySelector(of)); return {c: c.color + ' on ' + c.backgroundColor}", ["of": of])?["c"])
    }
    @Test func goodColorsStayInLight() async throws {
        let p = try await Self.page(Self.message("<p id=a style='color:#333;background:#fafafa'>Text</p><p id=b style='color:#fff;background:#0b5'>x</p>"), dark: false)
        #expect(try await colors(p, "#a") == "rgb(51, 51, 51) on rgb(250, 250, 250)")
    }
    @Test func whiteMailGetsThePaperOfTheWindow() async throws {
        let p = try await Self.page(Self.message("<div id=a style='color:#000;background:#fff'>Text</div><div style='display:none;color:#fff' id=b>Preview</div>"), dark: true)
        #expect(try await colors(p, "#a").hasSuffix("on rgb(16, 16, 16)"))
        #expect(try await colors(p, "html") == "rgb(242, 242, 240) on rgb(16, 16, 16)")
        #expect(await p.run("return {d: getComputedStyle(document.querySelector('#b')).display}")?["d"] == "none")
    }
    @Test func followsAChangeOfTheWindow() async throws {
        let p = try await Self.page(Self.message("<div id=a style='color:#111;background:#fff'>Text</div>"), dark: false)
        let before = try await colors(p, "#a")
        for dark in [true, false] {
            p.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            for _ in 0..<80 { if try await (colors(p, "#a") == before) != dark { break }; try await Task.sleep(for: .milliseconds(25)) }
            #expect(try await (colors(p, "#a") == before) != dark)
            #expect(await p.run(Self.weak)?["weak"] == "")
        }
    }
    /// What is written in a dark window arrives with the colors it had.
    @Test func answersKeepTheirOwnColors() async throws {
        let quote = "<div>Mine</div><div class=\"inwatch-quote\"><p style=\"color: rgb(0, 0, 0); background-color: white;\">Theirs</p></div>"
        let p = try await Self.page(Pages.editing(quote, inline: false), dark: true)
        #expect(await p.run(Self.weak)?["weak"] == "")
        #expect(await p.run("return {h: shades.html()}")?["h"] == quote)
        // As WebKit does when two lines are joined, and as a paste does.
        let r = await p.run("""
        const shown = getComputedStyle(document.querySelector('p')).color, d = document.body.firstChild;
        d.innerHTML = `<span style="color: ${shown};">joined</span> <b style="color: black;">pasted</b>`;
        await new Promise(f => setTimeout(f, 50));
        return {h: shades.html(), black: getComputedStyle(document.querySelector('b')).color};
        """)
        #expect(r?["h"]?.contains("<span style=\"color: rgb(0, 0, 0);\">joined</span>") == true, "\(r ?? [:])")
        #expect(r?["black"] != "rgb(0, 0, 0)")
        #expect(await p.run(Self.weak)?["weak"] == "")
    }
    @Test func copiesHaveTheColorsOfPaper() async throws {
        let p = try await Self.page(Self.message("<div id=a style='color:#111;background:#fff'>Text</div>"), dark: true)
        let r = await p.run("""
        const c = () => getComputedStyle(document.querySelector('#a')).color, dark = c();
        document.dispatchEvent(new Event('copy'));
        const copied = c();
        await new Promise(f => setTimeout(f, 50));
        return {copied, back: String(c() === dark)};
        """)
        #expect(r?["copied"] == "rgb(17, 17, 17)" && r?["back"] == "true")
    }
    @Test func paperForThePrinterStaysWhite() async throws {
        let p = try await Self.page(Pages.head(false, "html{color-scheme:light;background:#fff;color:#000}") + "<p>Text</p>", dark: true)
        #expect(try await colors(p, "html") == "rgb(0, 0, 0) on rgb(255, 255, 255)")
    }
    /// Long threads open without a wait.
    @Test func longMailIsQuick() async throws {
        let one = Self.mails[0].html.replacing(#/<style>.*?<\/style>/#, with: "")
        let p = try await Self.page(Self.message(String(repeating: one, count: 300)), dark: true)
        let r = try #require(await p.run("const n = document.querySelectorAll('*').length, t = performance.now(); shades.apply(); return {ms: String(performance.now() - t), n: String(n)}"))
        print("shades: \(r)")
        #expect(Double(r["ms"]!)! < 1000)
    }
}
