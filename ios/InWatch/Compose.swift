import Bridge
import PhotosUI
import SwiftUI

/// A message being written.
struct Compose: View {
    let id: Int64
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var writing: Writing?

    var body: some View {
        NavigationStack {
            if let writing { Composer(writing: writing) } else {
                ContentUnavailableView("This message is no longer a draft", systemImage: "envelope")
                    .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close", systemImage: "xmark") { dismiss() } } }
            }
        }
        .problems()
        .onAppear {
            writing = writing ?? mail.writing(id)
            mail.inWindows.insert(id)
        }
        // Sent, thrown away, or its account was removed.
        .onChange(of: writing.map { mail.writings[$0.id] === $0 }) { if $1 == false { dismiss() } }
        .onDisappear { if let writing { Task { await writing.close() } } }
    }
}

private struct Composer: View {
    @Bindable var writing: Writing
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var showCopies = false
    @State private var asksDiscard = false
    /// Holds when to send, while the question about a file is open.
    @State private var asksFile: Moment??
    @State private var choosingTime = false
    @State private var choosingFiles = false
    @State private var choosingPhotos = false
    @State private var photos: [PhotosPickerItem] = []
    private var tint: Theme.Tint { mail.look(writing.account).tint }

    var body: some View {
        VStack(spacing: 0) {
            from
            PeopleField(label: "To", people: $writing.to, core: mail.core, first: writing.to.isEmpty) {
                if !copies { Button("Cc Bcc") { showCopies = true }.foregroundStyle(Color.ink2) }
            }
            if copies {
                PeopleField(label: "Cc", people: $writing.cc, core: mail.core) {}
                PeopleField(label: "Bcc", people: $writing.bcc, core: mail.core) {}
            }
            HStack {
                Text("Subject").foregroundStyle(Color.ink2)
                TextField("Subject", text: $writing.subject, prompt: Text("")).fontWeight(.semibold).accessibilityLabel("Subject")
            }
            .padding(.horizontal, 16).frame(minHeight: 44)
            Divider()
            if !writing.attached.isEmpty { files }
            if let p = writing.problem {
                Label(p, systemImage: "exclamationmark.triangle").font(.footnote).foregroundStyle(Color.needsText)
                    .padding(.horizontal, 16).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs)
            }
            Editor(writing: writing).frame(maxHeight: .infinity)
        }
        .font(.subheadline).foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
        .navigationTitle(writing.draft.inReplyTo == nil ? "New message" : "Answer").navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Close", systemImage: "xmark") { dismiss() } }
            ToolbarItem(placement: .confirmationAction) {
                Button("Send", systemImage: "paperplane") { send() }.tint(Color(nsColor: Theme.main)).disabled(writing.sending || nobody)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { bar }
        .confirmationDialog("Send without a file?", isPresented: Binding { asksFile != nil } set: { if !$0 { asksFile = nil } }, titleVisibility: .visible, presenting: asksFile) { at in
            Button("Send Without a File") { send(at: at, sure: true) }
        } message: { _ in Text("Your message mentions an attachment, but nothing is attached.") }
        .confirmationDialog("Delete this draft?", isPresented: $asksDiscard, titleVisibility: .visible) {
            Button("Delete Draft", role: .destructive) { writing.discard() }
        } message: { Text("What you wrote is removed from this iPhone.") }
        .fileImporter(isPresented: $choosingFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { r in
            do { writing.attach(try r.get()) } catch { writing.problem = error.words }
        }
        .sheet(isPresented: $writing.offersTimes) { OfferTimes(writing: writing) }
        .sheet(isPresented: $choosingTime) { LaterSheet { send(at: $0) } }
        .photosPicker(isPresented: $choosingPhotos, selection: $photos)
        .onChange(of: photos) { _, l in if !l.isEmpty { photos = []; attach(l) } }
    }
    private var nobody: Bool { (writing.to + writing.cc + writing.bcc).isEmpty }
    private var copies: Bool { showCopies || !writing.cc.isEmpty || !writing.bcc.isEmpty }

    /// The color of the account, so that nobody writes from the wrong one without noticing.
    private var from: some View {
        Menu {
            ForEach(mail.senders, id: \.self) { s in Button("\(s.address)  \(mail.look(s.account).name)") { writing.setFrom(s) } }
        } label: {
            HStack {
                Text("From")
                Text(writing.draft.from.address).fontWeight(.bold).lineLimit(1).truncationMode(.middle)
                Spacer()
                Image(systemName: "chevron.down").font(.caption.weight(.semibold))
            }
            .foregroundStyle(Color(nsColor: tint.text)).padding(.horizontal, 16).frame(minHeight: 44).background(Color(nsColor: tint.fill)).contentShape(.rect)
        }
        .accessibilityLabel("From \(writing.draft.from.address), \(mail.look(writing.account).name)")
    }
    private var files: some View {
        VStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack {
                    ForEach(writing.attached, id: \.id) { f in
                        HStack(spacing: 6) {
                            Image(systemName: "doc.text")
                            Text(f.name).fontWeight(.medium)
                            Text(Words.size(f.size)).foregroundStyle(Color.ink2)
                            Button("Remove \(f.name)", systemImage: "xmark") { writing.remove(f) }.labelStyle(.iconOnly).frame(minWidth: 32, minHeight: 36)
                        }
                        .font(.footnote).padding(.leading, 10).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 8))
                    }
                }
                .padding(.horizontal, 16).padding(.vertical, 6)
            }
            Divider()
        }
    }
    private var bar: some View {
        HStack(spacing: 4) {
            Menu("Attach", systemImage: "paperclip") {
                Button("Choose Files", systemImage: "folder") { choosingFiles = true }
                Button("Choose Photos", systemImage: "photo") { choosingPhotos = true }
            }
            .frame(minWidth: 44, minHeight: 44)
            FormatMenu(page: { writing.page }, changed: writing.touched)
            Button("Send Later", systemImage: "clock") { choosingTime = true }.frame(minWidth: 44, minHeight: 44).disabled(writing.sending || nobody)
            Button("Offer Times", systemImage: "calendar.badge.clock") { Keyboard.leave(); writing.offersTimes = true }.frame(minWidth: 44, minHeight: 44)
            Text(writing.adding ? "Adding files…" : writing.saved ? "Draft saved" : "Saving…").font(.footnote).foregroundStyle(Color.ink2)
            Spacer()
            Button("Delete Draft", systemImage: "trash") { asksDiscard = true }.frame(minWidth: 44, minHeight: 44)
        }
        .labelStyle(.iconOnly).font(.body).tint(Color.ink).padding(.horizontal, 8).background(Color(nsColor: Theme.reading)).overlay(alignment: .top) { Divider() }
    }
    private func attach(_ l: [PhotosPickerItem]) {
        mail.arrivals.add(to: writing.id) {
            var all = true
            for (i, p) in l.enumerated() {
                do {
                    guard let d = try await p.loadTransferable(type: Data.self) else { throw VaultError("Photo \(i + 1) could not be read.") }
                    let kind = p.supportedContentTypes.first
                    let folder = FileManager.default.temporaryDirectory.appending(path: "Attachments/\(UUID().uuidString)")
                    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                    let u = folder.appending(path: "Photo \(i + 1).\(kind?.preferredFilenameExtension ?? "jpg")")
                    try d.write(to: u, options: .completeFileProtection)
                    writing.attach([u])
                } catch { writing.problem = error.words; all = false }
            }
            return all
        }
    }
    private func send(at: Moment? = nil, sure: Bool = false) {
        Task {
            if !sure, await writing.forgotFile() { asksFile = .some(at); return }
            _ = await writing.send(at: at)
        }
    }
}

/// Bold, lists and so on, for the text of a page being edited.
struct FormatMenu: View {
    let page: () -> PageView?
    let changed: () -> Void
    var body: some View {
        Menu("Format", systemImage: "textformat") {
            format("Bold", "bold", "bold")
            format("Italic", "italic", "italic")
            format("Underline", "underline", "underline")
            format("Bulleted List", "list.bullet", "insertUnorderedList")
            format("Numbered List", "list.number", "insertOrderedList")
            format("Remove Formatting", "xmark", "removeFormat")
        }
        .labelStyle(.iconOnly).frame(minWidth: 44, minHeight: 44)
    }
    private func format(_ title: String, _ icon: String, _ command: String) -> some View {
        Button(title, systemImage: icon) {
            Task { await page()?.run("document.execCommand(command)", ["command": command]); changed() }
        }
    }
}

/// The page a message is written in.
struct Editor: UIViewRepresentable {
    /// The first tap on the empty page or the signature is meant for writing, so the cursor goes to the beginning.
    private static let firstTap = """

    let begun = false;
    document.addEventListener('input', () => begun = true);
    document.addEventListener('click', e => {
        if (!begun && (!document.body.contains(e.target) || e.target === document.body || e.target.closest('.inwatch-signature'))) start();
        begun = true;
    });
    """
    let writing: Writing
    func makeUIView(context: Context) -> PageView {
        let v = PageView(script: Self.script + Self.firstTap), writing = writing
        v.growing = false
        v.onEvent = { kind, m in
            switch kind {
            case "typed": writing.touched()
            case "picture":
                if let s = m["data"] as? String, let d = Data(base64Encoded: s) { writing.insertPicture(d, mime: m["mime"] as? String ?? "image/png") }
            default: break
            }
        }
        writing.page = v
        v.accessibilityLabel = "Message text"
        // Only at the start: from then on the page is where the text lives.
        v.show(Pages.editing(writing.draft.html ?? Pages.empty, inline: false, web: writing.mail.senders.flatMap { Embedded.onWeb($0.signature) })) { await writing.picture($0) }
        return v
    }
    func updateUIView(_: PageView, context: Context) {}
    func makeCoordinator() -> Writing { writing }
    /// The page has to live until its last words are taken from it.
    static func dismantleUIView(_ v: PageView, coordinator: Writing) {
        guard coordinator.mail.writings[coordinator.id] === coordinator else { return }
        Task {
            await coordinator.save()
            withExtendedLifetime(v) {}
        }
    }
}

/// People as chips, completed from the mail on this phone.
struct PeopleField<More: View>: View {
    let label: String
    @Binding var people: [Address]
    let core: Core
    var first = false
    @ViewBuilder let more: More
    @State private var chips: [Address] = []
    @State private var typed = ""
    @State private var found: [Address] = []
    @FocusState private var typing: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text(label).foregroundStyle(Color.ink2)
                FlowRow(gap: 6) {
                    ForEach(Array(chips.enumerated()), id: \.offset) { i, a in
                        Menu(a.short) {
                            Section(a.address) { Button("Remove", systemImage: "xmark", role: .destructive) { chips.remove(at: i); tell() } }
                        }
                        .lineLimit(1).padding(.horizontal, 10).padding(.vertical, 5).background(Color(nsColor: Theme.selection), in: .capsule).foregroundStyle(Color.ink)
                    }
                    TextField(label, text: $typed, prompt: Text("")).accessibilityLabel(label).frame(width: chips.isEmpty ? 180 : typing ? 140 : 24).frame(minHeight: 30).focused($typing)
                        .keyboardType(.emailAddress).textContentType(.emailAddress).textInputAutocapitalization(.never).autocorrectionDisabled()
                        .submitLabel(.next).onSubmit { if let f = found.first, !typed.contains("@") { take(f) } else { finish() } }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                more
            }
            .padding(.horizontal, 16).padding(.vertical, 7).contentShape(.rect).onTapGesture { typing = true }
            Divider()
            if typing {
                ForEach(found.prefix(4), id: \.address) { a in
                    Button { take(a) } label: {
                        VStack(alignment: .leading) {
                            Text(a.short).fontWeight(.medium)
                            if !a.name.isEmpty { Text(a.address).font(.footnote).foregroundStyle(Color.ink2) }
                        }
                        .lineLimit(1).padding(.horizontal, 16).frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).contentShape(.rect)
                    }
                    .buttonStyle(.plain).background(Color(nsColor: Theme.list))
                    Divider()
                }
            }
        }
        .onAppear { if chips.isEmpty { chips = people }; if first { typing = true } }
        .onChange(of: typing) { _, on in if !on { finish() } }
        .onChange(of: typed) { _, s in
            // A comma or a pasted list ends a person.
            if s.contains(where: { ",;\n".contains($0) }) { finish() } else {
                let known = Set(chips.map { $0.address.lowercased() })
                found = s.isEmpty ? [] : ((try? core.people(start: s)) ?? []).filter { !known.contains($0.address.lowercased()) }
                tell()
            }
        }
    }
    /// What is still being typed counts too.
    private func tell() { people = chips + readAddresses(text: typed) }
    private func take(_ a: Address) { chips.append(a); (typed, found) = ("", []); tell() }
    private func finish() { chips += readAddresses(text: typed); (typed, found) = ("", []); tell() }
}
