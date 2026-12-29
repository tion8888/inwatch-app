import Foundation

/// A word on the page and how it is said. `range` counts UTF-16 units of the page's text.
public struct Word: Sendable, Equatable {
    public let range: Range<Int>
    /// For voices that read figures by themselves. Empty if nothing is said.
    public let text: String
    /// In plain English words, for voices that only know words.
    public let spelled: String
    public init(range: Range<Int>, text: String, spelled: String) { (self.range, self.text, self.spelled) = (range, text, spelled) }
}

/// A sentence, or part of a long one. Voices speak one at a time.
public struct Phrase: Sendable, Equatable {
    public let words: [Word]
    public let endsParagraph: Bool
    public init(words: [Word], endsParagraph: Bool) { (self.words, self.endsParagraph) = (words, endsParagraph) }
    public var range: Range<Int> { (words.first?.range.lowerBound ?? 0)..<(words.last?.range.upperBound ?? 0) }
    var letters: Int { words.reduce(0) { $0 + $1.spelled.count + 1 } }
}

/// Spoken audio, with the moment each word starts.
public struct Clip: Sendable {
    public var samples: [Float]
    public var rate: Double
    /// In order, in seconds. Words that are not said are left out.
    public var starts: [(word: Int, at: Double)]
    public init(samples: [Float], rate: Double, starts: [(word: Int, at: Double)]) { (self.samples, self.rate, self.starts) = (samples, rate, starts) }

    /// The same sound with another number of samples each second. One reading has to keep to one rate.
    public func at(rate to: Double) -> Clip {
        guard to != rate, samples.count > 1 else { return self }
        let step = rate / to, n = Int(Double(samples.count - 1) / step)
        return Clip(samples: (0..<n).map { i in
            let x = Double(i) * step, k = Int(x), f = Float(x - Double(k))
            return samples[k] * (1 - f) + samples[k + 1] * f
        }, rate: to, starts: starts)
    }

    /// Voices differ in how much silence they leave around a phrase, so it is replaced by an even pause.
    func evened(pause: Double) -> Clip {
        let loud: Float = 0.004
        guard let first = samples.firstIndex(where: { abs($0) > loud }), let last = samples.lastIndex(where: { abs($0) > loud }) else { return self }
        let from = max(0, first - Int(rate * 0.03)), to = min(samples.count, last + Int(rate * 0.08))
        let cut = Double(from) / rate, length = Double(to - from) / rate
        return Clip(samples: samples[from..<to] + [Float](repeating: 0, count: Int(pause * rate)), rate: rate,
                    starts: starts.map { ($0.word, min(max(0, $0.at - cut), length)) })
    }

    /// Start times for every word that is said, when a voice reports only some of them. The rest are
    /// placed between their neighbors by their length.
    public static func complete(_ known: [Int: Double], lengths: [Int], total: Double) -> [(word: Int, at: Double)] {
        let said = lengths.indices.filter { lengths[$0] > 0 }
        var out: [(word: Int, at: Double)] = [], i = 0, at = 0.0
        while i < said.count {
            if let t = known[said[i]] { at = max(at, t) }
            var j = i + 1
            while j < said.count, known[said[j]] == nil { j += 1 }
            let end = max(at, j < said.count ? known[said[j]]! : total)
            let all = Double(said[i..<j].reduce(0) { $0 + lengths[$1] })
            for k in i..<j {
                out.append((said[k], at))
                at += (end - (out[out.count - (k - i) - 1].at)) * Double(lengths[said[k]]) / all
            }
            at = end
            i = j
        }
        return out
    }
}

/// Anything that can speak. Add a voice by implementing this.
public protocol Voice: Sendable {
    func speak(_ phrase: Phrase) async throws -> Clip
}

public struct VoiceError: LocalizedError {
    public let errorDescription: String?
    public init(_ s: String) { errorDescription = s }
}
