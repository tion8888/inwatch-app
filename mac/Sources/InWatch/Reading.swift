import AppKit
import Bridge
import QuickLookUI
import SwiftUI

/// The reading pane: a conversation, its newest message open, and the answer below it.
struct ReadingPane: View {
    let opened: Opened
    @Environment(Mail.self) private var mail
    @State private var finder = Finder()

    var body: some View {
        ScrollViewReader { scroll in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    Subject(text: opened.messages.last!.subject.isEmpty ? "No subject" : opened.messages.last!.subject)
                        .textSelection(.enabled).padding(.bottom, 14)
                    ForEach(opened.messages, id: \.id) { m in
                        if opened.expanded.contains(m.id) { MessageView(message: m, opened: opened) } else { FoldedMessage(message: m) }
                        Divider()
                    }
                    answer(scroll)
                    Color.clear.frame(height: 16).id("end")
                }
                .padding(.horizontal, 32).padding(.top, 22)
            }
            .id(opened.key)
            // Paper behind the toolbar. The soft edge lets the text show between the buttons, and the hard one is whiter than the paper of the other themes.
            .scrollEdgeEffectHidden(true, for: .top)
            .safeAreaInset(edge: .top, spacing: 0) {
                VStack(spacing: 0) { AloudBar() }.frame(maxWidth: .infinity).background(Color(nsColor: Theme.reading), ignoresSafeAreaEdges: .top)
            }
        }
        .background(Color(nsColor: Theme.reading))
        .safeAreaInset(edge: .top, spacing: 0) { if mail.finding { FindBar(finder: finder) } }
        .onChange(of: opened.key) { mail.finding = false }
        .task(id: opened.key) {
            // A message from a search shows what was found.
            guard mail.spot == .search, opened.key < 0 else { return }
            finder.words = mail.searching.words(in: -opened.key)
            if !finder.words.isEmpty { await finder.search(mail) }
        }
        .onChange(of: mail.findStep) { _, by in if by != 0 { mail.findStep = 0; Task { await finder.step(by) } } }
    }

    @ViewBuilder private func answer(_ scroll: ScrollViewProxy) -> some View {
        let l = mail.answers
        if l.isEmpty { HStack(spacing: 10) {
            let all = mail.repliesToAll
            Button { mail.answer(all ? .all : .sender) } label: {
                HStack {
                    Image(systemName: all ? "arrowshape.turn.up.left.2" : "arrowshape.turn.up.left")
                    Text("\(all ? "Reply All" : "Reply") from \(Text(opened.messages.last!.address).fontWeight(.semibold))")
                }
                .padding(.horizontal, 14).padding(.vertical, 10)
                .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.line) }.contentShape(.rect)
            }
            .buttonStyle(.plain).foregroundStyle(Color.ink2)
            AloudButton(message: opened.messages.last!.id, named: true)
        }.padding(.vertical, 18) }
        ForEach(l, id: \.id) { o in
            if let w = mail.writing(o.id) {
                Composer(writing: w, inline: true, popOut: { pop(w) })
                    .background(Color(nsColor: Theme.reading))
                    .clipShape(.rect(cornerRadius: 12))
                    .overlay { RoundedRectangle(cornerRadius: 12).stroke(Color.line) }
                    .padding(.vertical, 18)
                    .onAppear { Task { try? await Task.sleep(for: .milliseconds(150)); scroll.scrollTo("end", anchor: .bottom) } }
                    .onDisappear { Task { if !mail.inWindows.contains(w.id) { await w.save() } } }
            }
        }
    }
    private func pop(_ w: Writing) {
        Task {
            await w.save()
            mail.writings[w.id] = nil
            mail.showWindow(w.id)
        }
    }
}

struct FoldedMessage: View {
    let message: Message
    @Environment(Mail.self) private var mail
    var body: some View {
        Button { mail.toggle(message.id) } label: {
            HStack(spacing: 12) {
                Text(message.from.short).fontWeight(.semibold).lineLimit(1).frame(width: 130, alignment: .leading)
                Text(message.snippet).foregroundStyle(Color.ink2).lineLimit(1)
                Spacer()
                if !message.attachments.isEmpty { Image(systemName: "paperclip").foregroundStyle(Color.ink3) }
                Text(Words.short(message.date)).foregroundStyle(Color.ink2)
            }
            .font(.system(size: 13)).padding(.vertical, 10).contentShape(.rect)
        }
        .buttonStyle(.plain).accessibilityHint("Opens this message")
    }
}

struct MessageView: View {
    let message: Message
    let opened: Opened
    @Environment(Mail.self) private var mail
    @State private var height: CGFloat = 40
    @State private var details = false

    private var tint: Theme.Tint { mail.look(message.account).tint }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            header
            if let p = opened.proposals[message.id] { ProposalCard(proposal: p) }
            content
            if !files.isEmpty { FlowRow { ForEach(files, id: \.id) { AttachmentChip(attachment: $0, account: message.account) } } }
        }
        .padding(.vertical, 16)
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
        HStack(alignment: .top, spacing: 12) {
            Text(message.from.initials).font(.system(size: 13, weight: .semibold)).foregroundStyle(Color.ink2)
                .frame(width: 36, height: 36).background(Color(nsColor: Theme.list), in: .circle).overlay { Circle().stroke(Color.line) }
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(message.from.short).font(.system(size: 14, weight: .semibold)).layoutPriority(1)
                    if !message.from.name.isEmpty { Text(message.from.address).foregroundStyle(Color.ink2).truncationMode(.middle).help(message.from.address) }
                }
                .lineLimit(1)
                .textSelection(.enabled)
                HStack(spacing: 6) {
                    Text(message.labels.contains("SENT") ? "From" : "To").foregroundStyle(Color.ink2)
                    HStack(spacing: 6) { Dot(tint: tint, size: 7); Text(message.address).fontWeight(.medium).lineLimit(1) }
                        .foregroundStyle(Color(nsColor: tint.text)).padding(.horizontal, 8).padding(.vertical, 2)
                        .background(Color(nsColor: tint.fill), in: .capsule)
                    let others = message.to.filter { $0.address.caseInsensitiveCompare(message.address) != .orderedSame }
                    if !others.isEmpty {
                        Button("\(message.labels.contains("SENT") ? "to" : "and") \(others.count == 1 ? others[0].short : "\(others.count) others")") { details.toggle() }
                            .buttonStyle(.plain).foregroundStyle(Color.ink2).lineLimit(1)
                    }
                }
                if details { Text(message.to.map(\.long).joined(separator: "\n")).foregroundStyle(Color.ink2).textSelection(.enabled) }
            }
            Spacer()
            ViewThatFits(in: .horizontal) { Text(Words.full(message.date)); Text(message.date.date.formatted(date: .abbreviated, time: .shortened)); Text(Words.short(message.date)) }
                .help(Words.full(message.date)).lineLimit(1).font(.system(size: 12)).foregroundStyle(Color.ink2)
            if opened.bodies[message.id] != nil { AloudButton(message: message.id) }
        }
        .font(.system(size: 13))
        .contentShape(.rect)
        .onTapGesture { if opened.messages.count > 1 { mail.toggle(message.id) } }
    }
    @ViewBuilder private var content: some View {
        if let b = opened.bodies[message.id] {
            let shown = opened.pictures.contains(message.id)
            if b.remotePictures && !shown {
                HStack {
                    Image(systemName: "photo").foregroundStyle(Color.ink2)
                    Text("Pictures from the internet are not loaded, because they can tell the sender that you opened this.").foregroundStyle(Color.ink2)
                    Spacer()
                    Button("Show Pictures") { mail.showPictures(message.id) }
                }
                .font(.system(size: 12)).padding(10).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 8))
            }
            MessagePage(core: mail.core, message: message, page: Pages.reading(b, pictures: shown), height: $height)
                .frame(height: height)
        } else if let e = message.error {
            Label("InWatch could not download this message yet and will try again. \(e)", systemImage: "exclamationmark.triangle")
                .font(.system(size: 13)).foregroundStyle(Color.needsText).padding(10).background(Color.needs, in: .rect(cornerRadius: 8))
        } else {
            HStack(spacing: 8) { ProgressView().controlSize(.small); Text("Downloading this message").foregroundStyle(Color.ink2) }.font(.system(size: 13))
        }
    }
}

/// A file that came with a message. Click to look at it, or drag or save it.
struct AttachmentChip: View {
    let attachment: Attachment
    let account: Int64
    @Environment(Mail.self) private var mail
    @State private var busy = false

    var body: some View {
        Menu {
            Button("Open") { run { NSWorkspace.shared.open($0) } }
            Button("Save As…") { run(save) }
        } label: {
            HStack(spacing: 8) {
                if busy { ProgressView().controlSize(.small) } else { Image(systemName: "doc.text") }
                Text(attachment.name.isEmpty ? "Attachment" : attachment.name).fontWeight(.medium).lineLimit(1)
                Text(Words.size(attachment.size)).foregroundStyle(Color.ink2)
            }
            .font(.system(size: 13)).padding(.horizontal, 12).padding(.vertical, 9)
            .overlay { RoundedRectangle(cornerRadius: 9).stroke(Color.line) }.contentShape(.rect)
        } primaryAction: { run { Preview.show($0) } }
        .menuStyle(.button).buttonStyle(.plain).fixedSize().disabled(busy)
        .help(attachment.error ?? "Click to preview")
    }
    private func run(_ then: @escaping (URL) -> Void) {
        busy = true
        Task {
            defer { busy = false }
            do { then(try await attachment.file(account: account, core: mail.core)) } catch { mail.problem = error.words }
        }
    }
    private func save(_ from: URL) {
        let p = NSSavePanel()
        p.nameFieldStringValue = from.lastPathComponent
        p.directoryURL = .downloadsDirectory
        guard p.runModal() == .OK, let to = p.url else { return }
        mail.attempt {
            if FileManager.default.fileExists(atPath: to.path) { try FileManager.default.removeItem(at: to) }
            try FileManager.default.copyItem(at: from, to: to)
        }
    }
}

/// The system's Quick Look panel.
final class Preview: NSObject, QLPreviewPanelDataSource {
    private static let shared = Preview()
    private var url: URL?
    static func show(_ u: URL) {
        shared.url = u
        guard let p = QLPreviewPanel.shared() else { return }
        p.dataSource = shared
        p.reloadData()
        p.makeKeyAndOrderFront(nil)
    }
    func numberOfPreviewItems(in _: QLPreviewPanel!) -> Int { url == nil ? 0 : 1 }
    func previewPanel(_: QLPreviewPanel!, previewItemAt _: Int) -> (any QLPreviewItem)! { url as NSURL? }
}
