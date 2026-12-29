import Bridge
import QuickLook
import SwiftUI

/// A conversation, its newest message open.
struct MessageScreen: View {
    @Environment(Mail.self) private var mail
    /// Stays on screen while the way back to the list is shown.
    @State private var last: Opened?
    @State private var snoozing = false
    @State private var moving = false

    var body: some View {
        let o = mail.opened ?? last
        ScrollView {
            if let o {
                VStack(alignment: .leading, spacing: 0) {
                    Subject(text: o.messages.last!.subject.isEmpty ? "No subject" : o.messages.last!.subject)
                        .textSelection(.enabled).padding(.bottom, 8).accessibilityAddTraits(.isHeader)
                    ForEach(o.messages, id: \.id) { m in
                        if o.expanded.contains(m.id) { MessageView(message: m, opened: o) } else { folded(m) }
                        Divider()
                    }
                    drafts
                }
                .padding(.horizontal, 16).padding(.vertical, 8)
                .id(o.key)
            }
        }
        .foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
        .safeAreaInset(edge: .bottom, spacing: 0) { VStack(spacing: 0) { NoticeBar(); AloudBar() } }
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { actions }
        .onChange(of: mail.opened, initial: true) { _, new in if let new { last = new } }
        .sheet(isPresented: $snoozing) { SnoozeSheet { mail.snooze(until: $0) } }
        .sheet(isPresented: $moving) { MoveSheet(places: mail.moveTargets) { mail.move(to: $0) } }
    }
    private func folded(_ m: Message) -> some View {
        Button { mail.toggle(m.id) } label: {
            VStack(alignment: .leading, spacing: 2) {
                HStack {
                    Text(m.from.short).fontWeight(.semibold)
                    Spacer()
                    if !m.attachments.isEmpty { Image(systemName: "paperclip").foregroundStyle(Color.ink3) }
                    Text(Words.short(m.date)).font(.footnote).foregroundStyle(Color.ink2)
                }
                Text(m.snippet).foregroundStyle(Color.ink2)
            }
            .font(.subheadline).lineLimit(1).padding(.vertical, 12).contentShape(.rect)
        }
        .buttonStyle(.plain).accessibilityHint("Opens this message")
    }
    /// Answers begun earlier and not sent.
    private var drafts: some View {
        ForEach(mail.answers, id: \.id) { d in
            Button { mail.showWindow(d.id) } label: {
                Label("Continue your answer from \(d.draft.from.address)", systemImage: "square.and.pencil").font(.subheadline.weight(.medium)).padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading).overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.line) }.contentShape(.rect)
            }
            .buttonStyle(.plain).padding(.vertical, 12)
        }
    }
    @ToolbarContentBuilder private var actions: some ToolbarContent {
        ToolbarItemGroup(placement: .topBarTrailing) {
            Button(mail.flagged ? "Remove Flag" : "Flag", systemImage: mail.flagged ? "flag.fill" : "flag") { mail.flag() }
            Menu("More", systemImage: "ellipsis") {
                if !mail.putAway || mail.spot == .snoozed { Button(mail.spot == .snoozed ? "Change Time…" : "Snooze…", systemImage: "clock") { snoozing = true } }
                Button("Move to Folder…", systemImage: "folder") { moving = true }.disabled(mail.moveTargets.isEmpty)
                Button("New Rule…", systemImage: "line.3.horizontal.decrease.circle") { mail.newRule() }
                if mail.spot.label != "SPAM" { Button("Move to Spam", systemImage: "xmark.bin") { mail.junk() } }
            }
        }
        ToolbarItem(placement: .bottomBar) {
            Button(mail.putAway ? "Move to Inbox" : "Archive", systemImage: mail.putAway ? "tray" : "archivebox") { mail.archive() }
        }
        ToolbarItem(placement: .bottomBar) { Button("Delete", systemImage: "trash") { mail.trash() }.disabled(mail.spot.label == "TRASH") }
        ToolbarSpacer(.flexible, placement: .bottomBar)
        ToolbarItem(placement: .bottomBar) {
            // A toolbar shows only the picture of a label, and this button should say what it does.
            // Short and not growing with the text size, or the bar hides it and the answer button behind a menu.
            Button { mail.mark(unread: true) } label: {
                HStack(spacing: 6) { Image(systemName: "envelope.badge"); Text("Unread").font(.subheadline.weight(.medium)) }.padding(.horizontal, 4)
            }
            .dynamicTypeSize(...DynamicTypeSize.large).accessibilityLabel("Mark as Unread")
        }
        ToolbarSpacer(.flexible, placement: .bottomBar)
        ToolbarItem(placement: .bottomBar) {
            Menu("Answer", systemImage: "arrowshape.turn.up.left") {
                Button("Reply", systemImage: "arrowshape.turn.up.left") { mail.answer(.sender) }
                Button("Reply All", systemImage: "arrowshape.turn.up.left.2") { mail.answer(.all) }
                Button("Forward", systemImage: "arrowshape.turn.up.right") { mail.answer(.forward) }
            }
        }
    }
}

struct MessageView: View {
    let message: Message
    let opened: Opened
    @Environment(Mail.self) private var mail
    /// The page of a message is made for one text size.
    @Environment(\.dynamicTypeSize) private var size
    @State private var height: CGFloat = 60
    @State private var details = false
    private var tint: Theme.Tint { mail.look(message.account).tint }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            header
            if let p = opened.proposals[message.id] { ProposalCard(proposal: p) }
            content
            if !files.isEmpty { FlowRow { ForEach(files, id: \.id) { AttachmentChip(attachment: $0, account: message.account) } } }
        }
        .padding(.vertical, 12)
    }
    /// Pictures that stand in the text are not listed again.
    private var files: [Attachment] {
        let html = opened.bodies[message.id]?.html ?? ""
        return message.attachments.filter { a in
            guard let c = a.contentId?.trimmingCharacters(in: CharacterSet(charactersIn: "<>")), !c.isEmpty else { return true }
            return !html.contains("cid:\(c)")
        }
    }
    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline) {
                Text(message.from.short).font(.subheadline.weight(.semibold))
                Spacer()
                Text(Words.short(message.date)).font(.footnote).foregroundStyle(Color.ink2)
            }
            .lineLimit(1).contentShape(.rect)
            .onTapGesture { if opened.messages.count > 1 { mail.toggle(message.id) } }
            // A name can say anything. The address tells who wrote it.
            if !message.from.name.isEmpty { Text(message.from.address).font(.footnote).foregroundStyle(Color.ink2).lineLimit(1).truncationMode(.middle).textSelection(.enabled) }
            HStack {
                address
                Spacer(minLength: 0)
                if opened.bodies[message.id] != nil { AloudButton(message: message.id) }
            }
            if details {
                Text("From \(message.from.long)\nTo \(message.to.map(\.long).joined(separator: "\n"))\n\(Words.full(message.date))").font(.footnote).foregroundStyle(Color.ink2).textSelection(.enabled)
            }
        }
    }
    /// Which address received it, always.
    private var address: some View {
        Button { details.toggle() } label: {
            HStack(spacing: 6) {
                Text(message.labels.contains("SENT") ? "From" : "To").foregroundStyle(Color.ink2)
                HStack(spacing: 6) { Dot(tint: tint, size: 7); Text(message.address).fontWeight(.medium).truncationMode(.middle) }
                    .foregroundStyle(Color(nsColor: tint.text)).padding(.horizontal, 8).padding(.vertical, 3).background(Color(nsColor: tint.fill), in: .capsule)
                let others = message.to.count { $0.address.caseInsensitiveCompare(message.address) != .orderedSame }
                if others > 0 { Text("+\(others)").foregroundStyle(Color.ink2) }
                Image(systemName: details ? "chevron.up" : "chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(Color.ink3)
            }
            .font(.footnote).lineLimit(1).contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(message.labels.contains("SENT") ? "From" : "To") \(message.address)").accessibilityHint("Shows everyone and the full date")
    }
    @ViewBuilder private var content: some View {
        if let b = opened.bodies[message.id] {
            let shown = opened.pictures.contains(message.id), _ = size
            if b.remotePictures && !shown {
                HStack {
                    Text("Pictures from the internet are not loaded, because they can tell the sender that you opened this.").foregroundStyle(Color.ink2)
                    Spacer()
                    Button("Show") { mail.showPictures(message.id) }.buttonStyle(.bordered)
                }
                .font(.footnote).padding(10).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 10))
            }
            let core = mail.core, all = [message]
            TextPage(message: message.id, page: Pages.reading(b, pictures: shown), name: "Message from \(message.from.short)", height: $height) { await Pages.picture($0, in: all, core: core) }
                .frame(height: height)
        } else if let e = message.error {
            Label("InWatch could not download this message yet and will try again. \(e)", systemImage: "exclamationmark.triangle")
                .font(.footnote).foregroundStyle(Color.needsText).padding(10).background(Color.needs, in: .rect(cornerRadius: 10))
        } else {
            Arriving(message: message.id)
        }
    }
}

/// In place of a text that is not on this phone yet.
private struct Arriving: View {
    let message: Int64
    @Environment(Mail.self) private var mail
    @State private var place = TextPlace.coming
    var body: some View {
        Group {
            switch place {
            case .noConnection(let why): Label("This message is not on this iPhone. It comes as soon as there is a connection.\(OutboxState.needsSignIn(why) ? " \(why)" : "")", systemImage: "wifi.slash").foregroundStyle(Color.ink2)
            case .failed(let why):
                VStack(alignment: .leading, spacing: 8) {
                    Label("This message could not be downloaded. \(why)", systemImage: "exclamationmark.triangle")
                    Button("Try Again") { mail.attempt { try mail.core.tryAgain(message: message) } }.buttonStyle(.bordered)
                }
                .foregroundStyle(Color.needsText).padding(10).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 10))
            default: HStack(spacing: 8) { ProgressView(); Text("Downloading this message").foregroundStyle(Color.ink2) }
            }
        }
        .font(.footnote)
        .task {
            while !Task.isCancelled {
                let core = mail.core, id = message
                if let p = try? await away({ try core.textPlace(message: id) }), p != place { place = p }
                // Someone waits for it, so it shows as soon as it is there.
                mail.hurry()
                try? await Task.sleep(for: .milliseconds(400))
            }
        }
    }
}

/// The text of a message, as tall as it is long. The screen around it scrolls.
struct TextPage: UIViewRepresentable {
    /// The message, if it can be read aloud.
    var message: Int64?
    let page: String
    let name: String
    @Binding var height: CGFloat
    let picture: (String) async -> (Data, String)?

    func makeUIView(context: Context) -> PageView {
        let v = PagePool.take()
        v.scrollView.isScrollEnabled = false
        return v
    }
    static func dismantleUIView(_ v: PageView, coordinator: ()) { PagePool.give(v) }
    func updateUIView(_ v: PageView, context: Context) {
        let height = $height
        v.onHeight = { h in if h > 0, abs(h - height.wrappedValue) > 0.5 { height.wrappedValue = h } }
        v.show(page, pictures: picture)
        if let message { Aloud.shared.shows(message, on: v) }
        v.accessibilityLabel = name
    }
}

/// A file that came with a message.
struct AttachmentChip: View {
    let attachment: Attachment
    let account: Int64
    @Environment(Mail.self) private var mail
    @State private var busy = false
    @State private var shown: URL?

    var body: some View {
        Button(action: open) {
            HStack(spacing: 8) {
                if busy { ProgressView() } else { Image(systemName: "doc.text") }
                Text(attachment.name.isEmpty ? "Attachment" : attachment.name).fontWeight(.medium).lineLimit(1).truncationMode(.middle).frame(maxWidth: 200)
                // Gets its room first, because the name may take more than it needs.
                Text(Words.size(attachment.size)).foregroundStyle(Color.ink2).lineLimit(1).fixedSize()
            }
            .font(.subheadline).padding(.horizontal, 12).frame(minHeight: 44)
            .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.line) }.contentShape(.rect)
        }
        .buttonStyle(.plain).disabled(busy).quickLookPreview($shown)
    }
    private func open() {
        busy = true
        Task {
            defer { busy = false }
            do { shown = try await attachment.file(account: account, core: mail.core) } catch { mail.problem = error.words }
        }
    }
}
