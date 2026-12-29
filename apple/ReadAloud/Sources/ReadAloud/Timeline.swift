import Foundation

/// The speech made so far, as one line of time that can be searched. Times are at normal speed.
struct Timeline {
    struct Piece {
        let phrase: Int, start: Double, end: Double
        /// Times count from the start of everything.
        let words: [(word: Int, at: Double)]
        let samples: [Float]
    }
    private(set) var pieces: [Piece] = []
    private(set) var rate = 0.0
    var end: Double { pieces.last?.end ?? 0 }

    mutating func add(_ c: Clip, phrase: Int) {
        if rate == 0 { rate = c.rate }
        let start = end
        pieces.append(Piece(phrase: phrase, start: start, end: start + Double(c.samples.count) / rate, words: c.starts.map { ($0.word, start + $0.at) }, samples: c.samples))
    }
    func piece(at t: Double) -> Int? {
        var (low, high) = (0, pieces.count)
        while low < high {
            let m = (low + high) / 2
            if pieces[m].end <= t { low = m + 1 } else { high = m }
        }
        return low < pieces.count ? low : nil
    }
    func word(at t: Double) -> (phrase: Int, word: Int)? {
        guard let p = piece(at: t).map({ pieces[$0] }), let w = p.words.last(where: { $0.at <= t }) ?? p.words.first else { return nil }
        return (p.phrase, w.word)
    }
}
