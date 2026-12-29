@preconcurrency import AVFoundation

/// A voice that came with the system or was downloaded in its settings. Siri's own voices are not
/// offered to apps.
public final class SystemVoice: Voice, @unchecked Sendable {
    // Used only from `speak`, which the reader calls one at a time.
    private let synthesizer = AVSpeechSynthesizer()
    private let voice: AVSpeechSynthesisVoice
    public var id: String { voice.identifier }
    public var name: String { voice.name }
    /// One of the small voices every device comes with.
    public var isBasic: Bool { voice.quality == .default }

    public init?(id: String) {
        guard let v = AVSpeechSynthesisVoice(identifier: id) else { return nil }
        voice = v
    }

    public struct Choice: Sendable, Identifiable, Equatable {
        public let id: String, name: String, language: String
        /// 1 is basic, 2 enhanced and 3 premium.
        public let quality: Int
    }
    /// The most natural first. Leaves out joke voices and the old robotic ones.
    public static func choices(language: String) -> [Choice] {
        let base = language.prefix { $0 != "-" }.lowercased(), here = Locale.current.region?.identifier ?? ""
        return AVSpeechSynthesisVoice.speechVoices()
            .filter { v in
                v.language.prefix { $0 != "-" }.lowercased() == base && !v.voiceTraits.contains(.isNoveltyVoice) && !v.voiceTraits.contains(.isPersonalVoice)
                    && !v.identifier.contains("eloquence") && !v.identifier.hasPrefix("com.apple.speech.synthesis")
            }
            .map { Choice(id: $0.identifier, name: $0.name, language: $0.language, quality: $0.quality.rawValue) }
            .sorted { a, b in
                if a.quality != b.quality { return a.quality > b.quality }
                let (x, y) = (a.language.hasSuffix(here), b.language.hasSuffix(here))
                return x == y ? a.name < b.name : x
            }
    }
    public static func best(language: String) -> SystemVoice? { choices(language: language).lazy.compactMap { SystemVoice(id: $0.id) }.first }

    /// What the callbacks collect. They arrive on a thread of the system's choosing.
    private final class Take: @unchecked Sendable {
        private let lock = NSLock()
        private var samples: [Float] = [], rate = 0.0, bytes = 4, marks: [(NSRange, Int)] = []
        private var done: CheckedContinuation<Void, any Error>?
        init(_ c: CheckedContinuation<Void, any Error>) { done = c }

        func hear(_ b: AVAudioBuffer) {
            guard let b = b as? AVAudioPCMBuffer else { return }
            guard b.frameLength > 0 else { return finish() }
            lock.withLock {
                rate = b.format.sampleRate
                bytes = Int(b.format.streamDescription.pointee.mBytesPerFrame)
                let n = Int(b.frameLength)
                if let p = b.floatChannelData { samples += UnsafeBufferPointer(start: p[0], count: n) }
                else if let p = b.int16ChannelData { samples += UnsafeBufferPointer(start: p[0], count: n).map { Float($0) / 32768 } }
            }
        }
        func mark(_ l: [AVSpeechSynthesisMarker]) {
            lock.withLock { marks += l.filter { $0.mark == .word }.map { ($0.textRange, Int($0.byteSampleOffset)) } }
        }
        func finish(_ e: (any Error)? = nil) {
            let c = lock.withLock { let c = done; done = nil; return c }
            if let e { c?.resume(throwing: e) } else { c?.resume() }
        }
        var result: (samples: [Float], rate: Double, marks: [(NSRange, Double)]) {
            lock.withLock { (samples, rate, marks.map { ($0.0, Double($0.1 / bytes) / max(rate, 1)) }) }
        }
    }

    public func speak(_ phrase: Phrase) async throws -> Clip {
        // The voice sees shortened addresses, so its positions are not the page's.
        var text = "", ends: [Int] = [], before: Word?
        for w in phrase.words {
            if !w.text.isEmpty {
                if let b = before, b.range.upperBound < w.range.lowerBound { text += " " }
                text += w.text
                before = w
            }
            ends.append(text.utf16.count)
        }
        let u = AVSpeechUtterance(string: text)
        u.voice = voice
        var take: Take?
        try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, any Error>) in
            let t = Take(c)
            take = t
            synthesizer.write(u) { t.hear($0) } toMarkerCallback: { t.mark($0) }
            // The system sometimes never answers.
            DispatchQueue.global().asyncAfter(deadline: .now() + 20) { t.finish(VoiceError("The system's voice did not answer.")) }
        }
        let r = take!.result
        guard !r.samples.isEmpty else { throw VoiceError("The system's voice made no sound.") }
        var known: [Int: Double] = [:]
        for (range, at) in r.marks {
            guard let w = ends.firstIndex(where: { $0 > range.location }), known[w] == nil else { continue }
            known[w] = at
        }
        let total = Double(r.samples.count) / r.rate
        return Clip(samples: r.samples, rate: r.rate, starts: Clip.complete(known, lengths: phrase.words.map(\.text.count), total: total))
    }
}
