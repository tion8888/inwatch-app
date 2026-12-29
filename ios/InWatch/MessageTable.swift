import Bridge
import SwiftUI
import UIKit

/// The message list. A table of the system, because it must scroll 300,000 conversations without a hitch.
struct MessageTable: UIViewRepresentable {
    let mail: Mail
    /// While something is chosen here, a tap adds a row to it or takes it away.
    @Binding var picked: Set<Int64>?
    let snooze: (Int64) -> Void
    let move: (Int64) -> Void
    @Environment(\.dynamicTypeSize) private var size
    var theme = Theme.now

    func makeCoordinator() -> Coordinator { Coordinator(mail) }
    func makeUIView(context: Context) -> UITableView {
        let t = UITableView(frame: .zero, style: .plain), c = context.coordinator
        t.register(UITableViewCell.self, forCellReuseIdentifier: "row")
        t.backgroundColor = Theme.reading
        t.separatorColor = Theme.line
        t.separatorInset = UIEdgeInsets(top: 0, left: 32, bottom: 0, right: 0)
        t.keyboardDismissMode = .onDrag
        t.allowsMultipleSelectionDuringEditing = true
        t.tintColor = Theme.tick
        t.dataSource = c
        t.delegate = c
        t.accessibilityIdentifier = "messages"
        let pull = UIRefreshControl()
        pull.addAction(UIAction { [weak pull] _ in
            c.mail.core.checkNow()
            Task { try? await Task.sleep(for: .seconds(1)); pull?.endRefreshing() }
        }, for: .valueChanged)
        t.refreshControl = pull
        c.table = t
        return t
    }
    func updateUIView(_ t: UITableView, context: Context) {
        let c = context.coordinator
        (t.backgroundColor, t.separatorColor, t.tintColor) = (Theme.reading, Theme.line, Theme.tick)
        (c.snooze, c.move) = (snooze, move)
        c.pick = { picked = $0 }
        c.picked = picked ?? []
        c.update(.init(listed: mail.listed, fresh: mail.fresh, spot: mail.spot, size: size, picking: picked != nil, theme: theme))
    }

    final class Coordinator: NSObject, UITableViewDataSource, UITableViewDelegate {
        struct State: Equatable { var listed = -1, fresh = -1, spot = Spot.outbox, size = DynamicTypeSize.large, picking = false, theme = Theme.light }
        let mail: Mail
        weak var table: UITableView?
        var snooze: (Int64) -> Void = { _ in }, move: (Int64) -> Void = { _ in }
        var pick: (Set<Int64>) -> Void = { _ in }, picked: Set<Int64> = []
        private var listing = Listing()
        private var rows: [Int64: Row] = [:]
        private var seen = State()
        private var next: State?
        /// A row is pulled aside, or a finger is on the list. New rows would take it away from under the finger.
        private var aside = false
        private var height: CGFloat = 90
        private var trying: Task<Void, Never>?
        init(_ m: Mail) { mail = m }

        func update(_ s: State) {
            guard s != seen, let t = table else { next = nil; return }
            guard s.spot != seen.spot || !(aside || t.isTracking) else {
                next = s
                trying = trying ?? Task { [weak self] in
                    while let self, self.next != nil {
                        try? await Task.sleep(for: .milliseconds(200))
                        if let n = self.next, !self.aside, self.table?.isTracking != true { self.next = nil; self.update(n) }
                    }
                    self?.trying = nil
                }
                return
            }
            next = nil
            defer { showPicked() }
            if s.picking != seen.picking {
                seen.picking = s.picking
                t.setEditing(s.picking, animated: true)
                for p in t.indexPathsForVisibleRows ?? [] { t.cellForRow(at: p).map { fill($0, p) } }
                if s == seen { return }
            }
            rows = [:]
            if s.size != seen.size || seen.listed < 0 { height = MessageRow.height(t.traitCollection) }
            if s.listed == seen.listed, s.size == seen.size {
                for p in t.indexPathsForVisibleRows ?? [] { t.cellForRow(at: p).map { fill($0, p) } }
                seen = s
                return
            }
            // Keep what the person looks at in place when mail arrives above it.
            var anchor: (key: Int64, below: CGFloat)?
            let top = t.contentOffset.y + t.adjustedContentInset.top
            if s.spot == seen.spot, top > 10, let p = t.indexPathsForVisibleRows?.first(where: { t.rectForRow(at: $0).maxY > top }) {
                anchor = (entry(p).conversation, t.rectForRow(at: p).minY - t.contentOffset.y)
            }
            let other = s.spot != seen.spot
            seen = s
            listing = mail.listing
            t.reloadData()
            if let a = anchor, let i = listing.index(of: a.key) {
                t.layoutIfNeeded()
                let y = t.rectForRow(at: path(i)).minY - a.below
                t.contentOffset.y = max(-t.adjustedContentInset.top, min(y, t.contentSize.height + t.adjustedContentInset.bottom - t.bounds.height))
            } else if other { t.contentOffset.y = -t.adjustedContentInset.top }
        }

        /// New rows forget what was chosen.
        private func showPicked() {
            guard let t = table, seen.picking else { return }
            let now = Set(t.indexPathsForSelectedRows ?? [])
            for k in picked { if let p = listing.index(of: k).map(path), !now.contains(p) { t.selectRow(at: p, animated: false, scrollPosition: .none) } }
        }
        private func entry(_ p: IndexPath) -> Entry { listing.entries[listing.sections[p.section].start + p.row] }
        private func path(_ i: Int) -> IndexPath {
            let s = listing.sections.lastIndex { $0.start <= i } ?? 0
            return IndexPath(row: i - listing.sections[s].start, section: s)
        }
        func numberOfSections(in _: UITableView) -> Int { listing.sections.count }
        func tableView(_: UITableView, numberOfRowsInSection s: Int) -> Int {
            (s + 1 < listing.sections.count ? listing.sections[s + 1].start : listing.entries.count) - listing.sections[s].start
        }
        func tableView(_: UITableView, titleForHeaderInSection s: Int) -> String? { listing.sections[s].title }
        func tableView(_: UITableView, heightForRowAt _: IndexPath) -> CGFloat { height }
        func tableView(_ t: UITableView, cellForRowAt p: IndexPath) -> UITableViewCell {
            let c = t.dequeueReusableCell(withIdentifier: "row", for: p)
            fill(c, p)
            return c
        }
        private func fill(_ c: UITableViewCell, _ p: IndexPath) {
            let e = entry(p), i = listing.sections[p.section].start + p.row
            if rows[e.message] == nil { load(around: i) }
            if mail.spot == .search, i > listing.entries.count - 15 { mail.searching.more() }
            c.backgroundColor = Theme.reading
            guard var r = rows[e.message] else { c.contentConfiguration = nil; return }
            if mail.spot == .snoozed { r.date = e.date }
            let hit = mail.spot == .search ? mail.searching.hits[e.message] : nil
            c.contentConfiguration = UIHostingConfiguration { MessageRow(row: r, look: mail.look(r.account), outgoing: mail.spot.label == "SENT", hit: hit, picked: picked.contains(e.conversation)) }.margins(.all, 0)
        }
        private func load(around i: Int) {
            if rows.count > 3000 { rows = [:] }
            let part = listing.entries[max(0, i - 25)..<min(listing.entries.count, i + 35)].map(\.message).filter { rows[$0] == nil }
            for r in (try? mail.core.rows(messages: part, label: mail.spot.label)) ?? [] { rows[r.message] = r }
        }

        func tableView(_ t: UITableView, didSelectRowAt p: IndexPath) {
            if seen.picking { return choose(p, true) }
            t.deselectRow(at: p, animated: true)
            mail.close()
            mail.select([entry(p).conversation])
        }
        func tableView(_: UITableView, didDeselectRowAt p: IndexPath) { if seen.picking { choose(p, false) } }
        private func choose(_ p: IndexPath, _ on: Bool) {
            if on { picked.insert(entry(p).conversation) } else { picked.remove(entry(p).conversation) }
            table?.cellForRow(at: p).map { fill($0, p) }
            pick(picked)
        }
        /// Two fingers down the list choose the rows they touch, as in other apps.
        func tableView(_: UITableView, shouldBeginMultipleSelectionInteractionAt _: IndexPath) -> Bool { true }
        func tableView(_: UITableView, didBeginMultipleSelectionInteractionAt _: IndexPath) {
            guard !seen.picking else { return }
            seen.picking = true
            pick(picked)
        }
        func tableView(_: UITableView, willBeginEditingRowAt _: IndexPath) { aside = true }
        func tableView(_: UITableView, didEndEditingRowAt _: IndexPath?) { aside = false }

        private func act(_ key: Int64, _ run: @escaping (Mail) -> Void) { mail.swipe([key]) { run(mail) } }
        private func swipe(_ title: String, _ icon: String, _ color: UIColor, _ run: @escaping () -> Void) -> UIContextualAction {
            let a = UIContextualAction(style: .normal, title: title) { [weak self] _, _, done in
                self?.aside = false
                done(true)
                run()
            }
            a.image = UIImage(systemName: icon)
            a.backgroundColor = color
            return a
        }
        func tableView(_: UITableView, trailingSwipeActionsConfigurationForRowAt p: IndexPath) -> UISwipeActionsConfiguration? {
            let key = entry(p).conversation, away = mail.putAway
            var l = [swipe(away ? "Inbox" : "Archive", away ? "tray" : "archivebox", Theme.tints[2].dot) { [self] in act(key) { $0.archive() } }]
            if mail.spot.label != "TRASH" { l.append(swipe("Delete", "trash", Theme.tints[3].dot) { [self] in act(key) { $0.trash() } }) }
            if !away || mail.spot == .snoozed { l.append(swipe(away ? "Time" : "Snooze", "clock", Theme.tints[5].dot) { [self] in snooze(key) }) }
            return UISwipeActionsConfiguration(actions: l)
        }
        func tableView(_: UITableView, leadingSwipeActionsConfigurationForRowAt p: IndexPath) -> UISwipeActionsConfiguration? {
            let e = entry(p), key = e.conversation, r = rows[e.message]
            let unread = r?.unread == true, flagged = r?.flagged == true
            return UISwipeActionsConfiguration(actions: [
                swipe(unread ? "Read" : "Unread", unread ? "envelope.open" : "envelope.badge", Theme.tints[1].dot) { [self] in act(key) { $0.mark(unread: !unread) } },
                swipe(flagged ? "Remove Flag" : "Flag", flagged ? "flag.slash" : "flag", Theme.tints[0].dot) { [self] in act(key) { $0.flagChosen(!flagged) } },
            ])
        }
        func tableView(_: UITableView, contextMenuConfigurationForRowAt p: IndexPath, point _: CGPoint) -> UIContextMenuConfiguration? {
            if seen.picking { return nil }
            let e = entry(p), key = e.conversation, r = rows[e.message], away = mail.putAway, spot = mail.spot
            func item(_ title: String, _ icon: String, _ run: @escaping () -> Void) -> UIAction { UIAction(title: title, image: UIImage(systemName: icon)) { _ in run() } }
            return UIContextMenuConfiguration(actionProvider: { [self] _ in
                var l = [item(away ? "Move to Inbox" : "Archive", away ? "tray" : "archivebox") { self.act(key) { $0.archive() } }]
                if !away || spot == .snoozed { l.append(item(away ? "Change Time…" : "Snooze…", "clock") { self.snooze(key) }) }
                l.append(item("Move to Folder…", "folder") { self.move(key) })
                l.append(r?.unread == true ? item("Mark as Read", "envelope.open") { self.act(key) { $0.mark(unread: false) } } : item("Mark as Unread", "envelope.badge") { self.act(key) { $0.mark(unread: true) } })
                let flagged = r?.flagged == true
                l.append(item(flagged ? "Remove Flag" : "Flag", flagged ? "flag.slash" : "flag") { self.act(key) { $0.flagChosen(!flagged) } })
                if spot.label != "SPAM" { l.append(item("Move to Spam", "xmark.bin") { self.act(key) { $0.junk() } }) }
                if spot.label != "TRASH" { l.append(item("Delete", "trash") { self.act(key) { $0.trash() } }) }
                l.append(item("Select", "checkmark.circle") { self.pick([key]) })
                return UIMenu(children: l)
            })
        }
    }
}

/// One line of the list. Every row is as tall as the next, so that a list of any length knows where each one is.
struct MessageRow: View {
    let row: Row
    let look: Look
    let outgoing: Bool
    let hit: SearchHit?
    var picked = false

    static func height(_ t: UITraitCollection) -> CGFloat {
        func line(_ s: UIFont.TextStyle) -> CGFloat { UIFont.preferredFont(forTextStyle: s, compatibleWith: t).lineHeight.rounded(.up) }
        return 20 + 9 + 2 * line(.subheadline) + 2 * line(.footnote)
    }
    var body: some View {
        HStack(alignment: .top, spacing: 0) {
            Group { if Theme.now == .winamp { Image(systemName: "play.fill").resizable() } else { Circle() } }
                .foregroundStyle(row.unread ? Color.ink : .clear).frame(width: 8, height: 8).padding(.top, 6).frame(width: 32)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(who).fontWeight(row.unread ? .semibold : .regular)
                    Spacer(minLength: 4)
                    if row.count > 1 { Text("\(row.count)").foregroundStyle(Color.ink3).font(.footnote) }
                    if row.files { Image(systemName: "paperclip").foregroundStyle(Color.ink3).font(.footnote) }
                    if row.flagged { Image(systemName: "flag.fill").foregroundStyle(Color.needsText).font(.footnote) }
                    Text(Words.short(row.date)).font(.footnote).foregroundStyle(row.unread ? Color.ink : Color.ink2).layoutPriority(1)
                }
                Text(row.subject.isEmpty ? "No subject" : row.subject).fontWeight(row.unread ? .semibold : .regular)
                excerpt.font(.footnote).foregroundStyle(Color.ink2)
                HStack(spacing: 6) {
                    Dot(tint: look.tint, size: 7)
                    Text(row.category.map { "\(row.address)   \($0)" } ?? row.address).truncationMode(.middle)
                }
                .font(.footnote).foregroundStyle(Color.ink3)
            }
        }
        .font(.subheadline).foregroundStyle(Color.ink).lineLimit(1).padding(.trailing, 16)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .ignore).accessibilityLabel(spoken).accessibilityAddTraits(picked ? [.isButton, .isSelected] : .isButton)
    }
    private var who: String { outgoing || row.own ? "To \(row.to.isEmpty ? "nobody" : row.to.short)" : row.from.short }
    private var excerpt: Text {
        guard let h = hit, !h.excerpt.isEmpty else { return Text(row.snippet) }
        var out = AttributedString(h.fileName.map { "In \($0)\(h.filePage.map { ", page \($0)" } ?? ""): " } ?? "")
        for p in h.excerpt {
            // A line break would hide the rest of the line.
            var s = AttributedString(p.text.replacing(#/\s+/#, with: " "))
            if p.hit { s.backgroundColor = Color(nsColor: Theme.mark); s.foregroundColor = Color(nsColor: Theme.markText) }
            out += s
        }
        return Text(out)
    }
    private var spoken: String {
        let marks = [row.unread ? "unread" : nil, row.flagged ? "flagged" : nil, row.files ? "has attachment" : nil].compactMap { $0 }
        return ([who, row.subject, Words.short(row.date), "to \(row.address)"] + marks).joined(separator: ", ")
    }
}
