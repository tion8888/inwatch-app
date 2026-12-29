#if os(macOS)
import AppKit
import KokoroVoice
#else
import AVFoundation
import KokoroLite
import MediaPlayer
import UIKit
#endif
import Bridge
import NaturalLanguage
import ReadAloud
import SwiftUI

/// Reads one message aloud at a time and marks each word on its page.
@Observable final class Aloud {
    static let shared = Aloud()
    let reader = Reader()
    /// The message being read.
    private(set) var message: Int64?
    private(set) var download = Download.none
    /// Whether the text is one that Kokoro can read.
    private(set) var english = true
    /// The voice that made what is heard now, which is not always the chosen one.
    private(set) var using: Speaker?
    /// The voice takes long to start, as it does once after InWatch was updated.
    private(set) var slow = false

    enum Download: Equatable { case none, running, failed(String) }
    #if os(iOS)
    /// How much of the natural voice has arrived, from 0 to 1.
    private(set) var arrived = 0.0
    /// Why an Apple voice reads in place of the natural one.
    private(set) var trouble: String?
    #endif
    struct Speaker: Equatable { let id: String, name: String }

    @ObservationIgnored private weak var page: PageView?
    @ObservationIgnored private var pages: [Int64: Weak] = [:]
    @ObservationIgnored private var phrases: [Phrase] = []
    @ObservationIgnored private var language = "en"
    #if os(macOS)
    @ObservationIgnored private var kokoro: KokoroVoice?
    #else
    @ObservationIgnored private var kokoro: KokoroLite?
    @ObservationIgnored private var telling: Task<Void, Never>?
    @ObservationIgnored private var listens = false
    #endif
    @ObservationIgnored private var starting: Task<Void, Never>?
    @ObservationIgnored private var marking: Task<Void, Never>?
    @ObservationIgnored private var waiting: Task<Void, Never>?
    @ObservationIgnored private var unload: Task<Void, Never>?
    @ObservationIgnored private var shownPhrase: CGRect?
    private struct Weak { weak var page: PageView? }

    // MARK: Pages

    /// The page that shows a message, told each time it is drawn.
    func shows(_ m: Int64, on p: PageView) { if pages[m]?.page !== p { pages[m] = Weak(page: p) } }
    /// The page is about to show something else.
    func left(_ p: PageView) {
        pages = pages.filter { $0.value.page != nil && $0.value.page !== p }
        if page === p { stop() }
    }

    // MARK: Reading

    func toggle(_ m: Int64) { if message == m { stop() } else { start(m) } }
    func start(_ m: Int64) {
        stop()
        guard let p = pages[m]?.page else { return }
        (message, page) = (m, p)
        p.onEvent = { [weak self] kind, b in
            if kind == "aloud", let at = (b["at"] as? NSNumber)?.intValue { self?.jump(to: at) }
        }
        starting = Task {
            // The page may still be loading.
            var text: String?
            for _ in 0..<40 where text == nil {
                text = await p.run("return globalThis.aloud ? {text: aloud.read()} : null")?["text"]
                if text == nil { try? await Task.sleep(for: .milliseconds(50)) }
                if Task.isCancelled { return }
            }
            phrases = spokenPhrases(text: text ?? "").map { p in
                Phrase(words: p.words.map { Word(range: Int($0.start)..<Int($0.end), text: $0.text, spelled: $0.spelled) }, endsParagraph: p.endsParagraph)
            }
            language = Self.language(of: text ?? "")
            english = language == "en"
            speak(from: nil)
            watch()
        }
    }
    /// A few words are easily mistaken for another language, and then this Mac's own language is the better guess.
    static func language(of text: String) -> String {
        let r = NLLanguageRecognizer(), t = text.prefix(3000)
        r.processString(String(t))
        let own = Locale.preferredLanguages.first.map { String($0.prefix { $0 != "-" }) } ?? "en"
        guard let l = r.dominantLanguage, r.languageHypotheses(withMaximum: 1)[l] ?? 0 >= (t.count < 20 ? 0.9 : 0.5) else { return own }
        return l.rawValue
    }
    /// Play or pause. What was made by another voice than the one chosen since is not played again.
    func playOrPause() {
        if !reader.isGoing, message != nil, let v = voice(), let u = using, v.who != u { speakAgain() } else { reader.toggle() }
    }
    /// With the voice chosen now, from the same word, or from the start if the end was reached.
    private func speakAgain() { speak(from: reader.state == .ended ? nil : reader.word?.range.lowerBound) }
    func stop() {
        starting?.cancel()
        marking?.cancel()
        waiting?.cancel()
        slow = false
        reader.stop()
        if let p = page {
            p.onEvent = nil
            Task { await p.run("globalThis.aloud?.clear(); return null") }
        }
        (message, page, phrases, shownPhrase, using) = (nil, nil, [], nil, nil)
        #if os(iOS)
        quiet()
        #endif
        // The natural voice takes about 350 MB of memory and loads again in a second.
        guard kokoro != nil, unload == nil || unload!.isCancelled else { return }
        unload = Task {
            #if os(macOS)
            try? await Task.sleep(for: .seconds(120))
            #else
            try? await Task.sleep(for: .seconds(30))
            #endif
            guard !Task.isCancelled else { return }
            if message == nil, download != .running { kokoro = nil }
            unload = nil
        }
    }
    /// From the start, or from a word on the page.
    private func speak(from at: Int?) {
        guard !phrases.isEmpty else { return reader.start([], voice: Silence()) }
        #if os(iOS)
        // Invented mail is read without a sound. The simulator would be heard on the Mac.
        if ProcessInfo.processInfo.environment["INWATCH_DEMO"] != nil { reader.volume = 0 }
        #endif
        guard let v = voice() else { using = nil; return reader.start(phrases, voice: Silence()) }
        using = v.who
        #if os(iOS)
        trouble = nil
        takeSound()
        #endif
        reader.speed = speed
        var l = phrases
        if let at, let i = l.firstIndex(where: { $0.range.upperBound > at }) {
            let rest = l[i].words.filter { $0.range.upperBound > at }
            l = [Phrase(words: rest, endsParagraph: l[i].endsParagraph)] + l[(i + 1)...]
        }
        reader.start(l, voice: v.voice)
        unload?.cancel()
        waiting?.cancel()
        waiting = Task {
            slow = false
            try? await Task.sleep(for: .seconds(1.5))
            while !Task.isCancelled, reader.state == .preparing { slow = true; try? await Task.sleep(for: .milliseconds(100)) }
            if !Task.isCancelled { slow = false }
        }
    }
    /// A click on a word while reading.
    private func jump(to at: Int) {
        if let t = reader.time(of: at) { reader.seek(to: t) } else { speak(from: at) }
    }
    private struct Silence: Voice {
        func speak(_: Phrase) async throws -> Clip {
            #if os(macOS)
            throw VoiceError("This Mac has no voice for the language of this message. You can add one in System Settings, under Accessibility, Spoken Content.")
            #else
            throw VoiceError("This iPhone has no voice for the language of this message. You can add one in Settings, under Accessibility.")
            #endif
        }
    }

    /// Follows the reader, and shows only the newest word if the page is slower.
    private func watch() {
        marking = Task {
            var last: Word?
            while !Task.isCancelled {
                let w = reader.word
                if w != last {
                    last = w
                    await mark(w, reader.phrase)
                }
                try? await Task.sleep(for: .milliseconds(16))
            }
        }
    }
    private func mark(_ w: Word?, _ s: Phrase?) async {
        guard let p = page else { return }
        guard let w, let s else { return _ = await p.run("globalThis.aloud?.clear(); return null") }
        // The page was loaded again, for example to show its pictures, if it no longer knows the text.
        let r = await p.run("if (!globalThis.aloud) return null; if (!aloud.known()) aloud.read(); return aloud.mark(a, b, c, d)",
                            ["a": w.range.lowerBound, "b": w.range.upperBound, "c": s.range.lowerBound, "d": s.range.upperBound])
        guard !Task.isCancelled, let n = r?.compactMapValues(Double.init), let top = n["top"], let bottom = n["bottom"] else { return }
        follow(CGRect(x: 0, y: top, width: 10, height: max(1, bottom - top)), on: p)
    }
    /// Keeps the spoken line in view, unless the person has scrolled away from it.
    private func follow(_ line: CGRect, on p: PageView) {
        defer { shownPhrase = line }
        #if os(macOS)
        guard let scroll = p.enclosingScrollView ?? sequence(first: p as NSView, next: \.superview).compactMap({ $0 as? NSScrollView }).first, let all = scroll.documentView else { return }
        let seen = scroll.documentVisibleRect, r = all.convert(line, from: p)
        if let old = shownPhrase, !seen.intersects(all.convert(old, from: p).insetBy(dx: -5000, dy: -4)) { return }
        guard r.minY < seen.minY + 20 || r.maxY > seen.maxY - 40 else { return }
        let clip = scroll.contentView, y = min(max(0, r.minY - seen.height * 0.3), max(0, all.frame.height - seen.height))
        NSAnimationContext.runAnimationGroup { c in
            c.duration = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : 0.35
            clip.animator().setBoundsOrigin(NSPoint(x: clip.bounds.minX, y: y))
        }
        scroll.reflectScrolledClipView(clip)
        #else
        // The page does not scroll by itself. The screen around it does.
        guard let scroll = sequence(first: p as UIView, next: \.superview).dropFirst().compactMap({ $0 as? UIScrollView }).first, !scroll.isTracking, !scroll.isDecelerating else { return }
        let seen = scroll.bounds.inset(by: scroll.adjustedContentInset), r = scroll.convert(line, from: p)
        if let old = shownPhrase, !seen.intersects(scroll.convert(old, from: p).insetBy(dx: -5000, dy: -4)) { return }
        guard r.minY < seen.minY + 20 || r.maxY > seen.maxY - 40 else { return }
        let top = -scroll.adjustedContentInset.top, most = max(top, scroll.contentSize.height + scroll.adjustedContentInset.bottom - scroll.bounds.height)
        scroll.setContentOffset(CGPoint(x: scroll.contentOffset.x, y: min(max(top, r.minY - seen.height * 0.3 + top), most)), animated: !UIAccessibility.isReduceMotionEnabled)
        #endif
    }

    // MARK: Voice and speed

    private var store: Core? { Delegate.mail?.core }
    private(set) var changes = 0
    private func setting(_ n: String) -> String? { _ = changes; return store.flatMap { try? $0.setting(name: n) } ?? nil }
    private func set(_ n: String, _ v: String) { try? store?.setSetting(name: n, value: v); changes += 1 }

    var speed: Double {
        get { setting("aloud.speed").flatMap(Double.init) ?? 1 }
        set {
            let s = min(max((newValue * 10).rounded() / 10, Reader.speeds.lowerBound), Reader.speeds.upperBound)
            set("aloud.speed", String(s))
            reader.speed = s
        }
    }
    static var folder: URL {
        // A demo must not change the voices of the installed app.
        if let d = Demo() { return ProcessInfo.processInfo.environment["INWATCH_VOICES"].map { URL(filePath: $0) } ?? d.folder.appending(path: "Voices") }
        return .applicationSupportDirectory.appending(path: Vault.service).appending(path: "Voices")
    }
    #if os(macOS)
    var hasKokoro: Bool { _ = changes; return KokoroVoice.isInstalled(in: Self.folder) }
    #else
    var hasKokoro: Bool { _ = changes; return KokoroLite.isInstalled(in: Self.folder) && !distrusted }
    /// InWatch ended while the natural voice was at work, so it is not used until the person says so.
    var distrusted: Bool { _ = changes; return KokoroLite.endedTheApp(in: Self.folder) }
    func trustAgain() {
        KokoroLite.forgive(in: Self.folder)
        changes += 1
        if message != nil, !phrases.isEmpty { speakAgain() }
    }
    #endif
    /// "kokoro:name", "system:identifier", or empty for the most natural one.
    var chosen: String {
        get { setting("aloud.voice") ?? "" }
        set {
            set("aloud.voice", newValue)
            // Heard at once, also when the message has ended: what is made already has the old voice.
            if message != nil, !phrases.isEmpty { speakAgain() }
        }
    }
    private func voice() -> (voice: any Voice, who: Speaker)? {
        let c = chosen
        if english, hasKokoro, !c.hasPrefix("system:") {
            let name = c.hasPrefix("kokoro:") ? String(c.dropFirst(7)) : "af_heart"
            return (Named(voice: loaded, name: name), Speaker(id: "kokoro:" + name, name: Kokoro.choices.first { $0.id == name }?.name ?? name))
        }
        if c.hasPrefix("system:") {
            let id = String(c.dropFirst(7))
            if SystemVoice.choices(language: language).contains(where: { $0.id == id }), let v = SystemVoice(id: id) { return (v, Speaker(id: "system:" + v.id, name: v.name)) }
        }
        return SystemVoice.best(language: language).map { ($0, Speaker(id: "system:" + $0.id, name: $0.name)) }
    }
    #if os(macOS)
    private var loaded: KokoroVoice {
        if let k = kokoro { return k }
        let k = KokoroVoice(folder: Self.folder)
        kokoro = k
        return k
    }
    private struct Named: Voice {
        let voice: KokoroVoice, name: String
        func speak(_ p: Phrase) async throws -> Clip { try await voice.speak(p, as: name) }
    }
    func getKokoro() {
        guard download != .running else { return }
        download = .running
        Task {
            do {
                try await loaded.prepare()
                download = .none
                changes += 1
                if english, message != nil, reader.isGoing, !chosen.hasPrefix("system:") { speak(from: reader.word?.range.lowerBound) }
            } catch {
                kokoro = nil
                download = .failed(error.localizedDescription)
            }
        }
    }

    #else
    private var loaded: KokoroLite {
        if let k = kokoro { return k }
        let k = KokoroLite(folder: Self.folder)
        kokoro = k
        return k
    }
    /// If the natural voice cannot speak, for example because memory is short, an Apple voice goes on.
    private struct Named: Voice {
        let voice: KokoroLite, name: String
        func speak(_ p: Phrase) async throws -> Clip {
            do { return try await voice.speak(p, as: name) } catch {
                guard !(error is CancellationError), let other = SystemVoice.best(language: "en") else { throw error }
                let c = try await other.speak(p)
                await Aloud.shared.instead(other, error.localizedDescription)
                return c.at(rate: 24_000)
            }
        }
    }
    private func instead(_ v: SystemVoice, _ why: String) { if message != nil { (using, trouble) = (Speaker(id: "system:" + v.id, name: v.name), why) } }
    func getKokoro() {
        guard download != .running else { return }
        (download, arrived) = (.running, 0)
        Task {
            // Finishes also if another app is opened meanwhile, for as long as iOS allows. Otherwise the next try goes on from there.
            let more = UIApplication.shared.beginBackgroundTask()
            defer { UIApplication.shared.endBackgroundTask(more) }
            do {
                try await KokoroLite.download(to: Self.folder) { n in Task { @MainActor in Aloud.shared.arrived = max(Aloud.shared.arrived, n) } }
                download = .none
                changes += 1
                if english, message != nil, reader.isGoing, !chosen.hasPrefix("system:") { speak(from: reader.word?.range.lowerBound) }
            } catch { download = .failed(error.localizedDescription) }
        }
    }
    func removeKokoro() {
        guard download != .running else { return }
        kokoro = nil
        KokoroLite.remove(from: Self.folder)
        if chosen.hasPrefix("kokoro:") { set("aloud.voice", "") }
        changes += 1
        if message != nil, !phrases.isEmpty { speakAgain() }
    }

    /// Whether to say how to get a better voice from Apple. InWatch then uses it, but only while no voice was chosen.
    var hintsAtVoices: Bool {
        guard chosen.isEmpty, setting("aloud.hinted") == nil, let u = using, u.id.hasPrefix("system:") else { return false }
        return SystemVoice(id: String(u.id.dropFirst(7)))?.isBasic ?? false
    }
    func hinted() { set("aloud.hinted", "1") }

    // MARK: Sound on an iPhone

    /// Heard also when the phone is silent or locked. Other sound stops meanwhile.
    private func takeSound() {
        let s = AVAudioSession.sharedInstance()
        do {
            try s.setCategory(.playback, mode: .spokenAudio)
            try s.setActive(true)
        } catch { return }
        listen()
        telling?.cancel()
        telling = Task {
            var last: (going: Bool, duration: Double, speed: Double, position: Double, at: ContinuousClock.Instant)?
            while !Task.isCancelled {
                let now = (going: reader.isGoing, duration: reader.duration, speed: speed, position: reader.position, at: ContinuousClock.now)
                // The lock screen counts by itself, so it is told only what it cannot know, such as a skip.
                let known = last.map { l in
                    let passed = l.going ? (now.at - l.at) / .seconds(1) * l.speed : 0
                    return (l.going, l.duration, l.speed) == (now.going, now.duration, now.speed) && abs(l.position + passed - now.position) < 1.5
                } ?? false
                if !known {
                    last = now
                    // The lock screen can be seen by anyone, so it does not say which message it is.
                    MPNowPlayingInfoCenter.default().nowPlayingInfo = [
                        MPMediaItemPropertyTitle: "Reading a message", MPMediaItemPropertyPlaybackDuration: now.duration,
                        MPNowPlayingInfoPropertyElapsedPlaybackTime: now.position, MPNowPlayingInfoPropertyPlaybackRate: now.going ? now.speed : 0,
                    ]
                }
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
    }
    private func quiet() {
        guard telling != nil else { return }
        telling?.cancel()
        telling = nil
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
    private func pause() { if reader.isGoing { reader.toggle() } }
    /// Buttons on the lock screen and on headphones, calls, and headphones that are taken off.
    private func listen() {
        guard !listens else { return }
        listens = true
        let c = MPRemoteCommandCenter.shared()
        func on(_ command: MPRemoteCommand, _ run: @escaping @MainActor (Aloud) -> Void) {
            command.addTarget { @Sendable _ in
                Task { @MainActor in if Aloud.shared.message != nil { run(.shared) } }
                return .success
            }
        }
        (c.skipBackwardCommand.preferredIntervals, c.skipForwardCommand.preferredIntervals) = ([10], [10])
        on(c.playCommand) { if !$0.reader.isGoing { $0.playOrPause() } }
        on(c.pauseCommand) { $0.pause() }
        on(c.togglePlayPauseCommand) { $0.playOrPause() }
        on(c.skipBackwardCommand) { $0.reader.skip(-10) }
        on(c.skipForwardCommand) { $0.reader.skip(10) }
        let n = NotificationCenter.default
        KokoroLite.hide(UIApplication.shared.applicationState == .background, in: Self.folder)
        for (name, on) in [(UIApplication.didEnterBackgroundNotification, true), (UIApplication.willEnterForegroundNotification, false)] {
            n.addObserver(forName: name, object: nil, queue: .main) { _ in MainActor.assumeIsolated { KokoroLite.hide(on, in: Aloud.folder) } }
        }
        n.addObserver(forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { if Aloud.shared.message == nil { Aloud.shared.kokoro = nil } }
        }
        n.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { m in
            let began = m.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue
            if began { MainActor.assumeIsolated { Aloud.shared.pause() } }
        }
        n.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { m in
            let gone = m.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue
            if gone { MainActor.assumeIsolated { Aloud.shared.pause() } }
        }
    }
    #endif

    // MARK: In the page

    /// Runs apart from the page's own content and changes none of it. Marks are painted with the
    /// browser's highlight feature, so even a badly built message keeps its layout.
    static let script = """
    globalThis.aloud = (() => {
        let nodes = [], text = '', on = false;
        const quoted = '.gmail_quote, .gmail_quote_container, .yahoo_quoted, .moz-cite-prefix, .inwatch-quote, blockquote[type=cite], #divRplyFwdMsg, #divRplyFwdMsg ~ *, #appendonsend ~ *';
        const forwarded = e => /^[\\s-]*(begin )?forwarded message/i.test(e.textContent.slice(0, 200));
        const gather = all => {
            nodes = []; text = '';
            const gap = n => { if (text && !text.endsWith('\\n'.repeat(n))) text += '\\n'.repeat(n); };
            const walk = (e, pre) => {
                for (const n of e.childNodes) {
                    if (n.nodeType === 3) {
                        const s = pre ? n.data : n.data.replace(/[\\n\\r\\t]/g, ' ');
                        nodes.push({n, at: text.length});
                        text += s;
                    } else if (n.nodeType === 1) {
                        if (n.tagName === 'BR') { text += '\\n'; continue; }
                        if (/^(STYLE|SCRIPT|TITLE|HEAD|TEMPLATE|NOSCRIPT|SELECT|TEXTAREA)$/.test(n.tagName)) continue;
                        const c = getComputedStyle(n);
                        if (c.display === 'none' || c.visibility === 'hidden' || c.opacity === '0' || parseFloat(c.fontSize) < 2) continue;
                        if (c.overflowY === 'hidden' && (c.maxHeight === '0px' || c.height === '0px')) continue;
                        if (!all && n.matches(quoted) && !forwarded(n)) continue;
                        const block = !/^(inline|contents)/.test(c.display);
                        if (block) gap(2);
                        walk(n, /^(pre|break-spaces)/.test(c.whiteSpace));
                        if (block) gap(2);
                    }
                }
            };
            walk(document.body, /^pre/.test(getComputedStyle(document.body).whiteSpace));
            if (!all) {
                // Earlier messages in plain text. Spaces keep every position the same.
                const blank = s => s.replace(/[^\\n]/g, ' ');
                text = text.replace(/^[^\\n]*wrote:[ \\t]*\\n(?=\\s*>)/gm, blank).replace(/^[ \\t]*>.*$/gm, blank)
                    .replace(/^-{2,} ?Original Message ?-{2,}[^]*$/m, blank);
            }
            return /[\\p{L}\\p{N}]/u.test(text);
        };
        const place = at => {
            let lo = 0, hi = nodes.length - 1;
            while (lo < hi) { const m = (lo + hi + 1) >> 1; if (nodes[m].at <= at) lo = m; else hi = m - 1; }
            return nodes[lo] && {n: nodes[lo].n, i: Math.min(Math.max(0, at - nodes[lo].at), nodes[lo].n.length)};
        };
        const range = (a, b) => {
            const s = place(a), e = place(b - 1), r = new Range();
            r.setStart(s.n, s.i); r.setEnd(e.n, Math.min(e.i + 1, e.n.length));
            return r;
        };
        const phrases = new Highlight(), words = new Highlight(), sheet = new CSSStyleSheet();
        let phrase = '';
        words.priority = 1;
        sheet.replaceSync('::highlight(inwatch-phrase){background-color:light-dark(#FFF3C9,#4A3B12);color:light-dark(#17202E,#FFFFFF)}::highlight(inwatch-word){background-color:light-dark(#FFC93C,#E0A200);color:#17202E}');
        document.addEventListener('click', ev => {
            if (!on || ev.target.closest?.('a') || !getSelection().isCollapsed) return;
            const r = document.caretRangeFromPoint(ev.clientX, ev.clientY), k = r && nodes.find(x => x.n === r.startContainer);
            if (k) tell('aloud', {at: k.at + r.startOffset});
        });
        return {
            read() { gather(false) || gather(true); return text; },
            known: () => nodes.length > 0 && nodes[0].n.isConnected,
            mark(a, b, c, d) {
                if (!nodes.length) return null;
                on = true;
                if (!document.adoptedStyleSheets.includes(sheet)) document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
                const word = range(a, b), key = c + ' ' + d;
                // Emptied first, because WebKit leaves the old mark on the screen when it is only replaced.
                if (key !== phrase) { phrases.clear(); phrases.add(range(c, d)); phrase = key; }
                words.clear(); words.add(word);
                CSS.highlights.set('inwatch-phrase', phrases);
                CSS.highlights.set('inwatch-word', words);
                const r = word.getBoundingClientRect();
                return {top: String(r.top + scrollY), bottom: String(r.bottom + scrollY), word: word.toString()};
            },
            clear() { on = false; phrase = ''; phrases.clear(); words.clear(); CSS.highlights.delete('inwatch-phrase'); CSS.highlights.delete('inwatch-word'); },
        };
    })();

    """
}

#if os(macOS)
// MARK: Controls

/// Starts or stops reading one message.
struct AloudButton: View {
    let message: Int64
    /// With its name written out, beside Reply.
    var named = false
    private var aloud: Aloud { .shared }
    var body: some View {
        let on = aloud.message == message, icon = Image(systemName: on ? "speaker.slash" : "speaker.wave.2")
        Button { aloud.toggle(message) } label: {
            if named {
                HStack { icon; Text(on ? "Stop reading" : "Read aloud") }
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.line) }.contentShape(.rect)
            } else { icon.font(.system(size: 15)).frame(width: 28, height: 24).contentShape(.rect) }
        }
            .buttonStyle(.plain).foregroundStyle(Color.ink2).help(on ? "Stop reading aloud" : "Read aloud").accessibilityLabel(on ? "Stop reading aloud" : "Read aloud")
    }
}

/// Above the conversation while a message is read.
struct AloudBar: View {
    private var aloud: Aloud { .shared }
    private var reader: Reader { aloud.reader }
    @State private var speeds = false
    @State private var dragged: Double?

    var body: some View {
        if aloud.message != nil {
            VStack(spacing: 8) {
                HStack(spacing: 14) {
                    HStack(spacing: 6) {
                        control("gobackward.10", "Back 10 seconds") { reader.skip(-10) }
                        control(reader.isGoing ? "pause.fill" : "play.fill", reader.isGoing ? "Pause" : "Play", size: 18) { aloud.playOrPause() }
                        control("goforward.10", "Skip 10 seconds") { reader.skip(10) }
                    }
                    progress
                    Button { speeds.toggle() } label: { Text(Self.times(aloud.speed)).monospacedDigit().frame(minWidth: 40) }
                        .help("Speed").accessibilityLabel("Speed, \(Self.times(aloud.speed))")
                        .popover(isPresented: $speeds, arrowEdge: .bottom) { SpeedPicker() }
                    Menu { VoiceItems() } label: { Label(aloud.using?.name ?? "Voice", systemImage: "person.wave.2").labelStyle(.titleAndIcon) }
                        .menuIndicator(.hidden).fixedSize().help("Voice").accessibilityLabel("Voice, \(aloud.using?.name ?? "none")")
                    control("xmark", "Stop reading aloud", size: 12) { aloud.stop() }
                }
                note
            }
            .font(.system(size: 13)).padding(.horizontal, 20).padding(.vertical, 10)
            .background(Color(nsColor: Theme.list)).overlay(alignment: .bottom) { Divider() }
            .accessibilityElement(children: .contain).accessibilityLabel("Read aloud")
        }
    }
    static func times(_ s: Double) -> String { s.formatted(.number.precision(.fractionLength(0...1))) + "×" }
    private func control(_ icon: String, _ name: String, size: CGFloat = 16, _ act: @escaping () -> Void) -> some View {
        Button(action: act) { Image(systemName: icon).font(.system(size: size)).frame(width: 30, height: 28).contentShape(.rect) }
            .buttonStyle(.plain).help(name).accessibilityLabel(name)
    }
    private var progress: some View {
        HStack(spacing: 8) {
            Slider(value: Binding { dragged ?? min(reader.position, reader.duration) } set: { dragged = $0 }, in: 0...max(reader.duration, 0.1)) { editing in
                if !editing, let d = dragged { reader.seek(to: d); dragged = nil }
            }
            .controlSize(.small).accessibilityLabel("Position")
            // At the chosen speed, as a clock on the wall would show.
            Text("\(Self.clock((dragged ?? reader.position) / aloud.speed)) / \(reader.complete ? "" : "~")\(Self.clock(reader.duration / aloud.speed))")
                .monospacedDigit().font(.system(size: 12)).foregroundStyle(Color.ink2).fixedSize()
        }
    }
    static func clock(_ s: Double) -> String { Duration.seconds(max(0, s)).formatted(.time(pattern: .minuteSecond)) }

    @ViewBuilder private var note: some View {
        if case .failed(let e) = reader.state {
            Label(e, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText).frame(maxWidth: .infinity, alignment: .leading)
        } else if reader.state == .ended, reader.duration == 0 {
            Text("This message has no text to read.").foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading)
        } else if aloud.slow, aloud.hasKokoro {
            HStack { ProgressView().controlSize(.small); Text("Getting the voice ready. This takes longer once after an update.") }
                .font(.system(size: 12)).foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading)
        } else if !aloud.english, aloud.chosen.hasPrefix("kokoro:"), let u = aloud.using {
            Text("The voice you chose reads only English. \(u.name) reads this message.")
                .font(.system(size: 12)).foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading)
        } else if aloud.english, !aloud.hasKokoro {
            HStack {
                switch aloud.download {
                case .none: Text("A more natural voice is free and runs on this Mac. It is a download of about 240 MB.")
                case .running: ProgressView().controlSize(.small); Text("Getting the natural voice. Reading goes on with the Mac's own voice.")
                case .failed(let e): Text("The natural voice could not be downloaded. \(e)")
                }
                Spacer()
                if aloud.download != .running { Button(aloud.download == .none ? "Download" : "Try Again") { aloud.getKokoro() } }
            }
            .font(.system(size: 12)).foregroundStyle(Color.ink2)
        }
    }
}

private struct SpeedPicker: View {
    private var aloud: Aloud { .shared }
    var body: some View {
        VStack(spacing: 10) {
            HStack {
                Text("0.5×")
                Slider(value: Binding { aloud.speed } set: { aloud.speed = $0 }, in: Reader.speeds, step: 0.1).labelsHidden().accessibilityLabel("Speed")
                Text("3×")
            }
            HStack { ForEach([0.75, 1, 1.2, 1.5, 2, 3], id: \.self) { s in Button(AloudBar.times(s == 0.75 ? 0.8 : s)) { aloud.speed = s == 0.75 ? 0.8 : s } } }
        }
        .font(.system(size: 12)).monospacedDigit().padding(14).frame(width: 340)
    }
}

/// The voices to choose from, for the player's menu and the settings.
struct VoiceItems: View {
    private var aloud: Aloud { .shared }
    var body: some View {
        Picker("Voice", selection: Binding { aloud.chosen } set: { aloud.chosen = $0 }) {
            Text("Most natural available").tag("")
            if aloud.hasKokoro {
                Section("Natural (Kokoro, English)") { ForEach(KokoroVoice.choices) { Text("\($0.name), \($0.about)").tag("kokoro:\($0.id)") } }
            }
            Section("From macOS") { ForEach(SystemVoice.choices(language: Self.language).prefix(12)) { Text("\($0.name), \(Self.place($0.language))").tag("system:\($0.id)") } }
        }
        .pickerStyle(.inline)
    }
    private static var language: String { Locale.preferredLanguages.first ?? "en-US" }
    private static func place(_ l: String) -> String { Locale.current.localizedString(forIdentifier: l) ?? l }
}

/// Never dimmed, for the reason given at the Message menu.
struct AloudMenu: View {
    let mail: Mail
    private var aloud: Aloud { .shared }
    var body: some View {
        Button(aloud.message != nil ? "Stop Reading Aloud" : "Read Aloud") {
            if aloud.message != nil { aloud.stop() } else if let m = mail.opened?.messages.last?.id { aloud.start(m) }
        }
        .keyboardShortcut("r", modifiers: [.command, .option])
        Button(aloud.reader.isGoing ? "Pause Reading" : "Continue Reading") { aloud.playOrPause() }.keyboardShortcut("k", modifiers: [.command, .option])
        Button("Back 10 Seconds") { aloud.reader.skip(-10) }.keyboardShortcut("j", modifiers: [.command, .option])
        Button("Skip 10 Seconds") { aloud.reader.skip(10) }.keyboardShortcut("l", modifiers: [.command, .option])
        Button("Read Faster") { aloud.speed += 0.1 }
        Button("Read Slower") { aloud.speed -= 0.1 }
    }
}
#endif
