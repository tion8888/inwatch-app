/// What every way of running Kokoro shares.
public enum Kokoro {
    public struct Choice: Sendable, Identifiable, Equatable { public let id: String, name: String, about: String }
    /// The best of its American voices, by the model author's own grades.
    public static let choices = [
        Choice(id: "af_heart", name: "Heart", about: "Woman, American"), Choice(id: "af_bella", name: "Bella", about: "Woman, American"),
        Choice(id: "am_michael", name: "Michael", about: "Man, American"), Choice(id: "am_fenrir", name: "Fenrir", about: "Man, American"),
    ]

    /// When each spoken word starts. The model says how long every sound lasts, and words are separated by a space.
    public static func starts(ids: [Int32], frames: [Int32], perFrame: Double) -> [Double] {
        let edge: Int32 = 0, space: Int32 = 16
        var out: [Double] = [], at = 0, inside = false
        for (id, n) in zip(ids, frames) {
            if id == edge || id == space { inside = false } else if !inside {
                inside = true
                out.append(Double(at) * perFrame)
            }
            at += Int(n)
        }
        return out
    }
    /// The first spoken word of each word on the page: "$5" is one there and two here. If the counts
    /// differ, only the start is certain and the rest is placed by length.
    public static func match(_ words: [String], _ spoken: [Double]) -> [Int: Double] {
        let counts = words.map { $0.split(separator: " ").count }
        guard counts.reduce(0, +) == spoken.count else { return spoken.first.map { f in words.firstIndex { !$0.isEmpty }.map { [$0: f] } ?? [:] } ?? [:] }
        var out: [Int: Double] = [:], at = 0
        for (i, n) in counts.enumerated() where n > 0 {
            out[i] = spoken[at]
            at += n
        }
        return out
    }
}
