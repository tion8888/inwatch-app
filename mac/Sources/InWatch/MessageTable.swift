import AppKit
import Bridge
import SwiftUI

/// The message list. A native table, because it must scroll 300,000 conversations without a hitch.
struct MessageTable: NSViewRepresentable {
    let mail: Mail
    let compact: Bool
    var theme = Theme.now

    func makeCoordinator() -> Coordinator { Coordinator(mail) }
    func makeNSView(context: Context) -> NSScrollView {
        let t = Table(), c = context.coordinator
        t.addTableColumn(NSTableColumn(identifier: .init("message")))
        t.headerView = nil
        t.style = .plain
        t.intercellSpacing = .zero
        t.backgroundColor = Theme.list
        t.allowsMultipleSelection = true
        t.allowsTypeSelect = false
        t.dataSource = c
        t.delegate = c
        t.mail = mail
        t.setAccessibilityLabel("Messages")
        t.menu = NSMenu()
        t.menu!.delegate = c
        c.table = t
        let s = NSScrollView()
        s.documentView = t
        s.hasVerticalScroller = true
        s.backgroundColor = Theme.list
        return s
    }
    func updateNSView(_ s: NSScrollView, context: Context) {
        context.coordinator.dress(theme, s)
        context.coordinator.update(listed: mail.listed, fresh: mail.fresh, spot: mail.spot, compact: compact, selected: mail.selected)
    }

    final class Table: NSTableView {
        weak var mail: Mail?
        /// Whether the mouse button is down on the list. Replaced by the click check. Do not override mouseDown for this: a table that does
        /// tracks the mouse in another way on macOS 27.
        static var pressed: (Table) -> Bool = { t in
            guard NSEvent.pressedMouseButtons & 1 != 0, let w = t.window else { return false }
            return t.visibleRect.contains(t.convert(w.mouseLocationOutsideOfEventStream, from: nil))
        }
        override func keyDown(with e: NSEvent) {
            switch e.specialKey {
            case .delete?, .deleteForward?, .backspace?: mail?.trash()
            default: super.keyDown(with: e)
            }
        }
        override func menu(for e: NSEvent) -> NSMenu? {
            let r = row(at: convert(e.locationInWindow, from: nil))
            if r >= 0, !selectedRowIndexes.contains(r) { selectRowIndexes([r], byExtendingSelection: false) }
            return super.menu(for: e)
        }
    }

    final class Coordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate {
        let mail: Mail
        weak var table: Table?
        private var listing = Listing()
        private var rows: [Int64: Row] = [:]
        private var seen = (listed: -1, fresh: -1, compact: false)
        private var spot: Spot?
        private var telling = false
        /// The table marked another row, but has not told of it yet. macOS 26 marks it when the button goes down, and tells when it comes up.
        private var choosing = false
        private var waiting = false
        private var theme = Theme.now
        init(_ m: Mail) { mail = m }

        func dress(_ t: Theme, _ s: NSScrollView) {
            guard t != theme, let table else { return }
            theme = t
            (table.backgroundColor, s.backgroundColor) = (Theme.list, Theme.list)
            table.enumerateAvailableRowViews { v, _ in
                v.needsDisplay = true
                for x in v.subviews { x.needsDisplay = true }
            }
        }
        /// While the person presses a message, the table stays as it is. Otherwise the old choice would come back before the
        /// button is up, and the click would be lost, or the message under the pointer would be another one by then.
        private func hold(_ t: Table) -> Bool {
            guard !waiting else { return true }
            guard choosing || Table.pressed(t) else { return false }
            waiting = true
            Task { [weak self, weak t] in
                while let t, Table.pressed(t) { try? await Task.sleep(for: .milliseconds(20)) }
                // The button is up a moment before the table hears of it.
                try? await Task.sleep(for: .milliseconds(50))
                guard let self else { return }
                (waiting, choosing) = (false, false)
                update(listed: mail.listed, fresh: mail.fresh, spot: mail.spot, compact: mail.compactList, selected: mail.selected)
            }
            return true
        }
        func update(listed: Int, fresh: Int, spot: Spot, compact: Bool, selected: Set<Int64>) {
            guard let t = table, !hold(t) else { return }
            if listed != seen.listed || compact != seen.compact {
                // Keep what the person looks at in place when mail arrives above it.
                let top = t.row(at: NSPoint(x: 1, y: t.visibleRect.minY + 1))
                var anchor: (Int64, CGFloat)?
                if self.spot == spot, t.visibleRect.minY > 10, top >= 0 {
                    for r in top..<min(top + 3, listing.rows) {
                        if case .entry(let i) = listing.line(r) { anchor = (listing.entries[i].conversation, t.rect(ofRow: r).minY - t.visibleRect.minY); break }
                    }
                }
                listing = mail.listing
                rows = [:]
                telling = true
                t.reloadData()
                telling = false
                if let (key, offset) = anchor, let i = listing.index(of: key) {
                    t.scroll(NSPoint(x: 0, y: t.rect(ofRow: listing.row(ofEntry: i)).minY - offset))
                } else if self.spot != spot { t.scroll(.zero) }
                self.spot = spot
            } else if fresh != seen.fresh {
                rows = [:]
                let r = t.rows(in: t.visibleRect)
                for i in r.lowerBound..<r.upperBound { (t.view(atColumn: 0, row: i, makeIfNecessary: false) as? RowView).map { fill($0, i) } }
            }
            let chosen = IndexSet(selected.compactMap { k in listing.index(of: k).map(listing.row(ofEntry:)) })
            if chosen != t.selectedRowIndexes {
                telling = true
                t.selectRowIndexes(chosen, byExtendingSelection: false)
                telling = false
                if let r = chosen.first, chosen.count == 1 { t.scrollRowToVisible(r) }
            }
            seen = (listed, fresh, compact)
        }

        func conversation(inRow r: Int) -> Int64? { if r < listing.rows, case .entry(let i) = listing.line(r) { listing.entries[i].conversation } else { nil } }
        func numberOfRows(in _: NSTableView) -> Int { listing.rows }
        func tableView(_: NSTableView, heightOfRow r: Int) -> CGFloat {
            if case .heading = listing.line(r) { return 30 }
            let h: CGFloat = mail.compactList ? 66 : 84
            if mail.spot == .search, case .entry(let i) = listing.line(r), let hit = mail.searching.hits[listing.entries[i].message] { return hit.file != nil ? 102 : 84 }
            return h
        }
        func tableView(_: NSTableView, isGroupRow _: Int) -> Bool { false }
        func tableView(_: NSTableView, shouldSelectRow r: Int) -> Bool { if case .entry = listing.line(r) { true } else { false } }
        func tableView(_ t: NSTableView, rowViewForRow _: Int) -> NSTableRowView? { SelectionRow() }
        func tableView(_ t: NSTableView, viewFor _: NSTableColumn?, row r: Int) -> NSView? {
            let id = NSUserInterfaceItemIdentifier("row")
            let v = t.makeView(withIdentifier: id, owner: nil) as? RowView ?? RowView()
            v.identifier = id
            fill(v, r)
            return v
        }
        private func fill(_ v: RowView, _ r: Int) {
            guard r < listing.rows else { return }
            switch listing.line(r) {
            case .heading(let s): v.show(heading: s)
            case .entry(let i):
                let m = listing.entries[i].message
                if rows[m] == nil { load(around: i) }
                if mail.spot == .search, i > listing.entries.count - 15 { mail.searching.more() }
                if mail.spot == .snoozed { rows[m]?.date = listing.entries[i].date }
                if mail.spot == .search, let row = rows[m] { v.show(row, look: mail.look(row.account), hit: mail.searching.hits[m], typed: mail.searching.text) } else if let row = rows[m] { v.show(row, look: mail.look(row.account), outgoing: mail.spot.label == "SENT", compact: mail.compactList) } else { v.show(heading: "") }
            }
        }
        private func load(around i: Int) {
            if rows.count > 5000 { rows = [:] }
            let part = listing.entries[max(0, i - 25)..<min(listing.entries.count, i + 35)].map(\.message).filter { rows[$0] == nil }
            for r in (try? mail.core.rows(messages: part, label: mail.spot.label)) ?? [] { rows[r.message] = r }
        }
        func tableViewSelectionIsChanging(_: Notification) { if !telling { choosing = true } }
        func tableViewSelectionDidChange(_: Notification) {
            choosing = false
            guard !telling, let t = table else { return }
            mail.select(Set(t.selectedRowIndexes.compactMap { r in if case .entry(let i) = listing.line(r) { listing.entries[i].conversation } else { nil } }))
        }
        func tableView(_ t: NSTableView, rowActionsForRow r: Int, edge: NSTableView.RowActionEdge) -> [NSTableViewRowAction] {
            guard case .entry(let i) = listing.line(r) else { return [] }
            let key = listing.entries[i].conversation, mail = mail
            func action(_ title: String, _ icon: String, _ style: NSTableViewRowAction.Style, _ run: @escaping () -> Void) -> NSTableViewRowAction {
                let a = NSTableViewRowAction(style: style, title: title) { _, _ in t.rowActionsVisible = false; mail.act(on: key, run) }
                a.image = NSImage(systemSymbolName: icon, accessibilityDescription: title)
                return a
            }
            return edge == .leading
                ? [action(mail.putAway ? "Inbox" : "Archive", mail.putAway ? "tray" : "archivebox", .regular) { mail.archive() }]
                : [action("Delete", "trash", .destructive) { mail.trash() }]
        }

        func menuNeedsUpdate(_ menu: NSMenu) {
            menu.removeAllItems()
            guard !mail.selected.isEmpty else { return }
            let mail = mail
            func add(_ title: String, _ icon: String, _ run: @escaping () -> Void) {
                let i = Action.item(title, run)
                i.image = NSImage(systemSymbolName: icon, accessibilityDescription: nil)
                menu.addItem(i)
            }
            if mail.selected.count == 1 {
                add("Reply", "arrowshape.turn.up.left") { mail.answer(.sender) }
                add("Reply All", "arrowshape.turn.up.left.2") { mail.answer(.all) }
                add("Forward", "arrowshape.turn.up.right") { mail.answer(.forward) }
                menu.addItem(.separator())
            }
            let away = mail.putAway
            if away { add("Move to Inbox", "tray") { mail.toInbox() } } else { add("Archive", "archivebox") { mail.archive() } }
            if !away || mail.spot == .snoozed {
                let sub = NSMenu(), i = NSMenuItem(title: mail.spot == .snoozed ? "Change Time" : "Snooze", action: nil, keyEquivalent: "")
                i.image = NSImage(systemSymbolName: "clock", accessibilityDescription: nil)
                for c in Snooze.choices(start: mail.planner.working.lowerBound) { sub.addItem(Action.item("\(c.name), \(Words.planned(c.at))") { mail.snooze(until: Moment(c.at)) }) }
                sub.addItem(.separator())
                sub.addItem(Action.item("Choose…") { mail.snoozePicker = true })
                i.submenu = sub
                menu.addItem(i)
            }
            if mail.spot.label != "TRASH" { add("Delete", "trash") { mail.trash() } }
            if mail.spot.label != "SPAM" { add("Move to Spam", "xmark.bin") { mail.junk() } }
            menu.addItem(.separator())
            add("Mark as Read", "envelope.open") { mail.mark(unread: false) }
            add("Mark as Unread", "envelope.badge") { mail.mark(unread: true) }
            if mail.selected.count == 1 { add("New Rule from This Message…", "line.3.horizontal.decrease.circle") { mail.newRule() } }
            let l = mail.moveTargets
            if !l.isEmpty {
                let sub = NSMenu(), i = NSMenuItem(title: "Move to", action: nil, keyEquivalent: "")
                i.image = NSImage(systemSymbolName: "folder", accessibilityDescription: nil)
                for p in l { sub.addItem(Action.item(p.name) { mail.move(to: p) }) }
                i.submenu = sub
                menu.addItem(i)
            }
        }
    }

    /// What a menu item does. The item itself holds on to it.
    final class Action: NSObject {
        private let run: () -> Void
        init(_ run: @escaping () -> Void) { self.run = run }
        @objc func go() { run() }
        static func item(_ title: String, _ run: @escaping () -> Void) -> NSMenuItem {
            let a = Action(run), i = NSMenuItem(title: title, action: #selector(go), keyEquivalent: "")
            i.target = a
            i.representedObject = a
            return i
        }
    }

    final class SelectionRow: NSTableRowView {
        override func drawSelection(in _: NSRect) {
            Theme.selection.setFill()
            let r = Theme.corner, box = bounds.insetBy(dx: 8, dy: 1)
            NSBezierPath(roundedRect: box, xRadius: r, yRadius: r).fill()
            guard Theme.now == .winamp else { return }
            for (color, y) in [(NSColor.white.withAlphaComponent(0.22), box.minY), (NSColor.black.withAlphaComponent(0.55), box.maxY - 1)] {
                color.setFill()
                NSRect(x: box.minX + r, y: y, width: box.width - 2 * r, height: 1).fill()
            }
        }
        // The text keeps its colors: the selection is pale in both modes.
        override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }
    }
}

/// One line of the list, drawn directly. It holds a dozen strings and no controls.
final class RowView: NSView {
    private var row: Row?
    private var heading: String?
    private var tint = Theme.tints[0]
    private var outgoing = false, compact = false
    /// For search results: the text with what was found marked, and the file it was found in.
    private var found: (who: NSAttributedString, subject: NSAttributedString, text: NSAttributedString, file: NSAttributedString?)?
    override var isFlipped: Bool { true }

    func show(heading s: String) {
        (heading, row, found) = (s, nil, nil)
        setAccessibilityElement(!s.isEmpty)
        setAccessibilityRole(.staticText)
        setAccessibilityLabel(s)
        needsDisplay = true
    }
    func show(_ r: Row, look: Look, outgoing: Bool, compact: Bool) {
        (heading, row, tint, self.outgoing, self.compact, found) = (nil, r, look.tint, outgoing, compact, nil)
        setAccessibilityElement(true)
        setAccessibilityRole(.staticText)
        let marks = [r.unread ? "unread" : nil, r.flagged ? "flagged" : nil, r.files ? "has attachment" : nil].compactMap { $0 }
        setAccessibilityLabel(([who, r.subject, Words.short(r.date), "to \(r.address)"] + marks).joined(separator: ", "))
        toolTip = nil
        needsDisplay = true
    }
    func show(_ r: Row, look: Look, hit: SearchHit?, typed: String) {
        show(r, look: look, outgoing: false, compact: false)
        let top = r.unread ? Self.styles.strong : Self.styles.plain, own = hit?.excerpt ?? []
        let inFile = hit?.file != nil
        let text = inFile || own.isEmpty ? Self.marked(markHits(typed: typed, text: r.snippet), Self.styles.second) : Self.marked(own, Self.styles.second)
        var file: NSAttributedString?
        if inFile, let name = hit?.fileName {
            let s = NSMutableAttributedString(string: "In \(name)\(hit?.filePage.map { ", page \($0)" } ?? ""): ", attributes: Self.styles.second)
            s.append(Self.marked(own, Self.styles.second))
            file = s
        }
        found = (Self.marked(markHits(typed: typed, text: who), top), Self.marked(markHits(typed: typed, text: r.subject.isEmpty ? "No subject" : r.subject), top), text, file)
        setAccessibilityLabel([who, r.subject, text.string, file?.string, Words.short(r.date), "to \(r.address)"].compactMap { $0 }.joined(separator: ", "))
    }
    private static func marked(_ l: [Piece], _ style: [NSAttributedString.Key: Any]) -> NSAttributedString {
        let out = NSMutableAttributedString()
        for p in l {
            // A line break would hide the rest of the line.
            let s = p.text.replacing(#/\s+/#, with: " ")
            out.append(NSAttributedString(string: s, attributes: p.hit ? style.merging([.backgroundColor: Theme.mark, .foregroundColor: Theme.markText]) { $1 } : style))
        }
        return out
    }
    private var who: String {
        guard let r = row else { return "" }
        return outgoing || r.own ? "To \(r.to.isEmpty ? "nobody" : r.to.short)" : r.from.short
    }

    private static func style(_ size: CGFloat, _ weight: NSFont.Weight, _ color: NSColor) -> [NSAttributedString.Key: Any] {
        let p = NSMutableParagraphStyle()
        p.lineBreakMode = .byTruncatingTail
        return [.font: NSFont.systemFont(ofSize: size, weight: weight), .foregroundColor: color, .paragraphStyle: p]
    }
    /// Made once for each theme, because every row needs them each time it is drawn.
    private struct Styles {
        let theme = Theme.now
        let strong = style(13, .semibold, Theme.ink), plain = style(13, .regular, Theme.ink)
        let second = style(12, .regular, Theme.ink2), third = style(12, .regular, Theme.ink3)
        let head = style(12, .semibold, Theme.ink3), unreadTime = style(12, .semibold, Theme.ink)
        var icons: [String: NSImage] = [:]
    }
    private static var made = Styles()
    private static var styles: Styles { if made.theme != Theme.now { made = Styles() }; return made }
    private static func icon(_ name: String, _ color: NSColor) -> NSImage {
        if let i = styles.icons[name] { return i }
        let i = NSImage(systemSymbolName: name, accessibilityDescription: nil)!
            .withSymbolConfiguration(.init(pointSize: 11, weight: .medium).applying(.init(paletteColors: [color])))!
        made.icons[name] = i
        return i
    }

    override func draw(_: NSRect) {
        let left: CGFloat = 32, right = bounds.width - 20
        if let h = heading { return h.draw(in: NSRect(x: 18, y: 9, width: right - 18, height: 16), withAttributes: Self.styles.head) }
        guard let r = row else { return }
        if r.unread {
            Theme.ink.setFill()
            if Theme.now == .winamp {
                let p = NSBezierPath()
                p.move(to: NSPoint(x: 18, y: 13))
                p.line(to: NSPoint(x: 26, y: 17.5))
                p.line(to: NSPoint(x: 18, y: 22))
                p.fill()
            } else { NSBezierPath(ovalIn: NSRect(x: 18, y: 14, width: 7, height: 7)).fill() }
        }
        // First line: who, how many, marks and time.
        let time = Words.short(r.date) as NSString, timeStyle = r.unread ? Self.styles.unreadTime : Self.styles.second
        let w = ceil(time.size(withAttributes: timeStyle).width)
        var end = right - w
        time.draw(at: NSPoint(x: end, y: 10), withAttributes: timeStyle)
        for (on, name, color) in [(r.flagged, "flag.fill", Theme.needsText), (r.files, "paperclip", Theme.ink3)] where on {
            let i = Self.icon(name, color)
            end -= i.size.width + 5
            i.draw(in: NSRect(origin: NSPoint(x: end, y: 11), size: i.size), from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        }
        if r.count > 1 {
            let n = "\(r.count)" as NSString, size = n.size(withAttributes: Self.styles.third)
            end -= size.width + 8
            n.draw(at: NSPoint(x: end, y: 10), withAttributes: Self.styles.third)
        }
        var y: CGFloat = 44
        if let f = found {
            f.who.draw(in: NSRect(x: left, y: 9, width: end - left - 6, height: 17))
            f.subject.draw(in: NSRect(x: left, y: 26, width: right - left, height: 17))
            f.text.draw(in: NSRect(x: left, y: y, width: right - left, height: 16))
            y += 18
            if let file = f.file {
                let i = Self.icon("paperclip", Theme.ink3)
                i.draw(in: NSRect(origin: NSPoint(x: left, y: y + 1), size: i.size), from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
                file.draw(in: NSRect(x: left + 16, y: y, width: right - left - 16, height: 16))
                y += 18
            }
        } else {
            who.draw(in: NSRect(x: left, y: 9, width: end - left - 6, height: 17), withAttributes: r.unread ? Self.styles.strong : Self.styles.plain)
            let subject = r.subject.isEmpty ? "No subject" : r.subject
            subject.draw(in: NSRect(x: left, y: 26, width: right - left, height: 17), withAttributes: r.unread ? Self.styles.strong : Self.styles.plain)
        }
        if found == nil, !compact {
            r.snippet.draw(in: NSRect(x: left, y: y, width: right - left, height: 16), withAttributes: Self.styles.second)
            y += 18
        }
        // Last line: which address received it.
        tint.dot.setFill()
        NSBezierPath(ovalIn: NSRect(x: left, y: y + 4.5, width: 7, height: 7)).fill()
        let note = r.category.map { "\(r.address)   \($0)" } ?? r.address
        note.draw(in: NSRect(x: left + 12, y: y, width: right - left - 12, height: 16), withAttributes: Self.styles.third)
    }
}
