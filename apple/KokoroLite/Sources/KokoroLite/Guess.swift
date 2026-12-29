import Accelerate
import Foundation

/// Guesses how an unknown word sounds. A tiny model (Apache 2.0, https://huggingface.co/PeterReid/graphemes_to_phonemes_en_us):
/// a BART with one layer on each side, small enough to be calculated right here.
struct Guess: Sendable {
    /// Rows by columns.
    private struct Grid: Sendable {
        var n: Int, m: Int, a: [Float]
        subscript(row r: Int) -> ArraySlice<Float> { a[r * m..<(r + 1) * m] }
        /// The first rows.
        func top(_ k: Int) -> Grid { Grid(n: k, m: m, a: Array(a[..<(k * m)])) }
        static func * (x: Grid, y: Grid) -> Grid {
            var out = Grid(n: x.n, m: y.m, a: [Float](repeating: 0, count: x.n * y.m))
            vDSP_mmul(x.a, 1, y.a, 1, &out.a, 1, vDSP_Length(x.n), vDSP_Length(y.m), vDSP_Length(x.m))
            return out
        }
        var turned: Grid {
            var out = Grid(n: m, m: n, a: [Float](repeating: 0, count: a.count))
            vDSP_mtrans(a, 1, &out.a, 1, vDSP_Length(m), vDSP_Length(n))
            return out
        }
        static func + (x: Grid, y: Grid) -> Grid { Grid(n: x.n, m: x.m, a: vDSP.add(x.a, y.a)) }
        func each(_ f: (inout [Float]) -> Void) -> Grid {
            var out = self
            for r in 0..<n { var l = Array(self[row: r]); f(&l); out.a.replaceSubrange(r * m..<(r + 1) * m, with: l) }
            return out
        }
    }
    private let grids: [String: Grid]

    private static let letters = Array("____AIOWYbdfhijklmnpstuvwz'-.BCDEFGHJKLMNPQRSTUVXZacegoqrxy")
    private static let sounds = Array("____AIOWYbdfhijklmnpstuvwzæðŋɑɔəɛɜɡɪɹɾʃʊʌʒʔʤʧˈˌθᵊᵻ")

    /// From a file in the form "safetensors": the length of a description, the description, and the numbers.
    init(_ d: Data) throws {
        struct Entry: Decodable { let dtype: String, shape: [Int], data_offsets: [Int] }
        let wrong = VoiceFileError()
        guard d.count > 8 else { throw wrong }
        let start = 8 + d.prefix(8).enumerated().reduce(0) { $0 | Int($1.element) << (8 * $1.offset) }
        guard start > 8, start < d.count, let all = try JSONSerialization.jsonObject(with: d[8..<start]) as? [String: Any] else { throw wrong }
        var g: [String: Grid] = [:]
        for (name, v) in all where name != "__metadata__" {
            let e = try JSONDecoder().decode(Entry.self, from: JSONSerialization.data(withJSONObject: v)), o = e.data_offsets
            guard e.dtype == "F32", o.count == 2, o[0] <= o[1], start + o[1] <= d.count, let m = e.shape.last else { throw wrong }
            var a = [Float](repeating: 0, count: (o[1] - o[0]) / 4)
            _ = a.withUnsafeMutableBytes { d.copyBytes(to: $0, from: start + o[0]..<start + o[1]) }
            let x = Grid(n: a.count / m, m: m, a: a)
            // Turned once here and not at each use.
            g[name] = name.contains("proj.weight") || name.contains("fc") && name.hasSuffix("weight") ? x.turned : x
        }
        for p in ["encoder", "decoder"] where g["model.\(p).layers.0.fc2.weight"] == nil || g["model.\(p).embed_positions.weight"] == nil { throw wrong }
        guard g["model.shared.weight"]?.m == 128, g["model.decoder.layers.0.encoder_attn.out_proj.bias"] != nil, g["final_logits_bias"] != nil else { throw wrong }
        grids = g
    }

    private func line(_ x: Grid, _ n: String) -> Grid { let b = grids[n + ".bias"]!.a; return (x * grids[n + ".weight"]!).each { $0 = vDSP.add($0, b) } }
    private func even(_ x: Grid, _ n: String) -> Grid {
        let w = grids[n + ".weight"]!.a, b = grids[n + ".bias"]!.a
        return x.each { l in
            let c = vDSP.add(-vDSP.mean(l), l), s = 1 / (vDSP.meanSquare(c) + 1e-5).squareRoot()
            l = vDSP.add(vDSP.multiply(vDSP.multiply(s, c), w), b)
        }
    }
    private func look(_ x: Grid, at y: Grid, _ n: String) -> Grid {
        let s = Float(1 / 128.0.squareRoot())
        let w = (line(x, n + ".q_proj") * line(y, n + ".k_proj").turned).each { l in
            let most = l.max()!
            l = l.map { exp(($0 - most) * s) }
            l = vDSP.divide(l, vDSP.sum(l))
        }
        return line(w * line(y, n + ".v_proj"), n + ".out_proj")
    }
    private func think(_ x: Grid, _ n: String) -> Grid {
        var h = line(x, n + ".fc1")
        h.a = h.a.map { $0 * 0.5 * (1 + erf($0 / Float(2).squareRoot())) }
        return even(x + line(h, n + ".fc2"), n + ".final_layer_norm")
    }
    private func start(_ ids: [Int], _ side: String) -> Grid {
        let t = grids["model.shared.weight"]!, p = grids["model.\(side).embed_positions.weight"]!
        return even(Grid(n: ids.count, m: 128, a: ids.enumerated().flatMap { vDSP.add(t[row: $1], p[row: $0 + 2]) }), "model.\(side).layernorm_embedding")
    }

    func callAsFunction(_ word: String) -> String {
        let e = "model.encoder.layers.0", d = "model.decoder.layers.0", most = 62
        let ids = [1] + word.prefix(most - 2).map { c in Self.letters.lastIndex(of: c) ?? 3 } + [2]
        guard ids.count > 2 else { return "" }
        let x = start(ids, "encoder")
        let heard = think(even(x + look(x, at: x, e + ".self_attn"), e + ".self_attn_layer_norm"), e)
        var said = [1]
        while said.count < most {
            // With one layer, only the newest place has to be calculated.
            let before = start(said, "decoder"), now = Grid(n: 1, m: 128, a: Array(before[row: said.count - 1]))
            let a = even(now + look(now, at: before, d + ".self_attn"), d + ".self_attn_layer_norm")
            let b = think(even(a + look(a, at: heard, d + ".encoder_attn"), d + ".encoder_attn_layer_norm"), d)
            let l = vDSP.add((b * grids["model.shared.weight"]!.turned).a, grids["final_logits_bias"]!.a)
            let next = Int(vDSP.indexOfMaximum(l).0)
            if next == 2 { break }
            said.append(next)
        }
        return String(said.filter { $0 > 3 && $0 < Self.sounds.count }.map { Self.sounds[$0] })
    }
}

struct VoiceFileError: LocalizedError { var errorDescription: String? { "A file of the voice is damaged." } }
