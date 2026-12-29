import Bridge
import Testing
import WebKit
@testable import InWatch

/// A message is as tall as its text, whatever it asks for. Its window follows that height, as it does in the app.
@MainActor struct HeightTests {
    private nonisolated static let lines = String(repeating: "<p>A line of text</p>", count: 20)
    nonisolated static let messages = [
        ("plain", lines),
        ("as tall as the window", "<style>html,body{height:100%!important;margin:0}</style>" + lines),
        ("no height", "<style>body{height:1px;max-height:0;overflow:hidden}</style>" + lines),
        ("floats", "<div style=\"float:left;width:100%\">\(lines)</div>"),
        ("fixed place", "<div style=\"position:absolute;top:10px;height:100%\">\(lines)</div>"),
        ("body at a fixed place", "<style>body{position:absolute;height:100%}</style>" + lines),
        ("at least the window", "<div style=\"min-height:100vh;padding:20px\">\(lines)</div>"),
        ("exactly the window", "<style>.a{height:100vh}</style><div class=\"a\">\(lines)</div>"),
        ("a wide table", "<style>html,body{height:100%}</style><table width=\"700\" height=\"100%\"><tr><td>\(lines)</td></tr></table>"),
    ]

    @Test(arguments: messages.map(\.0), [8.0, 60.0]) func asTallAsItsText(_ name: String, _ start: Double) async throws {
        let html = Self.messages.first { $0.0 == name }!.1
        let p = PageView()
        p.frame = CGRect(x: 0, y: 0, width: 390, height: start)
        var told = 0
        p.onHeight = { h in
            guard h > 0, abs(h - p.frame.height) > 0.5, told < 50 else { return }
            told += 1
            p.setFrameSize(NSSize(width: 390, height: h))
        }
        p.show(Pages.reading(Body(text: nil, html: html, remotePictures: false), pictures: false)) { _ in nil }
        for _ in 0..<200 where !p.ready { try await Task.sleep(for: .milliseconds(25)) }
        try await Task.sleep(for: .milliseconds(400))
        let r = await p.run("return {end: String(Math.max(...[...document.querySelectorAll('p')].map(e => e.getBoundingClientRect().bottom)))}")
        let end = try #require(r?["end"].flatMap(Double.init))
        #expect(end > 300)
        #expect(p.frame.height >= end - 1, "\(name) is cut off at \(p.frame.height) of \(end)")
        #expect(p.frame.height < end + 80, "\(name) has \(p.frame.height) for \(end)")
        #expect(told < 5, "\(name) changed its height \(told) times")
    }
}
