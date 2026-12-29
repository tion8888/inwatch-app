import Foundation

/// Turns English words into the sounds that Kokoro knows, by a dictionary and a few rules.
///
/// The rules are those of FluidAudio 0.18.8 (`KokoroAneEnglishPhonemizer`, Apache 2.0), which follow Misaki (Apache 2.0),
/// so that a word sounds the same as on the Mac.
struct English: Sendable {
    private struct Words: Decodable { let lower: [String: [String]], caseSensitive: [String: [String]] }
    private let words: Words
    /// For words that are not in the dictionary, such as names.
    private let guess: @Sendable (String) -> String

    init(dictionary: Data, guess: @escaping @Sendable (String) -> String) throws {
        words = try JSONDecoder().decode(Words.self, from: dictionary)
        self.guess = guess
    }

    /// Words are separated by a space. Punctuation belongs to the word before it, or to the first one.
    func sounds(_ text: String) -> String {
        var out: [String] = [], first = ""
        for t in Self.split(text) {
            if t.count == 1, let c = t.first, !c.isLetter, !c.isNumber {
                guard Self.pauses.contains(c) else { continue }
                if out.isEmpty { first += t } else { out[out.count - 1] += t }
            } else if t.contains(where: { $0.isLetter || $0.isNumber }) {
                let s = word(t) ?? guess(Self.plain(t))
                if !s.isEmpty { out.append(s) }
            }
        }
        return out.isEmpty ? "" : first + out.joined(separator: " ")
    }
    private static let pauses = Set<Character>(";:,.!?—…\"()“”")

    /// Nil if neither the dictionary nor a rule knows the word.
    private func word(_ w: String) -> String? {
        if ["AI", "US"].contains(w), let s = letters(w) { return s }
        if let s = known(w) { return s }
        if (2...5).contains(w.count), w.allSatisfy({ $0.isASCII && $0.isUppercase }), let s = letters(w) { return s }
        let stem = w.lowercased().hasSuffix("'s") && w.count > 2 && !w.dropLast(2).hasSuffix("'") ? String(w.dropLast(2)) : nil
        if w.contains("-") {
            if let stem, let s = known(stem) { return s + Self.ending(s) }
            let parts = w.split(separator: "-").map(String.init)
            if parts.count > 1 { return parts.map { word($0) ?? guess(Self.plain($0)) }.filter { !$0.isEmpty }.joined(separator: " ") }
        }
        if let stem, let s = word(stem) { return s + Self.ending(s) }
        return nil
    }
    private func known(_ w: String) -> String? {
        let p = Self.plain(w)
        let l = words.caseSensitive[w] ?? words.caseSensitive[p] ?? words.lower[w.lowercased()] ?? words.lower[p]
        return l.flatMap { $0.isEmpty ? nil : $0.joined() }
    }
    private func letters(_ w: String) -> String? {
        let l = w.compactMap { words.caseSensitive[String($0)]?.joined() }
        return l.count == w.count ? l.joined(separator: " ") : nil
    }
    /// How "'s" sounds after a word.
    static func ending(_ s: String) -> String {
        guard let c = s.last else { return "z" }
        return "ptkfθ".contains(c) ? "s" : "szʃʒʧʤ".contains(c) ? "ᵻz" : "z"
    }
    static func plain(_ w: String) -> String { w.lowercased().filter { $0.isLetter || $0.isNumber || $0 == "'" } }

    /// Words, with the apostrophes and hyphens inside them, and every other sign by itself.
    static func split(_ text: String) -> [String] {
        let l = text.map { "\u{2019}\u{2018}\u{02BC}".contains($0) ? "'" : $0 }
        var out: [String] = [], w = ""
        func close() { if !w.isEmpty { out.append(w); w = "" } }
        for (i, c) in l.enumerated() {
            let next = i + 1 < l.count && (l[i + 1].isLetter || l[i + 1].isNumber)
            if c.isWhitespace { close() }
            else if c.isLetter || c.isNumber || c == "-" || (c == "'" && next && (!w.isEmpty || ["cause", "em", "til", "tis", "twas", "twere"].contains(String(l[(i + 1)...].prefix { $0.isLetter }).lowercased()))) { w.append(c) }
            else { close(); out.append(String(c)) }
        }
        close()
        return out
    }
}
