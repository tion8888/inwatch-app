import Foundation
@testable import KokoroVoice
@testable import ReadAloud
import Testing

/// A tone for each word, a tenth of a second long.
struct Beeper: Voice {
    var wait = Duration.zero
    var broken = false
    func speak(_ p: Phrase) async throws -> Clip {
        try await Task.sleep(for: wait)
        if broken { throw VoiceError("Broken") }
        let rate = 24_000.0, each = 2400
        let s = (0..<(p.words.count * each)).map { Float(sin(Double($0) * 0.1)) * 0.5 }
        return Clip(samples: s, rate: rate, starts: p.words.indices.map { ($0, Double($0) * 0.1) })
    }
}
private func text(_ phrases: Int, words: Int = 10) -> [Phrase] {
    (0..<phrases).map { p in
        Phrase(words: (0..<words).map { w in let s = (p * words + w) * 5; return Word(range: s..<s + 4, text: "word", spelled: "word") }, endsParagraph: false)
    }
}
func phrase(_ s: String) -> Phrase {
    var at = 0
    return Phrase(words: s.split(separator: " ").map { w in defer { at += w.utf16.count + 1 }; return Word(range: at..<at + w.utf16.count, text: String(w), spelled: String(w)) }, endsParagraph: true)
}

@Suite struct Timing {
    @Test func missingWordsArePlacedBetweenTheirNeighbors() {
        let l = Clip.complete([0: 1, 3: 4], lengths: [2, 2, 2, 4, 0, 4], total: 8)
        #expect(l.map(\.word) == [0, 1, 2, 3, 5])
        for (a, b) in zip(l.map(\.at), [1, 2, 3, 4, 6] as [Double]) { #expect(abs(a - b) < 0.001) }
    }
    @Test func nothingKnown() {
        #expect(Clip.complete([:], lengths: [], total: 1).isEmpty)
        #expect(Clip.complete([:], lengths: [1, 3], total: 4).map(\.at) == [0, 1])
    }
    @Test func silenceIsEvened() {
        let c = Clip(samples: [Float](repeating: 0, count: 1000) + [Float](repeating: 0.5, count: 1000) + [Float](repeating: 0, count: 5000), rate: 1000, starts: [(0, 1), (1, 1.5)])
            .evened(pause: 0.3)
        #expect(abs(c.samples.count - 1410) < 5)
        #expect(abs(c.starts[0].at - 0.03) < 0.001 && abs(c.starts[1].at - 0.53) < 0.001)
    }
    @Test func anotherRateKeepsTheSound() {
        let c = Clip(samples: (0..<22_050).map { Float(sin(Double($0) / 22_050 * 440 * 2 * .pi)) }, rate: 22_050, starts: [(0, 0.5)]).at(rate: 24_000)
        #expect(abs(c.samples.count - 24_000) < 3 && c.rate == 24_000 && c.starts[0].at == 0.5)
        #expect(c.samples.indices.allSatisfy { abs(c.samples[$0] - Float(sin(Double($0) / 24_000 * 440 * 2 * .pi))) < 0.01 })
    }
    @Test func timelineFindsWords() {
        var t = Timeline()
        let c = Clip(samples: [Float](repeating: 0, count: 100), rate: 100, starts: [(0, 0.1), (2, 0.5)])
        t.add(c, phrase: 0)
        t.add(c, phrase: 1)
        #expect(t.word(at: 0)! == (0, 0))
        #expect(t.word(at: 0.6)! == (0, 2))
        #expect(t.word(at: 1.2)! == (1, 0))
        #expect(t.word(at: 2) == nil)
    }
    @Test func kokoroSoundsBecomeWords() {
        // Start, two sounds, a space, one sound, end and start of the next part, one sound, end.
        let l = Kokoro.starts(ids: [0, 50, 51, 16, 52, 0, 0, 53, 0], frames: [10, 2, 3, 1, 4, 5, 5, 2, 9], perFrame: 0.1)
        for (a, b) in zip(l, [1.0, 1.6, 3.0]) { #expect(abs(a - b) < 0.001) }
        #expect(l.count == 3)
        #expect(Kokoro.match(["one two", "", "three"], l) == [0: l[0], 2: l[2]])
        #expect(Kokoro.match(["one", "", "three"], l) == [0: l[0]])
    }
}

@MainActor @Suite(.serialized) struct Playing {
    private func quiet() -> Reader { let r = Reader(); r.volume = 0; return r }
    private func until(_ what: String, _ seconds: Double = 5, _ ok: () -> Bool) async throws {
        let end = Date.now.addingTimeInterval(seconds)
        while !ok() { try #require(Date.now < end, "\(what)"); try await Task.sleep(for: .milliseconds(5)) }
    }

    @Test func readsEveryWordInOrderAndEnds() async throws {
        let r = quiet()
        var seen: [Int] = []
        r.speed = 2
        r.start(text(3), voice: Beeper())
        try await until("end", 6) {
            if let w = r.word?.range.lowerBound, seen.last != w { seen.append(w) }
            return r.state == .ended
        }
        #expect(seen == (0..<30).map { $0 * 5 })
        #expect(abs(r.position - r.duration) < 0.01 && r.complete)
    }
    @Test func pausesSkipsAndSeeks() async throws {
        let r = quiet()
        r.start(text(60), voice: Beeper())
        try await until("start") { r.state == .playing && r.position > 0.2 }
        r.skip(10)
        #expect(r.position > 10 && r.position < 11)
        r.toggle()
        #expect(r.state == .paused)
        let at = r.position
        try await Task.sleep(for: .milliseconds(200))
        #expect(r.position == at)
        r.skip(-10)
        #expect(r.state == .paused && abs(r.position - (at - 10)) < 0.01)
        r.skip(-10)
        #expect(r.position == 0 && r.word?.range.lowerBound == 0)
        r.toggle()
        try await until("play on") { r.position > 0.2 }
        r.seek(to: 1e6)
        try await until("the end") { r.state == .ended }
        r.skip(-10)
        #expect(r.state == .playing && r.duration - r.position > 9)
        r.stop()
        #expect(r.state == .idle && r.word == nil)
    }
    @Test func speedChangesHowFastTimePasses() async throws {
        let r = quiet()
        r.start(text(60), voice: Beeper())
        try await until("start") { r.state == .playing && r.position > 0.3 }
        for s in [0.5, 1, 3] {
            r.speed = s
            try await Task.sleep(for: .milliseconds(300))
            let (p, t) = (r.position, Date.now)
            try await Task.sleep(for: .milliseconds(1500))
            let real = (r.position - p) / Date.now.timeIntervalSince(t)
            #expect(abs(real - s) < s * 0.12, "\(s) was \(real)")
        }
        r.speed = 9
        #expect(r.speed == 3)
    }
    @Test func waitsForASlowVoice() async throws {
        let r = quiet()
        r.start(text(4, words: 3), voice: Beeper(wait: .milliseconds(900)))
        #expect(r.state == .preparing)
        r.skip(1)
        var waited = false
        try await until("end", 8) { if r.state == .preparing, r.position > 0.5 { waited = true }; return r.state == .ended }
        #expect(waited)
    }
    @Test func pausedWhileWaitingStaysPaused() async throws {
        let r = quiet()
        r.start(text(2), voice: Beeper(wait: .milliseconds(200)))
        r.toggle()
        #expect(!r.isGoing)
        try await until("made") { r.state == .paused }
        try await Task.sleep(for: .milliseconds(400))
        #expect(r.state == .paused && r.position == 0)
    }
    @Test func aBrokenVoiceIsReported() async throws {
        let r = quiet()
        r.start(text(2), voice: Beeper(broken: true))
        try await until("failure") { r.state == .failed("Broken") }
    }
    @Test func aNewReadingReplacesTheOld() async throws {
        let r = quiet()
        r.start(text(5), voice: Beeper(wait: .milliseconds(100)))
        r.start(text(1, words: 2), voice: Beeper())
        try await until("end") { r.state == .ended }
        try await Task.sleep(for: .milliseconds(300))
        #expect(r.state == .ended && r.duration < 0.6)
    }
}

func check(_ c: Clip, _ p: Phrase) {
    #expect(c.starts.count == p.words.count)
    #expect(zip(c.starts, c.starts.dropFirst()).allSatisfy { $0.at < $1.at })
    #expect(c.starts.last!.at < Double(c.samples.count) / c.rate)
    // After the comma there is a silence, and the next word must start where the sound does.
    let n = p.words.firstIndex { $0.text.hasSuffix(",") }! + 1
    let at = Int(c.starts[n].at * c.rate), step = Int(c.rate / 100)
    func loud(_ i: Int) -> Bool { (i..<min(i + step, c.samples.count)).contains { abs(c.samples[$0]) > 0.02 } }
    let from = stride(from: at - 30 * step, to: at + 30 * step, by: step).filter { !loud($0) }.min { abs($0 - at) < abs($1 - at) }
    let onset = from.map { s in stride(from: s, to: s + 40 * step, by: step).first(where: loud) ?? s }
    print("word \(n) marked at \(c.starts[n].at), sound from \(onset.map { Double($0) / c.rate } ?? -1)")
    #expect(onset != nil && abs(Double(onset! - at)) / c.rate < 0.12)
}

@Suite struct Voices {
    private let sentence = phrase("When the meeting was finally over, Peter carried both of the boxes back to the car.")

    @Test func system() async throws {
        let l = SystemVoice.choices(language: "en-US")
        print("System voices:", l.prefix(4).map { "\($0.name) \($0.quality)" })
        let v = try #require(SystemVoice.best(language: "en-US"))
        check(try await v.speak(sentence), sentence)
    }
    /// Set KOKORO_FOLDER to a folder that has the model, or that may receive it.
    @Test(.enabled(if: ProcessInfo.processInfo.environment["KOKORO_FOLDER"] != nil)) func kokoro() async throws {
        let v = KokoroVoice(folder: URL(filePath: ProcessInfo.processInfo.environment["KOKORO_FOLDER"]!))
        try await v.prepare()
        for c in KokoroVoice.choices {
            await v.use(voice: c.id)
            let t = Date.now
            let clip = try await v.speak(sentence)
            print(c.name, "took", Date.now.timeIntervalSince(t), "for", Double(clip.samples.count) / clip.rate)
            check(clip, sentence)
        }
        #expect(KokoroVoice.isInstalled(in: URL(filePath: ProcessInfo.processInfo.environment["KOKORO_FOLDER"]!)))
    }
}
