#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Bridge
import SwiftUI
import UniformTypeIdentifiers
import WebKit

/// Gives a page the pictures that came inside its message, under `cid:` addresses.
private final class Pictures: NSObject, WKURLSchemeHandler {
    var find: ((String) async -> (Data, String)?)?
    private var running: Set<ObjectIdentifier> = []

    func webView(_: WKWebView, start task: any WKURLSchemeTask) {
        let id = ObjectIdentifier(task), url = task.request.url!
        running.insert(id)
        let name = String(url.absoluteString.dropFirst(4)).removingPercentEncoding ?? ""
        Task {
            let found = await find?(name)
            // A stopped task may not be answered.
            guard running.remove(id) != nil else { return }
            guard let (data, mime) = found, mime.hasPrefix("image/") else { return task.didFailWithError(URLError(.fileDoesNotExist)) }
            task.didReceive(URLResponse(url: url, mimeType: mime, expectedContentLength: data.count, textEncodingName: nil))
            task.didReceive(data)
            task.didFinish()
        }
    }
    func webView(_: WKWebView, stop task: any WKURLSchemeTask) { running.remove(ObjectIdentifier(task)) }
}

/// Opens an address outside of the app.
enum Links {
    /// Opens what the person clicked in a message, and asks first if its text names another place.
    static func follow(_ u: URL, says: String, on page: PageView) {
        guard let m = linkMismatch(text: says, address: u.absoluteString) else { return open(u) }
        let title = "This link leads somewhere else", text = "It says \(m.says), but it opens \(m.leadsTo).\n\n\(u.absoluteString.prefix(300))"
        #if os(macOS)
        let a = NSAlert()
        a.messageText = title
        a.informativeText = text
        // A button of this name gets only the Escape key, and then the question has no default. This one gets Return, and
        // one that nobody sees passes Escape on to it.
        let cancel = a.addButton(withTitle: "Cancel"), escape = NSButton(title: "", target: cancel, action: #selector(NSButton.performClick))
        (cancel.keyEquivalent, escape.keyEquivalent) = ("\r", "\u{1B}")
        escape.frame = .zero
        escape.setAccessibilityElement(false)
        a.window.contentView?.addSubview(escape)
        a.addButton(withTitle: "Open \(m.leadsTo)")
        guard let w = page.window else { return }
        a.beginSheetModal(for: w) { if $0 == .alertSecondButtonReturn { open(u) } }
        #else
        let a = UIAlertController(title: title, message: text, preferredStyle: .alert)
        a.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        a.addAction(UIAlertAction(title: "Open \(m.leadsTo)", style: .default) { _ in open(u) })
        var top = page.window?.rootViewController
        while let next = top?.presentedViewController { top = next }
        top?.present(a, animated: true)
        #endif
    }
    #if os(macOS)
    /// Gets addresses in place of the browser, so that a script or a test can look at them.
    static var takes: ((URL) -> Void)?
    #endif
    static func open(_ u: URL) {
        #if os(macOS)
        if let takes { return takes(u) }
        // Only tests run this outside of an app. They must never reach the browser of whoever runs them.
        guard Bundle.main.bundleURL.pathExtension == "app" else { return }
        NSWorkspace.shared.open(u)
        #else
        // A phone would ask which app to write with, and this is one.
        if u.scheme == "mailto", let m = Delegate.mail { m.write(to: u) } else { UIApplication.shared.open(u) }
        #endif
    }
}

/// The page's messages would keep it alive if it received them itself.
private final class Ear: NSObject, WKScriptMessageHandler {
    weak var page: PageView?
    func userContentController(_: WKUserContentController, didReceive m: WKScriptMessage) {
        if let b = m.body as? [String: Any], let kind = b["kind"] as? String { page?.heard(kind, b) }
    }
}

/// A page that never runs scripts of its own and never leaves its text. The app's own small script lives in
/// a separate world that the page cannot reach.
final class PageView: WKWebView, WKNavigationDelegate, WKUIDelegate {
    var onHeight: ((CGFloat) -> Void)?
    var onEvent: ((String, [String: Any]) -> Void)?
    var onFiles: (([URL]) -> Void)?
    /// Once the page and its pictures are there.
    var onLoaded: (() -> Void)?
    /// As tall as its content, and scrolled by the pane around it.
    var growing = true
    private(set) var shown: String?
    /// What to show if macOS or iOS ends the page's process. A text being written is not what it was at the start any more.
    var again: (() -> String)?
    /// Whether what is shown has loaded.
    private(set) var ready = false
    private let pictures = Pictures()
    /// Every page there is, so that they follow the theme. A text being written cannot simply be loaded again.
    private static let all = NSHashTable<PageView>.weakObjects()
    static func themeChanged() {
        for p in all.allObjects { Task { await p.repaint() } }
    }
    private func repaint() async { await run(Shades.repaint, ["css": Pages.colors, "colors": Shades.colors]) }

    private static let tell = "const tell = (kind, more) => webkit.messageHandlers.inwatch.postMessage({kind, ...more});\n"
    /// How tall the page is. What hangs out of the body counts too, such as a text that stands at a fixed place.
    private static let measure = """
    const size = () => {
        // Without a width, every line would be broken after each word.
        if (!innerWidth) return;
        const b = document.body, out = Math.max(0, b.scrollHeight - b.clientHeight) * (parseFloat(b.style.zoom) || 1);
        tell('height', {value: Math.ceil(document.documentElement.getBoundingClientRect().height + (out > 1 ? out : 0))});
    };
    new ResizeObserver(size).observe(document.body);
    document.addEventListener('load', size, true);
    addEventListener('load', size);

    """
    /// Remembers the text of the link that was clicked last. On a Mac, the pointer shows where a link leads, whatever the
    /// sender wrote there. On a phone, holding a finger on it does.
    private static let links = """
    document.addEventListener('click', e => {
        const a = e.target.closest?.('a, area');
        globalThis.clicked = (a?.innerText || a?.alt || '').trim().slice(0, 1000);
    }, true);
    if (\(isMac)) for (const a of document.links) { a.title = a.href; for (const e of a.querySelectorAll('[title]')) e.removeAttribute('title'); }

    """
    #if os(macOS)
    private static let isMac = true
    #else
    private static let isMac = false
    #endif
    /// The window of a message is as tall as its text, so nothing in it may be as tall as the window: it would stay at
    /// whatever height it had first, or grow forever. `Pages.whole` does the same for parts of the whole page.
    private static let steady = links + """
    {
        // Addresses stay as they are.
        const fix = s => s.replace(/url\\([^)]*\\)|(min-height\\s*:\\s*)?([\\d.]+)[dsl]?v(h|b|min|max)\\b/gi, (all, least, n, unit) =>
            n === undefined || (!least && /m/i.test(unit)) ? all : least ? least + '0' : n * 6 + 'px');
        const has = s => /\\d[dsl]?v(h|b|min|max)\\b/i.test(s ?? '');
        for (const e of document.querySelectorAll('style:not(#inwatch-theme)')) if (has(e.textContent)) e.textContent = fix(e.textContent);
        for (const e of document.querySelectorAll('[style*="v" i]')) { const s = e.getAttribute('style'); if (has(s)) e.setAttribute('style', fix(s)); }
    }

    """
    #if os(macOS)
    static let reading = steady + Aloud.script
    #else
    /// Mail made for a wide window is made smaller until it fits.
    static let reading = steady + """
    let fitted = 0;
    const fit = again => {
        if (!innerWidth || (!again && innerWidth === fitted)) return;
        fitted = innerWidth;
        document.body.style.zoom = 1;
        const wide = document.documentElement.scrollWidth;
        if (wide > innerWidth + 1) document.body.style.zoom = innerWidth / wide;
        size();
    };
    fit(true);
    addEventListener('load', () => fit(true));
    addEventListener('resize', () => fit(false));

    """ + Aloud.script
    #endif

    init(script: String = PageView.reading) {
        let c = WKWebViewConfiguration(), pictures = pictures, ear = Ear()
        c.websiteDataStore = .nonPersistent()
        c.defaultWebpagePreferences.allowsContentJavaScript = false
        c.setURLSchemeHandler(pictures, forURLScheme: "cid")
        c.userContentController.addUserScript(WKUserScript(source: Shades.before, injectionTime: .atDocumentStart, forMainFrameOnly: true, in: .defaultClient))
        c.userContentController.addUserScript(
            WKUserScript(source: Self.tell + Shades.script + Self.measure + script, injectionTime: .atDocumentEnd, forMainFrameOnly: true, in: .defaultClient))
        c.userContentController.add(ear, contentWorld: .defaultClient, name: "inwatch")
        super.init(frame: .zero, configuration: c)
        Self.all.add(self)
        ear.page = self
        navigationDelegate = self
        uiDelegate = self
        underPageBackgroundColor = .clear
        #if os(macOS)
        allowsMagnification = false
        #else
        isOpaque = false
        backgroundColor = .clear
        scrollView.backgroundColor = .clear
        scrollView.contentInsetAdjustmentBehavior = .never
        #endif
    }
    required init?(coder: NSCoder) { nil }

    func takeKeyboard() {
        #if os(macOS)
        window?.makeFirstResponder(self)
        #else
        becomeFirstResponder()
        #endif
    }

    func show(_ html: String, pictures find: @escaping (String) async -> (Data, String)?) {
        guard html != shown else { return }
        shown = html
        ready = false
        pictures.find = find
        loadHTMLString(html, baseURL: nil)
    }
    fileprivate func heard(_ kind: String, _ body: [String: Any]) {
        if kind == "height" { onHeight?(CGFloat(body["value"] as? Double ?? 0)) } else { onEvent?(kind, body) }
    }
    /// Runs one of the app's own functions, not the page's.
    @discardableResult func run(_ js: String, _ arguments: [String: Any] = [:]) async -> [String: String]? {
        (try? await callAsyncJavaScript(js, arguments: arguments, contentWorld: .defaultClient)) as? [String: String]
    }

    func webView(_: WKWebView, decidePolicyFor a: WKNavigationAction) async -> WKNavigationActionPolicy {
        if a.navigationType == .other, a.request.url?.scheme == "about" { return .allow }
        if a.navigationType == .linkActivated, let u = a.request.url, ["http", "https", "mailto"].contains(u.scheme) {
            // The page answers only once this has returned.
            Task { Links.follow(u, says: await run("return {text: globalThis.clicked ?? ''}")?["text"] ?? "", on: self) }
        }
        return .cancel
    }
    #if !os(macOS)
    /// The whole address, without loading anything from it.
    func webView(_: WKWebView, contextMenuConfigurationFor e: WKContextMenuElementInfo) async -> UIContextMenuConfiguration? {
        guard let u = e.linkURL, ["http", "https", "mailto"].contains(u.scheme) else { return nil }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in
            UIMenu(title: u.absoluteString, children: [
                UIAction(title: "Open", image: UIImage(systemName: "arrow.up.forward.square")) { _ in Links.open(u) },
                UIAction(title: "Copy Address", image: UIImage(systemName: "doc.on.doc")) { _ in UIPasteboard.general.url = u },
            ])
        }
    }
    #endif
    func webView(_ v: WKWebView, didFinish _: WKNavigation!) { ready = !v.isLoading; if ready { onLoaded?() } }
    func webViewWebContentProcessDidTerminate(_: WKWebView) {
        guard let s = again?() ?? shown else { return }
        shown = s
        loadHTMLString(s, baseURL: nil)
    }

    #if os(macOS)
    override func scrollWheel(with e: NSEvent) {
        if growing, abs(e.scrollingDeltaY) >= abs(e.scrollingDeltaX) { nextResponder?.scrollWheel(with: e) } else { super.scrollWheel(with: e) }
    }
    /// The browser's own menu offers to reload or open pages, which means nothing here.
    override func willOpenMenu(_ menu: NSMenu, with event: NSEvent) {
        let no = ["Reload", "Back", "Forward", "OpenLinkInNewWindow", "DownloadLinkedFile", "DownloadImage", "OpenImageInNewWindow"]
        menu.items.removeAll { i in no.contains { i.identifier?.rawValue == "WKMenuItemIdentifier" + $0 } }
    }

    // Files dropped on a text being written become attachments.
    private func files(_ i: any NSDraggingInfo) -> [URL] {
        guard onFiles != nil else { return [] }
        return i.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
    }
    override func draggingEntered(_ i: any NSDraggingInfo) -> NSDragOperation { files(i).isEmpty ? super.draggingEntered(i) : .copy }
    override func draggingUpdated(_ i: any NSDraggingInfo) -> NSDragOperation { files(i).isEmpty ? super.draggingUpdated(i) : .copy }
    override func prepareForDragOperation(_ i: any NSDraggingInfo) -> Bool { files(i).isEmpty ? super.prepareForDragOperation(i) : true }
    override func performDragOperation(_ i: any NSDraggingInfo) -> Bool {
        let l = files(i)
        guard !l.isEmpty else { return super.performDragOperation(i) }
        onFiles?(l)
        return true
    }
    #endif
}

/// Pages kept ready, because making one takes longer than opening a message should.
enum PagePool {
    private static var free: [PageView] = []
    /// The pages of the open conversation, by message.
    static var inUse: [Int64: PageView] = [:]
    static func warm() { if free.isEmpty { give(PageView()) } }
    static func take() -> PageView { free.popLast() ?? PageView() }
    static func give(_ p: PageView) {
        Aloud.shared.left(p)
        p.onHeight = nil
        p.onEvent = nil
        inUse = inUse.filter { $0.value !== p }
        p.show("<!doctype html><title></title>") { _ in nil }
        if free.count < 3 { free.append(p) }
    }
}

#if os(macOS)
/// The text of a received message.
struct MessagePage: NSViewRepresentable {
    let core: Core
    let message: Message
    let page: String
    @Binding var height: CGFloat

    func makeNSView(context: Context) -> PageView { PagePool.take() }
    static func dismantleNSView(_ v: PageView, coordinator: ()) { PagePool.give(v) }
    func updateNSView(_ v: PageView, context: Context) {
        let height = $height
        PagePool.inUse[message.id] = v
        v.onHeight = { h in if h > 0, abs(h - height.wrappedValue) > 0.5 { height.wrappedValue = h } }
        let (core, message) = (core, message)
        Aloud.shared.shows(message.id, on: v)
        v.show(page) { await Pages.picture($0, in: [message], core: core) }
        v.setAccessibilityLabel("Message from \(message.from.short)")
    }
}
#endif
