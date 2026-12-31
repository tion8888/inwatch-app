import AppKit
import Bridge
import SwiftUI
import UniformTypeIdentifiers

/// The page a message is written in.
struct Editor: NSViewRepresentable {
    let writing: Writing
    let inline: Bool
    var focused = false
    @Binding var height: CGFloat

    func makeNSView(context: Context) -> PageView {
        let v = PageView(script: Self.script), writing = writing, focused = focused
        v.growing = inline
        v.onFiles = { writing.attach($0) }
        v.onEvent = { [weak v] kind, m in
            switch kind {
            case "typed": writing.touched()
            case "picture":
                if let s = m["data"] as? String, let d = Data(base64Encoded: s) { writing.insertPicture(d, mime: m["mime"] as? String ?? "image/png") }
            case "ready":
                fold(v)
                if focused {
                    v?.window?.makeFirstResponder(v)
                    Task { await v?.run("start()") }
                }
            default: break
            }
        }
        writing.page = v
        v.setAccessibilityLabel("Message text")
        // Only at the start: from then on the page is where the text lives.
        v.show(Pages.editing(writing.draft.html ?? Pages.empty, inline: inline, web: writing.mail.senders.flatMap { Embedded.onWeb($0.signature) })) { await writing.picture($0) }
        return v
    }
    func updateNSView(_ v: PageView, context: Context) {
        let height = $height
        v.onHeight = { h in if abs(h - height.wrappedValue) > 0.5 { height.wrappedValue = h } }
        fold(v)
    }
    private func fold(_ v: PageView?) {
        let folded = inline && writing.hasQuote && !writing.showQuote
        Task { await v?.run("document.documentElement.classList.toggle('folded', folded)", ["folded": folded]) }
    }
}

/// People as tokens, completed from the mail on this Mac.
struct PeopleField: NSViewRepresentable {
    let label: String
    @Binding var people: [Address]
    let core: Core
    /// Starts with the cursor in it.
    var first = false

    final class Field: NSTokenField {
        var first = false
        private var changing = false
        /// Only a real change moves what is around the field. AppKit also asks for this while it measures.
        override func invalidateIntrinsicContentSize() { if changing { super.invalidateIntrinsicContentSize() } }
        func changed() { changing = true; invalidateIntrinsicContentSize(); changing = false }
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            guard first, window != nil else { return }
            first = false
            // The window chooses its own first field once it is up.
            Task { try? await Task.sleep(for: .milliseconds(50)); window?.makeFirstResponder(self) }
        }
    }
    nonisolated final class Token: NSObject {
        let address: Address
        init(_ a: Address) { address = a }
        // AppKit makes the typed text into one of these each time it measures the field, and compares it with the last.
        // If they were never the same, every measurement would be a change that asks for the next one, without end.
        override func isEqual(_ o: Any?) -> Bool { (o as? Token)?.address == address }
        override var hash: Int { address.address.hashValue }
    }
    func makeCoordinator() -> Coordinator { Coordinator(self) }
    func makeNSView(context: Context) -> NSTokenField {
        let f = Field()
        f.first = first
        f.isBordered = false
        f.drawsBackground = false
        f.focusRingType = .none
        f.font = .systemFont(ofSize: 13)
        f.delegate = context.coordinator
        f.tokenizingCharacterSet = CharacterSet(charactersIn: ",;")
        f.lineBreakMode = .byWordWrapping
        f.cell?.wraps = true
        // The cell is what a screen reader meets, and it does not take the field's name by itself.
        f.setAccessibilityLabel(label)
        f.cell?.setAccessibilityLabel(label)
        return f
    }
    func updateNSView(_ f: NSTokenField, context: Context) {
        context.coordinator.parent = self
        // While someone types here, what they type is what counts.
        guard f.currentEditor() == nil else { return }
        if context.coordinator.read(f) != people { f.objectValue = people.map(Token.init); (f as? Field)?.changed() }
    }
    func sizeThatFits(_ p: ProposedViewSize, nsView f: NSTokenField, context: Context) -> CGSize? {
        guard let w = p.width, w.isFinite, w > 0 else { return nil }
        let h = f.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: w, height: 1000)).height ?? 20
        return CGSize(width: w, height: max(20, h))
    }

    final class Coordinator: NSObject, NSTokenFieldDelegate {
        var parent: PeopleField
        init(_ p: PeopleField) { parent = p }

        func read(_ f: NSTokenField) -> [Address] {
            (f.objectValue as? [Any] ?? []).flatMap { v in
                (v as? Token).map { [$0.address] } ?? (v as? String).map { readAddresses(text: $0) } ?? []
            }
        }
        private func tell(_ f: NSTokenField) {
            let now = read(f)
            if now != parent.people { parent.people = now }
            (f as? Field)?.changed()
        }
        func controlTextDidChange(_ n: Notification) {
            guard let f = n.object as? NSTokenField else { return }
            tell(f)
            suggest(for: f)
        }
        func controlTextDidEndEditing(_ n: Notification) {
            suggestions.hide()
            if let f = n.object as? NSTokenField { tell(f) }
        }

        // The field's own suggestions stop everything else in the app while they show, saving included.
        private let suggestions = Suggestions()
        private func typed(_ f: NSTokenField) -> String {
            guard let e = f.currentEditor() else { return "" }
            let before = (e.string as NSString).substring(to: e.selectedRange.location)
            return before.split(omittingEmptySubsequences: false) { "\u{FFFC},;".contains($0) }.last.map { $0.trimmingCharacters(in: .whitespaces) } ?? ""
        }
        private func suggest(for f: NSTokenField) {
            let s = typed(f), known = Set(read(f).map { $0.address.lowercased() })
            let l = s.isEmpty ? [] : ((try? parent.core.people(start: s)) ?? []).filter { !known.contains($0.address.lowercased()) || $0.address.lowercased() == s.lowercased() }
            suggestions.show(l, under: f) { [weak self, weak f] a in if let self, let f { take(a, f) } }
        }
        private func take(_ a: Address, _ f: NSTokenField) {
            suggestions.hide()
            // Everything already a token stays. What was being typed becomes this person.
            f.objectValue = (f.objectValue as? [Any] ?? []).filter { $0 is Token } + [Token(a)]
            f.currentEditor()?.selectedRange = NSRange(location: f.currentEditor()?.string.utf16.count ?? 0, length: 0)
            tell(f)
        }
        func control(_ c: NSControl, textView _: NSTextView, doCommandBy what: Selector) -> Bool {
            guard let f = c as? NSTokenField, let a = suggestions.chosen else { return false }
            switch what {
            case #selector(NSResponder.moveDown(_:)): suggestions.move(1)
            case #selector(NSResponder.moveUp(_:)): suggestions.move(-1)
            case #selector(NSResponder.insertNewline(_:)): take(a, f)
            case #selector(NSResponder.cancelOperation(_:)): suggestions.hide()
            case #selector(NSResponder.insertTab(_:)): take(a, f); return false
            default: return false
            }
            return true
        }
        func tokenField(_: NSTokenField, representedObjectForEditing s: String) -> Any? {
            readAddresses(text: s).first.map(Token.init) ?? s
        }
        func tokenField(_: NSTokenField, displayStringForRepresentedObject o: Any) -> String? { (o as? Token)?.address.short ?? o as? String }
        func tokenField(_: NSTokenField, editingStringForRepresentedObject o: Any) -> String? { (o as? Token)?.address.long ?? o as? String }
        /// Pasted lists, such as from another message, become one token for each person.
        func tokenField(_: NSTokenField, shouldAdd l: [Any], at _: Int) -> [Any] {
            l.flatMap { v in (v as? String).map { s in let a = readAddresses(text: s); return a.isEmpty ? [s] : a.map(Token.init) } ?? [v] }
        }
        func tokenField(_: NSTokenField, hasMenuForRepresentedObject o: Any) -> Bool { o is Token }
        func tokenField(_: NSTokenField, menuForRepresentedObject o: Any) -> NSMenu? {
            let m = NSMenu()
            m.addItem(withTitle: (o as? Token)?.address.address ?? "", action: nil, keyEquivalent: "")
            return m
        }
        func tokenField(_: NSTokenField, writeRepresentedObjects l: [Any], to p: NSPasteboard) -> Bool {
            p.clearContents()
            return p.setString(l.compactMap { ($0 as? Token)?.address.long ?? $0 as? String }.joined(separator: ", "), forType: .string)
        }
    }
}

/// The list of people below an address field. The cursor stays in the field.
@Observable final class Suggestions {
    fileprivate var people: [Address] = []
    fileprivate var index = 0
    @ObservationIgnored fileprivate var pick: (Address) -> Void = { _ in }
    @ObservationIgnored private var panel: NSPanel?

    var chosen: Address? { people.indices.contains(index) ? people[index] : nil }
    func move(_ by: Int) {
        index = min(max(index + by, 0), people.count - 1)
        if let c = chosen { AccessibilityNotification.Announcement(c.long).post() }
    }
    func hide() {
        people = []
        if let p = panel { p.parent?.removeChildWindow(p); p.orderOut(nil) }
    }
    func show(_ l: [Address], under f: NSView, pick: @escaping (Address) -> Void) {
        guard !l.isEmpty, let w = f.window else { return hide() }
        (people, index, self.pick) = (l, 0, pick)
        let p = panel ?? {
            let p = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
            p.isOpaque = false
            p.backgroundColor = .clear
            p.hasShadow = true
            p.contentView = NSHostingView(rootView: SuggestionList(list: self))
            panel = p
            return p
        }()
        let r = w.convertToScreen(f.convert(f.bounds, to: nil)), size = NSSize(width: min(max(r.width, 260), 440), height: CGFloat(l.count) * 40 + 10)
        p.setFrame(NSRect(x: r.minX - 6, y: r.minY - size.height - 5, width: size.width, height: size.height), display: true)
        if p.parent == nil { w.addChildWindow(p, ordered: .above) }
        AccessibilityNotification.Announcement("\(l.count) suggestions, \(l[0].long)").post()
    }
}
private struct SuggestionList: View {
    let list: Suggestions
    var body: some View {
        VStack(spacing: 0) {
            ForEach(Array(list.people.enumerated()), id: \.offset) { i, a in
                Button { list.pick(a) } label: {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(a.short).fontWeight(.medium)
                        Text(a.address).font(.system(size: 12)).foregroundStyle(Color.ink2)
                    }
                    .lineLimit(1).padding(.horizontal, 9).frame(maxWidth: .infinity, minHeight: 40, maxHeight: 40, alignment: .leading)
                    .background(i == list.index ? Color(nsColor: Theme.selection) : .clear, in: .rect(cornerRadius: 6)).contentShape(.rect)
                }
                .buttonStyle(.plain)
            }
        }
        .font(.system(size: 13)).foregroundStyle(Color.ink).padding(5)
        .background(Color(nsColor: Theme.reading), in: .rect(cornerRadius: 9)).overlay { RoundedRectangle(cornerRadius: 9).stroke(Color.line) }
    }
}

/// Everything around the text: From, people, subject, files and sending. The same in a window and under a message.
struct Composer: View {
    @Bindable var writing: Writing
    let inline: Bool
    var popOut: (() -> Void)?
    var done: () -> Void = {}
    @Environment(Mail.self) private var mail
    @State private var height: CGFloat = 120
    @State private var showCopies = false
    @State private var choosingTime = false
    @State private var asksDiscard = false
    @State private var asksFile: Moment??

    private var tint: Theme.Tint { mail.look(writing.account).tint }
    private var showsCopies: Bool { showCopies || !writing.cc.isEmpty || !writing.bcc.isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            fromRow
            row("To") {
                PeopleField(label: "To", people: $writing.to, core: mail.core, first: !inline && writing.to.isEmpty)
                if !showsCopies { Button("Cc Bcc") { showCopies = true }.buttonStyle(.plain).foregroundStyle(Color.ink2) }
            }
            if showsCopies {
                row("Cc") { PeopleField(label: "Cc", people: $writing.cc, core: mail.core) }
                row("Bcc") { PeopleField(label: "Bcc", people: $writing.bcc, core: mail.core) }
            }
            if !inline {
                row("Subject") { TextField("Subject", text: $writing.subject, prompt: Text("")).textFieldStyle(.plain).accessibilityLabel("Subject").font(.system(size: 13, weight: .semibold)) }
            }
            if !writing.attached.isEmpty { fileRow }
            if !inline { formatBar }
            if let p = writing.problem {
                Label(p, systemImage: "exclamationmark.triangle").font(.system(size: 13)).foregroundStyle(Color.needsText)
                    .padding(.horizontal, 14).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs)
            }
            Editor(writing: writing, inline: inline, focused: inline || !writing.to.isEmpty, height: $height)
                .frame(height: inline ? max(120, height) : nil)
                .frame(maxWidth: .infinity, maxHeight: inline ? nil : .infinity)
            if inline && writing.hasQuote {
                Button(writing.showQuote ? "Hide quoted text" : "Show quoted text", systemImage: "ellipsis") { writing.showQuote.toggle() }
                    .buttonStyle(.plain).foregroundStyle(Color.ink2).font(.system(size: 12)).padding(.horizontal, 14).padding(.bottom, 8)
            }
            Divider()
            bottom
        }
        .confirmationDialog("Send without a file?", isPresented: Binding { asksFile != nil } set: { if !$0 { asksFile = nil } }, presenting: asksFile) { at in
            Button("Send Without a File") { send(at: at, sure: true) }
        } message: { _ in Text("Your message mentions an attachment, but nothing is attached.") }
        .sheet(isPresented: $writing.offersTimes) { AvailabilityPicker(writing: writing) }
        .confirmationDialog("Delete this draft?", isPresented: $asksDiscard) {
            Button("Delete Draft", role: .destructive) { writing.discard(); done() }
        } message: { Text("What you wrote is removed from this Mac.") }
    }

    private func row(_ label: String, align: VerticalAlignment = .firstTextBaseline, @ViewBuilder _ content: () -> some View) -> some View {
        VStack(spacing: 0) {
            HStack(alignment: align, spacing: 10) {
                Text(label).foregroundStyle(Color.ink2).frame(width: inline ? 34 : 54, alignment: .leading)
                content()
            }
            .font(.system(size: 13)).padding(.horizontal, inline ? 14 : 20).padding(.vertical, 8)
            Divider()
        }
    }
    private var fromRow: some View {
        HStack(spacing: 10) {
            Text("From").frame(width: inline ? 34 : 54, alignment: .leading)
            Menu {
                ForEach(mail.senders, id: \.self) { s in
                    Button { writing.setFrom(s) } label: { Text("\(s.address)  \(mail.look(s.account).name)") }
                }
            } label: {
                HStack(spacing: 8) {
                    Text(writing.draft.from.address).fontWeight(.bold)
                    if writing.draft.inReplyTo == nil, !writing.hasQuote, let d = mail.newFrom, d.address == writing.draft.from.address { Text("Your address for new messages") }
                    Spacer()
                    Image(systemName: "chevron.down").font(.system(size: 11, weight: .semibold))
                }
                .contentShape(.rect)
            }
            .menuStyle(.button).buttonStyle(.plain)
            .accessibilityLabel("From \(writing.draft.from.address), \(mail.look(writing.account).name)")
        }
        .font(.system(size: 13)).foregroundStyle(Color(nsColor: tint.text))
        .padding(.horizontal, inline ? 14 : 20).padding(.vertical, 10)
        .background(Color(nsColor: tint.fill))
    }
    private var fileRow: some View {
        row("Files", align: .center) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack {
                    ForEach(writing.attached, id: \.id) { f in
                        HStack(spacing: 6) {
                            Image(systemName: "doc.text")
                            Text(f.name).fontWeight(.medium)
                            Text(Words.size(f.size)).foregroundStyle(Color.ink2)
                            Button("Remove \(f.name)", systemImage: "xmark") { writing.remove(f) }.labelStyle(.iconOnly).buttonStyle(.plain)
                        }
                        .padding(.horizontal, 10).padding(.vertical, 5).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 7))
                    }
                }
            }
        }
    }
    private var formatBar: some View {
        VStack(spacing: 0) {
            HStack(spacing: 4) {
                FormatBar(page: { writing.page }, changed: { writing.touched() })
                Spacer()
            }
            .padding(.horizontal, 14).padding(.vertical, 5)
            Divider()
        }
    }

    private var bottom: some View {
        HStack(spacing: 10) {
            HStack(spacing: 1) {
                Button { send() } label: { Label("Send", systemImage: "paperplane").frame(height: 16) }
                    .buttonStyle(MainButton()).keyboardShortcut(.return, modifiers: .command).help("Send (⌘Return)")
                Button { choosingTime = true } label: { Image(systemName: "chevron.down").accessibilityLabel("Send later").frame(height: 16) }
                    .buttonStyle(MainButton()).help("Send later")
                    .popover(isPresented: $choosingTime, arrowEdge: .top) { LaterPicker { at in choosingTime = false; send(at: at) } }
            }
            .fixedSize().disabled(writing.sending)
            Button("Attach", systemImage: "paperclip") { chooseFiles() }.help("Attach files")
            Button("Availability", systemImage: "calendar.badge.clock") { writing.offersTimes = true }.help("Offer times from your calendar")
            Text(writing.adding ? "Adding files…" : writing.saved ? "Draft saved on this Mac" : "Saving…").font(.system(size: 12)).foregroundStyle(Color.ink2).lineLimit(1)
            Spacer()
            if let popOut { Button("Open in Window", systemImage: "arrow.up.forward.app") { popOut() }.labelStyle(.iconOnly).help("Open in a window") }
            Button("Delete Draft", systemImage: "trash") { asksDiscard = true }.labelStyle(.iconOnly).help("Delete draft")
        }
        .controlSize(.large)
        .padding(.horizontal, inline ? 12 : 20).padding(.vertical, 10)
    }
    private func send(at: Moment? = nil, sure: Bool = false) {
        Task {
            if !sure, await writing.forgotFile() { asksFile = .some(at); return }
            if await writing.send(at: at) { done() }
        }
    }
    private func chooseFiles() {
        let p = NSOpenPanel()
        p.allowsMultipleSelection = true
        p.prompt = "Attach"
        if p.runModal() == .OK { writing.attach(p.urls) }
    }
}

/// Times to send at. The Mac's own time zone is named, because "8:00" alone is not enough when traveling.
struct LaterPicker: View {
    let choose: (Moment) -> Void
    @State private var custom = false
    @State private var date = Date.now.addingTimeInterval(3600)
    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Send later, \(TimeZone.autoupdatingCurrent.localizedName(for: .generic, locale: .autoupdatingCurrent) ?? "this Mac's time")")
                .font(.system(size: 12, weight: .semibold)).foregroundStyle(Color.ink2)
            ForEach(Later.suggestions(), id: \.0) { s in
                Button { choose(Moment(s.1)) } label: {
                    HStack { Text(s.0); Spacer(); Text(Words.planned(s.1)).foregroundStyle(Color.ink2) }.contentShape(.rect)
                }
                .buttonStyle(.plain)
            }
            if custom {
                HStack {
                    DatePicker("Time", selection: $date, in: Date.now...).labelsHidden()
                    Button("Send Then") { choose(Moment(date)) }.disabled(date < .now)
                }
            } else {
                Button("Choose a date and time", systemImage: "calendar") { custom = true }.buttonStyle(.plain)
            }
            Divider()
            Text("This Mac sends it, so InWatch must be open then. If it isn't, the message goes out when you next open it.")
                .font(.system(size: 12)).foregroundStyle(Color.ink2).fixedSize(horizontal: false, vertical: true)
        }
        .font(.system(size: 13)).padding(16).frame(width: 310)
    }
}

/// A message in a window of its own.
struct WritingWindow: View {
    let id: Int64?
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var writing: Writing?

    var body: some View {
        Group {
            if let writing {
                Composer(writing: writing, inline: false, done: close)
                    .navigationTitle(writing.subject.isEmpty ? "New message" : writing.subject)
            } else {
                ContentUnavailableView("This message is no longer a draft", systemImage: "envelope")
            }
        }
        .frame(minWidth: 560, minHeight: 460).background(Color(nsColor: Theme.reading))
        .onAppear {
            guard let id else { return }
            writing = mail.writing(id)
            mail.inWindows.insert(id)
        }
        // Sent, thrown away, or its account was removed.
        .onChange(of: writing.map { mail.writings[$0.id] === $0 }) { if $1 == false { close() } }
        .onDisappear { if let writing { Task { await writing.close() } } }
    }
    /// A window does not close while a question, such as about deleting the draft, is still on it.
    private func close() {
        let window = writing?.page?.window
        Task {
            for _ in 0..<60 where window?.attachedSheet != nil { try? await Task.sleep(for: .milliseconds(50)) }
            dismiss()
        }
    }
}
