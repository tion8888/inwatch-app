import AppKit
import Bridge
import Foundation
import Testing

@testable import InWatch

private func outgoing(_ s: Sending, at: Moment? = nil, takingBack: Bool = false, reason: String? = nil) -> Outgoing {
    let me = Address(name: "", address: "someone@example.com")
    let d = Draft(from: me, to: [me], cc: [], bcc: [], subject: "", text: "", html: nil, inReplyTo: nil, references: [], thread: nil)
    return Outgoing(id: 1, account: 1, state: s, draft: d, sendAt: at, acceptedAt: nil, takingBack: takingBack, reason: reason, nextStep: nil)
}

@Suite struct OutboxTable {
    let now: Moment = 1_800_000_000_000
    private func state(_ o: Outgoing, _ problem: String? = nil) -> OutboxState { OutboxState(o, sendProblem: problem, now: now) }

    /// UI-4: every core state shows the label and actions of the table in docs/ui-spec.md.
    @Test func everyState() {
        var s = state(outgoing(.queued, at: now + 8000))
        #expect(s.label == "Sending" && s.main == .undo && s.others == [.now])
        s = state(outgoing(.queued, at: now + 86_400_000))
        #expect(s.main == .time && s.others.contains(.now) && !s.needsYou)
        s = state(outgoing(.submitting, at: now - 1000), "Sign in again")
        #expect(s.label == "Not sent" && s.main == .signIn && s.others == [.takeBack] && s.needsYou)
        s = state(outgoing(.queued, at: now - 1000), "Cannot reach the mail service")
        #expect(s.label == "Not sent" && s.main == .retry)
        s = state(outgoing(.submitting, at: now - 31_000))
        #expect(s.label == "Waiting" && s.main == .takeBack && s.others.isEmpty)
        s = state(outgoing(.submitting, at: now - 31_000, takingBack: true))
        #expect(s.label == "Checking" && s.main == nil && s.others.isEmpty)
        s = state(outgoing(.failed, reason: "No such address"))
        #expect(s.label == "Not sent" && s.main == .correct && s.why == "No such address." && s.needsYou)
        s = state(outgoing(.uncertain))
        #expect(s.label == "Unclear" && s.main == .check && s.others == [.again, .mark] && s.needsYou)
        s = state(outgoing(.accepted))
        #expect(s.label == "Sent, checking" && s.main == nil)
    }
}

@Suite struct Lists {
    private func packed(_ dates: [Int64]) -> Data {
        dates.enumerated().reduce(into: Data()) { d, e in
            for v in [Int64(e.offset), e.element, Int64(e.offset) + 1000] { withUnsafeBytes(of: v.littleEndian) { d.append(contentsOf: $0) } }
        }
    }
    @Test func headingsAndRows() {
        let l = Listing(packed: packed([95, 91, 88, 42, 41, 40, 3])) { ("\($0 / 10)", $0 / 10 * 10) }
        #expect(l.sections.map(\.title) == ["9", "8", "4", "0"])
        #expect(l.rows == 11)
        #expect(l.line(0) == .heading("9") && l.line(1) == .entry(0) && l.line(3) == .heading("8") && l.line(10) == .entry(6))
        for i in l.entries.indices { #expect(l.line(l.row(ofEntry: i)) == .entry(i)) }
        #expect(l.index(of: 1003) == 3)
        #expect(Listing(packed: Data()) { _ in ("", 0) }.rows == 0)
    }
    @Test func largeListIsQuick() {
        let now = Date.now, all = packed((0..<300_000).map { Moment(now) - Int64($0) * 900_000 })
        let took = ContinuousClock().measure { #expect(Listing(packed: all) { Words.heading($0, now: now) }.entries.count == 300_000) }
        #expect(took < .milliseconds(100), "\(took)")
    }
    @Test func daysInWords() {
        let now = Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 23, hour: 12))!
        func heading(_ days: Double) -> String { Words.heading(Moment(now.addingTimeInterval(-86400 * days)), now: now).title }
        #expect(heading(0) == "Today" && heading(1) == "Yesterday" && heading(9) == "Last week" && heading(400).contains("2025"))
    }
}

@Suite struct Details {
    /// SEND-2: times that have passed are not offered.
    @Test func sendLaterOffersOnlyTheFuture() {
        for hour in [9, 18] {
            for day in 20...27 {
                let now = Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: day, hour: hour))!
                let l = Later.suggestions(now: now)
                #expect(l.allSatisfy { $0.1 > now } && l.contains { $0.0 == "This afternoon" } == (hour == 9))
                #expect(Set(l.map(\.1)).count == l.count, "nothing twice")
                if let m = l.first(where: { $0.0 == "Monday morning" }) { #expect(Calendar.current.component(.weekday, from: m.1) == 2) }
            }
        }
    }
    @Test func attachmentNamesStayInTheirFolder() {
        #expect(Attachment.safe("../../a.txt") == "-..-a.txt")
        #expect(Attachment.safe("") == "Attachment" && Attachment.safe("..") == "Attachment")
        #expect(Attachment.safe("report.pdf") == "report.pdf")
    }
    private func there(_ u: URL) -> Bool { FileManager.default.fileExists(atPath: u.path(percentEncoded: false)) }
    /// A copy that another app changed may still be open there.
    @Test func copiesGoWhenInWatchQuits() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "copies \(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let s = try Copies.begin(in: root), d = Data("a".utf8)
        let same = try Copies.write(d, called: "same.txt", in: "1", of: s), edited = try Copies.write(d, called: "edited.txt", in: "2", of: s)
        #expect(try Copies.write(d, called: "same.txt", in: "1", of: s) == same)
        // Another message's attachment can have the same number, name and size.
        let other = try Copies.write(Data("b".utf8), called: "same.txt", in: "1", of: s)
        #expect(try other != same && Data(contentsOf: other) == Data("b".utf8) && Data(contentsOf: same) == d)
        try Data("mine".utf8).write(to: edited)
        // Opening it again must not undo what the person wrote.
        let again = try Copies.write(d, called: "edited.txt", in: "2", of: s)
        #expect(try again != edited && Data(contentsOf: edited) == Data("mine".utf8) && Data(contentsOf: again) == d)
        #expect(try Copies.write(d, called: "edited.txt", in: "2", of: s) == again && Copies.write(Data("b".utf8), called: "same.txt", in: "1", of: s) == other)
        // Most apps save by putting a new file in place of the old one.
        let replaced = try Copies.write(d, called: "replaced.txt", in: "3", of: s)
        try d.write(to: replaced, options: .atomic)
        Copies.end(s)
        #expect(!there(same) && !there(other) && !there(again) && there(edited) && there(replaced) && !there(s.lockFile))
    }
    @Test func savingKeepsTheOldFileUntilTheNewOneIsThere() throws {
        let f = FileManager.default.temporaryDirectory.appending(path: "save \(UUID())")
        defer { try? FileManager.default.removeItem(at: f) }
        try FileManager.default.createDirectory(at: f, withIntermediateDirectories: true)
        let from = f.appending(path: "from.txt"), to = f.appending(path: "to.txt")
        try Data("old".utf8).write(to: to)
        #expect(throws: (any Error).self) { try Copies.save(from, to: to) }
        #expect(try Data(contentsOf: to) == Data("old".utf8))
        try Data("new".utf8).write(to: from)
        var v = URLResourceValues(), marked = from
        v.quarantineProperties = [kLSQuarantineTypeKey as String: kLSQuarantineTypeEmailAttachment as String]
        try marked.setResourceValues(v)
        let fresh = f.appending(path: "fresh.txt")
        for u in [to, fresh] {
            try Copies.save(from, to: u)
            #expect(try Data(contentsOf: u) == Data("new".utf8) && URL(filePath: u.path).resourceValues(forKeys: [.quarantinePropertiesKey]).quarantineProperties != nil)
        }
        #expect(try there(from) && FileManager.default.contentsOfDirectory(atPath: f.path).count == 3)
    }
    @Test func startingRemovesOnlyWhatACrashLeft() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "copies \(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let d = Data("a".utf8)
        let open = try Copies.begin(in: root), used = try Copies.write(d, called: "used.txt", in: "1", of: open)
        let crashed = try Copies.begin(in: root), left = try Copies.write(d, called: "left.txt", in: "1", of: crashed)
        let edited = try Copies.write(d, called: "edited.txt", in: "2", of: crashed)
        try Data("mine".utf8).write(to: edited)
        let strange = crashed.folder.appending(path: "1/strange.txt"), beside = root.appending(path: "beside.txt")
        for u in [strange, beside] { try d.write(to: u) }
        close(crashed.lock)
        for _ in 0..<2 { Copies.removeLeftovers(in: root) }
        #expect(there(used) && !there(left) && there(edited) && there(strange) && there(beside) && !there(crashed.lockFile))
        Copies.end(open)
        #expect(!there(open.folder))
    }
    /// Otherwise a demo that cannot start would show the person's own mail.
    @Test func aDemoThatCannotStartIsAnError() throws {
        #expect(try Demo.asked([:]) == nil)
        let server = "me@example.com=http://127.0.0.1:1"
        for env in [
            ["INWATCH_DEMO": server], ["INWATCH_DEMO_FOLDER": "/tmp/x"], ["INWATCH_DEMO_EMPTY": "1"],
            ["INWATCH_DEMO": server, "INWATCH_DEMO_FOLDER": ""], ["INWATCH_DEMO": "", "INWATCH_DEMO_FOLDER": "/tmp/x"],
            ["INWATCH_DEMO": server + " nonsense", "INWATCH_DEMO_FOLDER": "/tmp/x"],
            ["INWATCH_DEMO": "me@example.com=https://example.com", "INWATCH_DEMO_FOLDER": "/tmp/x"],
        ] { #expect(throws: VaultError.self) { try Demo.asked(env) } }
        let good = ["INWATCH_DEMO": server, "INWATCH_DEMO_FOLDER": "/tmp/x"]
        #if NO_DEMO
        #expect(throws: VaultError.self) { try Demo.asked(good) }
        #else
        #expect(try Demo.asked(good) != nil)
        #endif
    }
    @Test func theDemoUsesOnlyThisComputer() {
        #expect(Demo(["INWATCH_DEMO": "me@example.com=http://127.0.0.1:1", "INWATCH_DEMO_FOLDER": "/tmp/x"]) != nil)
        #expect(Demo(["INWATCH_DEMO": "me@example.com=https://example.com", "INWATCH_DEMO_FOLDER": "/tmp/x"]) == nil)
    }
    @Test func linksThatSaySomethingElse() {
        #expect(linkMismatch(text: "www.bank.example", address: "https://evil.example/")?.leadsTo == "evil.example")
        #expect(linkMismatch(text: "Read more", address: "https://evil.example/") == nil)
    }
    @Test func plainTextIsEscapedAndLinked() {
        let h = Pages.linked("<b> see https://example.com/?a=1&b=2 now")
        #expect(h.contains("&lt;b&gt;") && h.contains("href=\"https://example.com/?a=1&amp;b=2\"") && !h.contains("<b>"))
        #expect(!Pages.linked("file:///etc/passwd").contains("href"))
    }
    /// Remote content stays blocked by the page itself until the person asks.
    @Test func remotePicturesNeedPermission() {
        let b = Body(text: nil, html: "<img src=\"https://example.com/a.png\">", remotePictures: true)
        #expect(!Pages.reading(b, pictures: false).contains("data: https:"))
        #expect(Pages.reading(b, pictures: true).contains("img-src cid: data: https:"))
        #expect(Pages.reading(b, pictures: true).contains("default-src 'none'"))
    }
    @Test func signaturesInPlainWords() {
        let html = Pages.fresh(signature: "<b>Pat</b>", text: "One\n\nTwo & three")
        #expect(html.contains("<div>Two &amp; three</div>") && html.contains("inwatch-signature"))
        #expect(!Pages.withoutSheets("a<style>p{}</style>b").contains("style"))
    }
    /// The database key is locked by this Mac's Secure Enclave and comes back unchanged. Touches no Keychain.
    @Test func databaseKeyIsLockedAndUnlocked() throws {
        let key = Data((0..<32).map { _ in UInt8.random(in: 0...255) })
        let l = try Vault.lock(key)
        #expect(l.enclave != nil && !l.key.contains(key))
        #expect(try Vault.unlock(l) == key)
        var broken = l
        broken.key[20] ^= 1
        #expect(throws: (any Error).self) { try Vault.unlock(broken) }
    }
    /// UI-2: at least 4.5 to 1 in both modes, on every background the text appears on.
    @Test func contrast() {
        for dark in [false, true] {
            let look = NSAppearance(named: dark ? .darkAqua : .aqua)!
            look.performAsCurrentDrawingAppearance {
                var pairs = [(Theme.mainText, Theme.main), (Theme.needsText, Theme.needs), (Theme.needsText, Theme.selection), (Theme.needsText, Theme.reading), (Theme.markText, Theme.mark)]
                for t in [Theme.ink, Theme.ink2, Theme.ink3] { for b in [Theme.reading, Theme.list, Theme.selection] { pairs.append((t, b)) } }
                pairs += Theme.tints.map { ($0.text, $0.fill) }
                for (a, b) in pairs {
                    let (x, y) = (light(a), light(b)), ratio = (max(x, y) + 0.05) / (min(x, y) + 0.05)
                    #expect(ratio >= 4.5, "\(ratio) dark \(dark) \(a) \(b)")
                }
            }
        }
    }
    private func light(_ c: NSColor) -> Double {
        let s = c.usingColorSpace(.sRGB)!
        let l = [s.redComponent, s.greenComponent, s.blueComponent].map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
        return 0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    }
}

@Suite struct Reminders {
    @Test func onlyNewMailIsNews() {
        let now: Moment = 1_800_000_000_000
        func e(_ id: Int64, _ ago: Int64) -> Entry { Entry(message: id, date: now - ago, conversation: id) }
        let l = [e(12, 1000), e(5, 2000), e(13, 60_000), e(14, 90_000_000), e(15, 4_000_000)]
        #expect(Notifier.new(l, after: (10, now - 120_000), now: now).map(\.message) == [12, 13])
    }
    @Test func forgottenFile() {
        #expect(Writing.speaksOfFile("Please see the attached plan") && Writing.speaksOfFile("Attachment follows"))
        #expect(!Writing.speaksOfFile("She is a military attaché. No detachments."))
    }
}

@Suite struct OtherServices {
    private func tried(_ r: String?, _ s: String?, _ c: String?, wrong: Bool) -> Tried {
        let h = MailServer(host: "h", port: 1, protection: .tls, user: "u")
        return Tried(servers: Servers(address: "a@x.example", receiving: h, sending: h, calendars: nil, calendarUser: "u", aliases: []), receivingProblem: r, sendingProblem: s, calendarProblem: c, calendars: nil, wrongPassword: wrong)
    }
    @Test func oneWrongPasswordIsSaidOnce() {
        let no = "The name or the password was not accepted. The service says: "
        #expect(OtherAccount.words(tried(no + "A", no + "B", no + "C", wrong: true)) == [no + "A"])
        #expect(OtherAccount.words(tried(no + "A", "Too slow", nil, wrong: true)) == ["Receiving: \(no)A", "Sending: Too slow"])
        #expect(OtherAccount.words(tried(nil, no + "B", nil, wrong: true)) == ["Sending: \(no)B"])
    }
    @Test func addresses() {
        #expect(["ana@icloud.com", " ana@a.example "].allSatisfy(OtherAccount.isAddress))
        #expect(!["ana", "ana@", "@x.example", "ana@local", "a b@x.example", "a@b@c.example", "a@x."].contains(where: OtherAccount.isAddress))
    }
    /// The app keeps its mailbox until it ends, and work that is under way relies on that.
    private static var open: Mail?
    /// Every start but the first one is like this.
    @Test func opensAgainWithAccounts() throws {
        let f = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: f) }
        try FileManager.default.createDirectory(at: f, withIntermediateDirectories: true)
        let d = try #require(Demo(["INWATCH_DEMO": "a@x.example=http://127.0.0.1:1 microsoft:b@y.example=http://127.0.0.1:1", "INWATCH_DEMO_FOLDER": f.path]))
        final class Silent: Listener { func changed() {} }
        do {
            let c = try Core.open(path: f.appending(path: "mail.db").path, key: d.database(exists: false), testServers: d.servers, listener: Silent())
            _ = try c.addAccount(provider: "google", address: "a@x.example")
            _ = try c.addAccount(provider: "microsoft", address: "b@y.example")
        }
        let m = try Mail(folder: f, keys: d, testServers: d.servers)
        Self.open = m
        #expect(m.accounts.count == 2 && m.planner != nil)
    }
    /// Files can take longer to arrive than the person needs to press Send.
    @Test func sendingWaitsForFiles() async throws {
        _ = NSApplication.shared
        let f = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: f) }
        try FileManager.default.createDirectory(at: f, withIntermediateDirectories: true)
        let d = try #require(Demo(["INWATCH_DEMO": "a@x.example=http://127.0.0.1:1", "INWATCH_DEMO_FOLDER": f.path]))
        let m = try Mail(folder: f, keys: d, testServers: d.servers)
        Self.waiting = m
        let a = try m.core.addAccount(provider: "google", address: "a@x.example")
        func written() throws -> Writing {
            let who = Address(name: "", address: "a@x.example")
            let new = Draft(from: who, to: [who], cc: [], bcc: [], subject: "Files", text: "", html: "", inReplyTo: nil, references: [], thread: nil)
            return try #require(m.writing(try m.core.newDraft(account: a, draft: new)))
        }
        func state(_ w: Writing) throws -> Sending? { try m.core.outgoing(id: w.id)?.state }
        func slow(_ w: Writing) {
            m.arrivals.add(to: w.id) {
                try? await Task.sleep(for: .milliseconds(300))
                return (try? m.core.addFile(draft: w.id, name: "slow.txt", mime: "text/plain", contentId: nil, data: Data("a".utf8))) != nil
            }
        }
        func soon() async { try? await Task.sleep(for: .milliseconds(100)) }
        for closes in [false, true] {
            let w = try written()
            slow(w)
            // One that is there at once does not end the wait.
            m.arrivals.add(to: w.id) { true }
            async let sent = w.send()
            await soon()
            #expect(m.addsFiles)
            if closes { await w.close() }
            #expect(await sent)
            #expect(try state(w) == .queued && m.core.draftFiles(draft: w.id).count == 1 && m.writings[w.id] == nil && !m.addsFiles)
        }
        // Closed, opened again and changed: it stays with the new recipient, whether or not it is closed once more.
        for closes in [false, true] {
            let w = try written()
            slow(w)
            async let sent = w.send()
            await soon()
            await w.close()
            let again = try #require(m.writing(w.id))
            again.to = [Address(name: "", address: "right@x.example")]
            if closes { await again.close() } else { #expect(!again.sending && again.problem?.contains("not sent") == true) }
            #expect(await !sent)
            let o = try #require(try m.core.outgoing(id: w.id))
            #expect(o.state == .draft && (!closes || o.draft.to.map(\.address) == ["right@x.example"]))
            if closes { continue }
            #expect(await again.send())
            #expect(try m.core.outgoing(id: w.id)?.draft.to.map(\.address) == ["right@x.example"] && state(w) == .queued)
        }
        // The last save is still under way, and what it saves is not what the person sees any more.
        let edited = try written()
        slow(edited)
        async let old = edited.send()
        await soon()
        while edited.adding { await Task.yield() }
        edited.to = [Address(name: "", address: "right@x.example")]
        #expect(await !old)
        #expect(await edited.save())
        #expect(try m.core.outgoing(id: edited.id)?.draft.to.map(\.address) == ["right@x.example"] && state(edited) == .draft)
        // A file that the person adds after pressing Send needs another Send. One chosen before that does not.
        let file = f.appending(path: "file.txt")
        try Data("a".utf8).write(to: file)
        for chosen in [true, false] {
            let w = try written()
            slow(w)
            async let sent = w.send()
            await soon()
            w.attach([file], chosen: chosen)
            #expect(await sent == !chosen)
            await m.arrivals.done(w.id)
            #expect(try state(w) == (chosen ? .draft : .queued) && m.core.draftFiles(draft: w.id).count == 2)
            if chosen { #expect(await w.send()) }
        }
        // A file that arrives after its window was opened again shows in the new one.
        let first = try written()
        m.arrivals.add(to: first.id) { await soon(); first.attach([file]); return true }
        await first.close()
        let second = try #require(m.writing(first.id))
        #expect(second !== first && second.adding && second.attached.isEmpty)
        await m.arrivals.done(first.id)
        #expect(second.attached.map(\.name) == ["file.txt"] && !second.adding)
        await second.close()

        let w = try written()
        w.attach([f.appending(path: "missing.txt")])
        #expect(w.adding)
        #expect(await !w.send())
        #expect(try state(w) == .draft && w.problem?.contains("was not sent") == true && !m.addsFiles)
        // The person knows now, and can send it as it is.
        #expect(await w.send())
        #expect(try state(w) == .queued)
        // One that fails while the text is saved counts too.
        let late = try written()
        async let sent = late.send()
        while !late.sending { await Task.yield() }
        m.arrivals.add(to: late.id) { false }
        #expect(await !sent)
        #expect(try state(late) == .draft)
        // Its window is closed, so the person hears of it in the main window.
        m.problem = nil
        let unseen = try written()
        m.arrivals.add(to: unseen.id) { await soon(); await soon(); return false }
        async let lost = unseen.send()
        await soon()
        await unseen.close()
        #expect(await !lost)
        #expect(m.problem?.contains("not sent") == true && m.writings[unseen.id] == nil)

        // Only the time for Undo may be cut short.
        #expect(m.mayHurry(try #require(try m.core.outgoing(id: w.id))))
        let planned = try written()
        #expect(await planned.send(at: .now + 45_000))
        #expect(!m.mayHurry(try #require(try m.core.outgoing(id: planned.id))))
    }
    /// Until a page is there, WebKit says that its text is empty.
    @Test func aPageThatIsNotThereYetTakesNoText() async throws {
        _ = NSApplication.shared
        let f = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: f) }
        try FileManager.default.createDirectory(at: f, withIntermediateDirectories: true)
        let d = try #require(Demo(["INWATCH_DEMO": "a@x.example=http://127.0.0.1:1", "INWATCH_DEMO_FOLDER": f.path]))
        let m = try Mail(folder: f, keys: d, testServers: d.servers)
        Self.reading = m
        let a = try m.core.addAccount(provider: "google", address: "a@x.example"), who = Address(name: "", address: "a@x.example")
        func opened() throws -> (Writing, PageView) {
            let new = Draft(from: who, to: [who], cc: [], bcc: [], subject: "", text: "My words", html: "<div>My words</div>", inReplyTo: nil, references: [], thread: nil)
            let w = try #require(m.writing(try m.core.newDraft(account: a, draft: new))), p = PageView(script: Editor.script)
            p.frame = CGRect(x: 0, y: 0, width: 600, height: 400)
            w.show(on: p, inline: false)
            return (w, p)
        }
        func kept(_ w: Writing) throws -> Draft { try #require(try m.core.outgoing(id: w.id)).draft }
        for ms in [0, 1, 2, 5, 10, 20, 40, 80] {
            let (w, p) = try opened()
            if ms > 0 { try await Task.sleep(for: .milliseconds(ms)) }
            await w.close()
            #expect(try kept(w).text.contains("My words") && kept(w).html?.contains("My words") == true, "closed after \(ms) ms")
            withExtendedLifetime(p) {}
        }
        let (w, p) = try opened()
        #expect(await w.send())
        #expect(try kept(w).text.contains("My words") && kept(w).html?.contains("My words") == true)
        withExtendedLifetime(p) {}

        // A draft with nothing but a picture is not empty, whether its page was there or not. One with nothing at all is.
        for ms in [0, 1, 2, 5, 10, 20, 40, 80, 500] {
            for picture in [true, false] {
                let html = picture ? "<div><img src=\"cid:one@inwatch\"></div>" : Pages.empty
                let id = try m.core.newDraft(account: a, draft: Draft(from: who, to: [], cc: [], bcc: [], subject: "", text: "", html: html, inReplyTo: nil, references: [], thread: nil))
                if picture { _ = try m.core.addFile(draft: id, name: "picture.png", mime: "image/png", contentId: "one@inwatch", data: Data("a".utf8)) }
                let w = try #require(m.writing(id)), p = PageView(script: Editor.script)
                p.frame = CGRect(x: 0, y: 0, width: 600, height: 400)
                w.show(on: p, inline: false)
                if ms > 0 { try await Task.sleep(for: .milliseconds(ms)) }
                await w.close()
                #expect(try (m.core.outgoing(id: id) != nil) == picture, "picture \(picture), closed after \(ms) ms")
                #expect(try m.core.draftFiles(draft: id).count == (picture ? 1 : 0))
                withExtendedLifetime(p) {}
            }
        }

        // What is typed is still taken, also without any mark that `shades` looks for, and it survives the end of the page's process.
        let (typed, q) = try opened()
        while !q.ready { try await Task.sleep(for: .milliseconds(10)) }
        await q.run("document.body.innerHTML = '<div>New words</div>'")
        #expect(await typed.save())
        #expect(try kept(typed).text.contains("New words"))
        q.webViewWebContentProcessDidTerminate(q)
        while !q.ready || q.isLoading { try await Task.sleep(for: .milliseconds(10)) }
        try await Task.sleep(for: .milliseconds(200))
        #expect(await typed.save())
        #expect(try kept(typed).text.contains("New words") && !kept(typed).text.contains("My words"))
        // A page without that mark
        q.show("<!doctype html><body contenteditable>Plain words") { _ in nil }
        while !q.ready { try await Task.sleep(for: .milliseconds(10)) }
        #expect(await typed.save())
        #expect(try kept(typed).text.contains("Plain words"))
    }
    private static var reading: Mail?
    private static var waiting: Mail?
    @Test func registrationsBuiltIntoTheApp() throws {
        let f = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: f) }
        #expect(KeychainKeys.builtIn(.google, in: f) == nil)
        try FileManager.default.createDirectory(at: f.appending(path: "Registrations"), withIntermediateDirectories: true)
        try "id".write(to: f.appending(path: "Registrations/microsoft"), atomically: true, encoding: .utf8)
        #expect(KeychainKeys.builtIn(.microsoft, in: f) == "id" && KeychainKeys.builtIn(.google, in: f) == nil)
    }
    @Test func inTheDemo() throws {
        let d = try #require(Demo(["INWATCH_DEMO": "imap:c@z.example=imap://127.0.0.1:3/4 calendar:c@z.example=http://127.0.0.1:5", "INWATCH_DEMO_FOLDER": "/tmp/x"]))
        let s = try #require(d.found("c@z.example"))
        #expect(d.servers.isEmpty && s.receiving.port == 3 && s.sending.port == 4 && s.calendars == "http://127.0.0.1:5" && d.found("d@z.example") == nil)
    }
}

@Suite struct Demos {
    @Test func bothServices() throws {
        let d = try #require(Demo(["INWATCH_DEMO": "a@x.example=http://127.0.0.1:1 microsoft:b@y.example=http://127.0.0.1:2", "INWATCH_DEMO_FOLDER": "/tmp/x"]))
        #expect(d.servers == ["a@x.example": "http://127.0.0.1:1", "b@y.example": "http://127.0.0.1:2"] && d.microsoft == ["b@y.example"])
        #expect(d.server(.google) == "http://127.0.0.1:1" && d.server(.microsoft) == "http://127.0.0.1:2")
        #expect(Demo([:]) == nil)
    }
}

@Suite struct Colors {
    /// SwiftUI asks for colors on background threads too. If that ends the app, it ends these tests as well.
    @Test func onAnyThread() async {
        let c = Theme.ink
        #expect(await Task.detached { c.usingColorSpace(.sRGB) != nil }.value)
    }
}
