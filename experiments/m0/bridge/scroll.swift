// Scrolls a 300,000-row list backed by the Rust core and times each frame.
import AppKit

final class Counter: Listener, @unchecked Sendable {
    let lock = NSLock(); var n = 0; let goal: Int; let done = DispatchSemaphore(value: 0)
    init(_ g: Int) { goal = g }
    func changed(count: UInt32) { lock.lock(); n += 1; let f = n == goal; lock.unlock(); if f { done.signal() } }
}
func ms(_ b: () -> Void) -> Double {
    let t = DispatchTime.now().uptimeNanoseconds; b()
    return Double(DispatchTime.now().uptimeNanoseconds - t) / 1e6
}
func pct(_ a: [Double], _ p: Double) -> Double { let s = a.sorted(); return s[min(s.count - 1, Int(Double(s.count) * p))] }

final class Cell: NSTableCellView {
    let a = NSTextField(labelWithString: ""), b = NSTextField(labelWithString: ""), c = NSTextField(labelWithString: "")
    override init(frame: NSRect) {
        super.init(frame: frame)
        a.font = .boldSystemFont(ofSize: 13); c.textColor = .secondaryLabelColor
        for (i, f) in [a, b, c].enumerated() {
            f.lineBreakMode = .byTruncatingTail
            f.frame = NSRect(x: 8, y: 42 - i * 19, width: 480, height: 18); addSubview(f)
        }
    }
    required init?(coder: NSCoder) { fatalError() }
}

@MainActor final class List: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    let box: Mailbox, table = NSTableView(), scroll = NSScrollView()
    var window: NSWindow!, pages: [Int: [Row]] = [:], link: CADisplayLink?
    var fetches: [Double] = [], work: [Double] = [], gaps: [Double] = [], last = 0.0, step = 0, refresh = 0.0
    let frames = 1200
    init(_ b: Mailbox) {
        box = b; super.init()
        table.rowHeight = 64; table.headerView = nil
        table.addTableColumn(NSTableColumn(identifier: .init("m")))
        table.dataSource = self; table.delegate = self
        scroll.documentView = table; scroll.hasVerticalScroller = true
        window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 500, height: 800), styleMask: [.titled], backing: .buffered, defer: false)
        window.title = "InWatch scroll test (closes itself)"; window.contentView = scroll
        window.orderFrontRegardless()
        link = scroll.displayLink(target: self, selector: #selector(tick)); link!.add(to: .main, forMode: .common)
    }
    func numberOfRows(in t: NSTableView) -> Int { Int(box.count()) }
    func row(_ i: Int) -> Row {
        let p = i / 100
        if pages[p] == nil {
            if pages.count > 50 { pages.removeAll() }
            fetches.append(ms { pages[p] = box.rows(start: UInt32(p * 100), count: 100) })
        }
        return pages[p]![i % 100]
    }
    func tableView(_ t: NSTableView, viewFor c: NSTableColumn?, row i: Int) -> NSView? {
        let id = NSUserInterfaceItemIdentifier("c")
        let v = t.makeView(withIdentifier: id, owner: nil) as? Cell ?? { let v = Cell(frame: NSRect(x: 0, y: 0, width: 500, height: 64)); v.identifier = id; return v }()
        let r = row(i); v.a.stringValue = r.sender; v.b.stringValue = r.subject; v.c.stringValue = r.snippet
        return v
    }
    @objc func tick(_ l: CADisplayLink) {
        refresh = l.duration * 1000
        if last > 0 { gaps.append((l.timestamp - last) * 1000) }
        last = l.timestamp; step += 1
        // First half: a fast flick, about 90 rows a frame's worth of travel every 8 frames.
        // Second half: jumps across the whole mailbox, as when dragging the scroll bar.
        let max = table.frame.height - scroll.contentView.bounds.height
        let y = step < frames / 2 ? Double(step) * 700 : max * Double((step * 7919) % 10007) / 10007
        work.append(ms {
            scroll.contentView.scroll(to: NSPoint(x: 0, y: y)); scroll.reflectScrolledClipView(scroll.contentView)
            window.layoutIfNeeded(); window.displayIfNeeded()
        })
        if step == frames {
            l.invalidate()
            func show(_ n: String, _ a: ArraySlice<Double>) {
                let a = Array(a); print(String(format: "%@: median %.2f  p99 %.2f  max %.2f ms", n, pct(a, 0.5), pct(a, 0.99), a.max()!))
            }
            print(String(format: "display refresh %.2f ms, %d frames", refresh, frames))
            show("work per frame, flick", work[5..<(frames / 2)]); show("work per frame, jumps", work[(frames / 2)...])
            show("time between frames", gaps[5...]); show("fetch of 100 rows", fetches[...])
            print("frames late by more than half a refresh: \(gaps[5...].filter { $0 > refresh * 1.5 }.count)")
            print("late frames at: \(gaps.enumerated().filter { $0.offset >= 5 && $0.element > refresh * 1.5 }.map { "\($0.offset + 2) (\(Int($0.element)) ms)" })")
            exit(0)
        }
    }
}

let path = CommandLine.arguments[1]
var box: Mailbox!
print(String(format: "create or open: %.0f ms", ms { box = Mailbox.open(path: path, messages: CommandLine.arguments.count > 2 ? 300_000 : 0) }))
print(String(format: "smallest call: %.3f us", ms { for _ in 0..<100_000 { _ = box.count() } } / 100))
let k = Counter(100_000)
print(String(format: "callback from Rust: %.3f us", ms { box.simulateSync(times: 100_000, listener: k); k.done.wait() } / 100))
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
DispatchQueue.main.asyncAfter(deadline: .now() + 45) { print("timed out: no display frames"); exit(1) }
let list = MainActor.assumeIsolated { List(box) }
app.run()
