import Bridge
import SwiftUI

/// Finds words in the open conversation, in every message that has them.
@Observable final class Finder {
    var words = ""
    private(set) var spots: [(message: Int64, index: Int)] = []
    private(set) var at = 0
    @ObservationIgnored private var asked = 0

    func search(_ mail: Mail) async {
        asked += 1
        let mine = asked
        let q = words.trimmingCharacters(in: .whitespaces)
        for p in PagePool.inUse.values { await p.run(Self.js + "clear(); return {};") }
        guard mine == asked else { return }
        (spots, at) = ([], 0)
        guard !q.isEmpty, let o = mail.opened else { return }
        mail.unfold(having: q)
        var found: [(message: Int64, index: Int)] = []
        for m in o.messages where mail.opened?.expanded.contains(m.id) == true {
            // A message that was just unfolded needs a moment to load.
            for _ in 0..<40 {
                if let p = PagePool.inUse[m.id], p.ready, let r = await p.run(Self.js + "return find(q);", ["q": q]), let n = r["count"].flatMap(Int.init) {
                    found += (0..<n).map { (m.id, $0) }
                    break
                }
                try? await Task.sleep(for: .milliseconds(50))
            }
            guard mine == asked else { return }
        }
        spots = found
        // The newest message is the one the person is looking at.
        at = found.firstIndex { $0.message == found.last?.message } ?? 0
        await show()
    }
    func step(_ by: Int) async {
        guard !spots.isEmpty else { return }
        at = (at + by + spots.count) % spots.count
        await show()
    }
    private func show() async {
        guard spots.indices.contains(at) else { return }
        for (id, p) in PagePool.inUse {
            let r = await p.run(Self.js + "return mark(i);", ["i": id == spots[at].message ? spots[at].index : -1])
            if id == spots[at].message, let y = r?["y"].flatMap(Double.init) { p.scrollToVisible(NSRect(x: 0, y: y - 120, width: 10, height: 260)) }
        }
        AccessibilityNotification.Announcement("\(at + 1) of \(spots.count)").post()
    }
    func close() async {
        words = ""
        (spots, at) = ([], 0)
        for p in PagePool.inUse.values { await p.run(Self.js + "clear(); return {};") }
    }

    private static let js = """
    const paint = (name, l) => l.length ? CSS.highlights.set(name, new Highlight(...l)) : CSS.highlights.delete(name);
    const clear = () => { globalThis.spots = []; paint('found', []); paint('now', []); };
    const find = q => {
        clear();
        if (!document.getElementById('inwatch-find')) {
            const s = document.createElement('style');
            s.id = 'inwatch-find';
            s.textContent = '::highlight(found){background-color:#FFE58A;color:#17202E}::highlight(now){background-color:#FF9F2E;color:#17202E}';
            document.head.append(s);
        }
        const nodes = [], walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
        let all = '';
        for (let n; n = walk.nextNode();) {
            if (n.parentElement.closest('style,script,title') || !n.parentElement.getClientRects().length) continue;
            nodes.push([all.length, n]);
            all += n.data;
        }
        // Only when every letter keeps its place.
        const low = s => { const l = s.toLowerCase(); return l.length == s.length ? l : s; };
        const text = low(all).replace(/\\s/g, ' '), want = low(q);
        const place = i => { let a = 0, b = nodes.length; while (b - a > 1) { const m = (a + b) >> 1; nodes[m][0] <= i ? a = m : b = m; } return [nodes[a][1], i - nodes[a][0]]; };
        for (let i = text.indexOf(want); i >= 0 && globalThis.spots.length < 1000; i = text.indexOf(want, i + want.length)) {
            const r = document.createRange(), [e, n] = place(i + want.length - 1);
            r.setStart(...place(i));
            r.setEnd(e, n + 1);
            globalThis.spots.push(r);
        }
        paint('found', globalThis.spots);
        return {count: String(globalThis.spots.length)};
    };
    const mark = i => {
        const r = (globalThis.spots || [])[i];
        paint('now', r ? [r] : []);
        return r ? {y: String(r.getBoundingClientRect().top + scrollY)} : {};
    };

    """
}

struct FindBar: View {
    let finder: Finder
    @Environment(Mail.self) private var mail
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var finder = finder
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").foregroundStyle(Color.ink2)
            TextField("Find in message", text: $finder.words).accessibilityLabel("Find in message").textFieldStyle(.plain).focused($focused)
                .onSubmit { Task { await finder.step(1) } }
            if !finder.words.isEmpty {
                Text(finder.spots.isEmpty ? "Not found" : "\(finder.at + 1) of \(finder.spots.count)").foregroundStyle(Color.ink2).monospacedDigit()
            }
            Button("Previous", systemImage: "chevron.up") { Task { await finder.step(-1) } }.disabled(finder.spots.isEmpty)
            Button("Next", systemImage: "chevron.down") { Task { await finder.step(1) } }.disabled(finder.spots.isEmpty)
            Button("Done") { mail.finding = false }.keyboardShortcut(.cancelAction).labelStyle(.titleOnly)
        }
        .labelStyle(.iconOnly).font(.system(size: 13)).padding(.horizontal, 32).padding(.vertical, 8)
        .background(Color(nsColor: Theme.list)).overlay(alignment: .bottom) { Divider() }
        .task { try? await Task.sleep(for: .milliseconds(50)); focused = true }
        .task(id: finder.words) {
            try? await Task.sleep(for: .milliseconds(120))
            if !Task.isCancelled { await finder.search(mail) }
        }
        .onDisappear { Task { await finder.close() } }
    }
}
