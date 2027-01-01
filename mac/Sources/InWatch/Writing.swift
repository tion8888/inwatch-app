#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Bridge
import Observation
import UniformTypeIdentifiers

/// Files on their way into messages being written, by message. Sending waits for them.
@Observable final class Arrivals {
    private var open: [Int64: Task<Void, Never>] = [:]
    /// How many times something could not be added.
    @ObservationIgnored private(set) var failures: [Int64: Int] = [:]
    var isEmpty: Bool { open.isEmpty }
    func waits(_ id: Int64) -> Bool { open[id] != nil }
    /// `work` says whether every file was added.
    func add(to id: Int64, _ work: @escaping @MainActor () async -> Bool) {
        let before = open[id], new = Task { if await !work() { failures[id, default: 0] += 1 } }
        let all = Task { await before?.value; await new.value }
        open[id] = all
        Task { await over(id, all) }
    }
    /// Returns when nothing is on its way any more.
    func done(_ id: Int64) async { while let t = open[id] { await over(id, t) } }
    private func over(_ id: Int64, _ t: Task<Void, Never>) async {
        await t.value
        if open[id] == t { open[id] = nil }
    }
}

/// One message being written. It is saved on this Mac as the person types.
@Observable final class Writing: Identifiable {
    let id: Int64
    private(set) var account: Int64
    private(set) var draft: Draft
    private(set) var files: [DraftFile] = []
    private(set) var saved = true
    private(set) var sending = false
    var problem: String?
    var showQuote = false
    var offersTimes = false
    /// The times being chosen while their sheet is open.
    @ObservationIgnored weak var offering: Offering?
    var hasQuote: Bool { draft.html?.contains("inwatch-quote") ?? false }
    @ObservationIgnored let mail: Mail
    @ObservationIgnored weak var page: PageView?
    /// The person's words without the signature and the quoted message.
    @ObservationIgnored private var own: String?
    @ObservationIgnored private var saving: Task<Void, Never>?
    /// Goes up with each attempt to send, and when the person changes something before it is on its way.
    @ObservationIgnored private var turn = 0
    /// What was typed before Send was pressed is in the draft. Whatever changes from now on is new.
    @ObservationIgnored private var settled = false
    @ObservationIgnored private var halted = false
    /// Its window was closed while it was being sent.
    @ObservationIgnored var closed = false

    init(_ o: Outgoing, mail: Mail) {
        (id, account, draft, self.mail) = (o.id, o.account, o.draft, mail)
        if draft.html == nil { draft.html = Pages.fresh(signature: "", text: draft.text) }
        if let h = draft.html { draft.html = holding(h) }
        readFiles()
    }

    // MARK: Changing it

    var to: [Address] { get { draft.to } set { if newValue != draft.to { draft.to = newValue; touched() } } }
    var cc: [Address] { get { draft.cc } set { if newValue != draft.cc { draft.cc = newValue; touched() } } }
    var bcc: [Address] { get { draft.bcc } set { if newValue != draft.bcc { draft.bcc = newValue; touched() } } }
    var subject: String { get { draft.subject } set { if newValue != draft.subject { draft.subject = newValue; touched() } } }

    var sender: Sender? { mail.senders.first { $0.account == account && $0.address.caseInsensitiveCompare(draft.from.address) == .orderedSame } }

    func setFrom(_ s: Sender) {
        halt()
        if s.account != account {
            guard mail.attempt({ try mail.core.moveDraft(id: id, account: s.account) }) == true else { return }
            account = s.account
            // The conversation exists only in the other account.
            draft.thread = nil
        }
        draft.from = Address(name: s.name, address: s.address)
        let signature = draft.inReplyTo == nil || mail.signsReplies(s) ? holding(s.signature) : ""
        readFiles()
        Task {
            await page?.run("""
            let s = document.querySelector('.inwatch-signature');
            if (!s) { s = document.createElement('div'); s.className = 'inwatch-signature'; document.body.append(s); }
            s.innerHTML = html;
            """, ["html": signature])
            touched()
        }
    }

    func touched() {
        saved = false
        problem = halted ? Self.changed : nil
        if settled { halt() }
        saving?.cancel()
        saving = Task {
            try? await Task.sleep(for: .milliseconds(400))
            if !Task.isCancelled { await save() }
        }
    }
    private static let changed = "You changed this message while it was being sent, so it was not sent. Press Send when it is ready."
    /// The person changes something after pressing Send, so what they agreed to send is not what is here now.
    func halt() {
        guard sending else { return }
        (sending, settled, halted) = (false, false, true)
        turn += 1
        problem = Self.changed
    }
    /// Takes the text from the page. Folded parts have no text while hidden, so they are shown for a moment.
    /// False if there is a page, but its text is not there yet. Then the draft keeps what it has.
    @discardableResult private func readPage() async -> Bool {
        guard let page else { return true }
        let js = Shades.onlyIfThere + """

        const h = document.documentElement, folded = h.classList.contains('folded');
        h.classList.remove('folded');
        const own = document.body.cloneNode(true);
        own.querySelectorAll('.inwatch-quote,.inwatch-signature').forEach(e => e.remove());
        const r = {html: \(Shades.html), text: document.body.innerText, own: own.textContent + (own.querySelector('img') ? '\\u{FFFC}' : '')};
        if (folded) h.classList.add('folded');
        return r;
        """
        guard let r = await page.run(js), let html = r["html"], let text = r["text"] else { return false }
        own = r["own"] ?? ""
        draft.html = html
        draft.text = text
        return true
    }
    /// Shows the text in a page to write in. From then on the page is where the text lives.
    func show(on v: PageView, inline: Bool) {
        page = v
        let html = { [self] in Pages.editing(draft.html ?? Pages.empty, inline: inline, web: mail.senders.flatMap { Embedded.onWeb($0.signature) }) }
        v.again = html
        v.show(html()) { [self] in await picture($0) }
    }
    /// Whether the person's own words speak of an attachment that is not there.
    func forgotFile() async -> Bool {
        guard mail.warnsOfFile else { return false }
        await readPage()
        return files.isEmpty && !adding && Self.speaksOfFile("\(own ?? "") \(draft.inReplyTo == nil ? draft.subject : "")")
    }
    nonisolated static func speaksOfFile(_ s: String) -> Bool {
        s.firstMatch(of: #/(?i)\b(attached|attachments?|attaching|enclosed)\b/#) != nil
    }
    @discardableResult func save() async -> Bool {
        await readPage()
        // It is written in another window now, and what is here is older.
        if let w = mail.writings[id], w !== self { return false }
        let (core, id, d) = (mail.core, id, draft)
        do {
            let kept = try await away { try core.saveDraft(id: id, draft: d) }
            if d == draft { saved = kept }
            return kept
        } catch {
            problem = "This draft could not be saved: \(error.words)"
            return false
        }
    }

    // MARK: Files

    func readFiles() { files = (try? mail.core.draftFiles(draft: id)) ?? files }
    /// Files the person sees as attached, not the pictures in the text.
    var attached: [DraftFile] { files.filter { $0.contentId == nil } }
    var adding: Bool { mail.arrivals.waits(id) }

    /// `chosen` is false for files that the person chose earlier and that took a while to get here.
    func attach(_ urls: [URL], chosen: Bool = true) {
        if chosen { halt() }
        let (core, id) = (mail.core, id)
        mail.arrivals.add(to: id) { [self] in
            var all = true
            for u in urls {
                do {
                    try await away {
                        let open = u.startAccessingSecurityScopedResource()
                        defer { if open { u.stopAccessingSecurityScopedResource() } }
                        let v = try u.resourceValues(forKeys: [.contentTypeKey, .isDirectoryKey])
                        if v.isDirectory == true { throw VaultError("“\(u.lastPathComponent)” is a folder. Compress it first, then attach the file.") }
                        let mime = v.contentType?.preferredMIMEType ?? "application/octet-stream"
                        guard try core.addFile(draft: id, name: u.lastPathComponent, mime: mime, contentId: nil, data: Data(contentsOf: u)) != nil else {
                            throw VaultError("“\(u.lastPathComponent)” was not added, because the message is no longer a draft.")
                        }
                    }
                } catch { tell(error.words); all = false }
                // Its window may have been closed and opened again.
                (mail.writings[id] ?? self).readFiles()
            }
            return all
        }
    }
    /// Says what went wrong with a file where the person sees it.
    func tell(_ words: String) {
        (mail.writings[id] ?? self).problem = words
        // Nothing is wrong if the message was thrown away.
        if mail.writings[id] == nil, (try? mail.core.outgoing(id: id)) ?? nil != nil { mail.problem = words }
    }
    /// A signature's own pictures become files of this message.
    private func holding(_ html: String) -> String {
        Embedded.moved(html) { data, mime in
            let name = "\(UUID().uuidString.lowercased())@inwatch", ending = UTType(mimeType: mime)?.preferredFilenameExtension ?? "png"
            return mail.attempt { try mail.core.addFile(draft: id, name: "picture.\(ending)", mime: mime, contentId: name, data: data) } == nil ? nil : name
        }
    }
    /// A pasted picture goes where the cursor is.
    func insertPicture(_ data: Data, mime: String) {
        halt()
        let name = "\(UUID().uuidString.lowercased())@inwatch"
        let ending = UTType(mimeType: mime)?.preferredFilenameExtension ?? "png"
        guard mail.attempt({ try mail.core.addFile(draft: id, name: "picture.\(ending)", mime: mime, contentId: name, data: data) }) != nil else { return }
        readFiles()
        Task { await page?.run("document.execCommand('insertHTML', false, '<img src=\"cid:' + name + '\">')", ["name": name]) }
    }
    func remove(_ f: DraftFile) {
        halt()
        drop(f)
    }
    private func drop(_ f: DraftFile) {
        mail.attempt { try mail.core.removeFile(file: f.id) }
        readFiles()
    }
    func picture(_ name: String) async -> (Data, String)? {
        guard let f = files.first(where: { $0.contentId == name }) else { return nil }
        let core = mail.core
        return (try? await away { try core.draftFileData(file: f.id) }).flatMap { $0.map { ($0, f.mime) } }
    }

    // MARK: Finishing

    /// Sends after the undo time, or at a chosen moment. Returns whether it is on its way. Files that are still being added
    /// come first, also when the window is closed meanwhile. If the person changes something before it is on its way, it is not sent.
    func send(at later: Moment? = nil) async -> Bool {
        guard !sending else { return false }
        (sending, halted) = (true, false)
        turn += 1
        let mine = turn, failed = mail.arrivals.failures[id]
        defer { if turn == mine { (sending, settled) = (false, false) } }
        saving?.cancel()
        // An address still being typed counts too.
        Keyboard.leave()
        var kept = await save()
        guard turn == mine else { return false }
        guard kept else { return stay(nil) }
        settled = true
        // More can arrive while the text is saved.
        repeat {
            await mail.arrivals.done(id)
            guard turn == mine else { return false }
            readFiles()
            // A page that was just opened needs a moment.
            let end = Date.now.addingTimeInterval(10)
            var read = await readPage()
            while !read, turn == mine, Date.now < end {
                try? await Task.sleep(for: .milliseconds(50))
                read = await readPage()
            }
            guard turn == mine else { return false }
            guard read else { return stay("The text of this message could not be read, so it was not sent. Please try again.") }
            dropLostPictures()
            kept = await save()
            guard turn == mine else { return false }
            guard kept else { return stay(nil) }
        } while adding
        guard mail.arrivals.failures[id] == failed else {
            return stay([problem, "Not every file could be added, so this message was not sent."].compactMap(\.self).joined(separator: " "))
        }
        let when = later ?? .now + Moment(mail.undoSeconds) * 1000
        do { try mail.core.send(id: id, at: when) } catch { return stay(error.words) }
        if later == nil { mail.undoTimes[id] = when }
        let names = (draft.to + draft.cc + draft.bcc).map(\.short)
        let who = names.count > 2 ? "\(names[0]) and \(names.count - 1) others" : names.joined(separator: " and ")
        mail.sent(id, to: who, at: later)
        return true
    }
    /// It is not sent. If its window is closed by now, the person has to hear of it elsewhere.
    private func stay(_ why: String?) -> Bool {
        if let why { problem = why }
        guard closed, mail.writings[id] === self else { return false }
        mail.writings[id] = nil
        mail.inWindows.remove(id)
        mail.readOutgoing()
        mail.problem = problem ?? "A message was not sent. It is in your drafts."
        return false
    }
    /// Pictures deleted from the text do not travel along.
    private func dropLostPictures() {
        for f in files { if let c = f.contentId, draft.html?.contains("cid:\(c)") != true { drop(f) } }
    }
    /// A message nobody wrote anything in is not worth keeping.
    var untouched: Bool {
        draft.to.isEmpty && draft.cc.isEmpty && draft.bcc.isEmpty && draft.subject.isEmpty && attached.isEmpty && draft.inReplyTo == nil
            && (own ?? draft.text).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            // Until the page was read, only the draft itself tells of a picture. Its text does not.
            && (own != nil || draft.html?.range(of: "<img", options: .caseInsensitive) == nil)
    }
    /// Called when its window closes: kept as a draft, unless there is nothing to keep.
    func close() async {
        saving?.cancel()
        guard mail.writings[id] === self else { return }
        closed = sending
        await save()
        guard mail.writings[id] === self else { return }
        mail.inWindows.remove(id)
        // It goes out from here. Opened again, it is still this one.
        closed = sending
        if sending { return mail.readOutgoing() }
        mail.writings[id] = nil
        if untouched, !adding { mail.attempt { try mail.core.discard(id: id) } }
        mail.readOutgoing()
    }
    func discard() {
        saving?.cancel()
        mail.attempt { try mail.core.discard(id: id) }
        mail.writings[id] = nil
        mail.inWindows.remove(id)
        mail.readOutgoing()
    }
}

/// Whichever field has the cursor.
enum Keyboard {
    /// Ends typing, so that the field hands over what was typed last.
    static func leave() {
        #if os(macOS)
        NSApp.keyWindow?.makeFirstResponder(nil)
        #else
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        #endif
    }
}

extension Mail {
    /// A `mailto:` link from another app.
    func write(to url: URL) {
        guard url.scheme == "mailto", let c = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return }
        func part(_ n: String) -> String { c.queryItems?.first { $0.name.lowercased() == n }?.value ?? "" }
        let people = [c.path.removingPercentEncoding ?? c.path, part("to")].filter { !$0.isEmpty }.joined(separator: ",")
        newMessage(to: readAddresses(text: people), subject: part("subject"), text: part("body").replacing("\r\n", with: "\n"))
    }
}
