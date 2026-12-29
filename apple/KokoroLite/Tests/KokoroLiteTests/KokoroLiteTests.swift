import Foundation
@testable import KokoroLite
import ReadAloud
import Testing

/// Set KOKORO_LITE_FOLDER to a folder that has the files, or that may receive them.
private let folder = ProcessInfo.processInfo.environment["KOKORO_LITE_FOLDER"].map { URL(filePath: $0) }

func phrase(_ s: String) -> Phrase {
    var at = 0
    return Phrase(words: s.split(separator: " ").map { w in defer { at += w.utf16.count + 1 }; return Word(range: at..<at + w.utf16.count, text: String(w), spelled: String(w)) }, endsParagraph: true)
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
    // The model itself is up to a tenth of a second late with Michael, also at its full size.
    #expect(onset != nil && abs(Double(onset! - at)) / c.rate < 0.16)
}

@Suite struct EnglishSounds {
    private static let words = #"{"lower":{"the":["ð","ə"],"cat":["k","ˈ","æ","t"],"boss":["b","ˈ","ɑ","s"],"we're":["w","ɪ","ɹ"],"day":["d","ˈ","A"],"use":["j","ˈ","u","z"],"twenty-one":["t","w"],"us":["ˌ","ʌ","s"]},"caseSensitive":{"F":["ˈ","ɛ","f"],"B":["b","ˈ","i"],"I":["ˌ","I"],"U":["j","ˈ","u"],"S":["ˈ","ɛ","s"]}}"#
    @Test func rules() throws {
        let e = try English(dictionary: Data(Self.words.utf8)) { "<\($0)>" }
        #expect(e.sounds("The cat, the boss's day.") == "ðə kˈæt, ðə bˈɑsᵻz dˈA.")
        #expect(e.sounds("We\u{2019}re FBI us US cat's") == "wɪɹ ˈɛf bˈi ˌI ˌʌs jˈu ˈɛs kˈæts")
        #expect(e.sounds("day-use twenty-one Zorblax-cat") == "dˈA jˈuz tw <zorblax> kˈæt")
        #expect(e.sounds("\"Zorblax\" * 'the' ") == "\"<zorblax>\" ðə")
        #expect(e.sounds("") == "" && e.sounds("- ' --") == "")
    }
}

@Test func theLicensesAreThere() throws {
    #expect(KokoroLite.notices.map(\.lastPathComponent) == ["Kokoro.txt", "ONNX Runtime.txt", "Parts of ONNX Runtime.txt", "Rust libraries.txt"])
    for n in KokoroLite.notices { #expect(try String(contentsOf: n, encoding: .utf8).count > 1000) }
}

@Suite struct LongPhrases {
    @Test func areMadeInParts() {
        // Words of four sounds, with a comma after every seventh.
        let l = (0..<100).flatMap { [50, 51, 52, 53] + ($0 % 7 == 6 ? [3] : []) + [16] as [Int64] }, p = KokoroLite.parts(l)
        #expect(p.count > 2 && p.allSatisfy { $0.count <= 200 && $0.first == 50 })
        #expect(p.dropLast().allSatisfy { $0.last == 3 })
        #expect(p.flatMap { $0 }.filter { $0 != 16 } == l.filter { $0 != 16 })
        #expect(KokoroLite.parts([50, 16]) == [[50, 16]] && KokoroLite.parts([3, 16]).isEmpty && KokoroLite.parts([]).isEmpty)
        #expect(KokoroLite.parts([Int64](repeating: 50, count: 450)).map(\.count) == [200, 200, 50])
    }
}

@Suite(.serialized, .enabled(if: folder != nil)) struct KokoroOnTheProcessor {
    /// The answers are those of the original model in PyTorch.
    @Test func unknownWords() async throws {
        try await KokoroLite.download(to: folder!) { _ in }
        let g = try Guess(Data(contentsOf: folder!.appending(path: "guess.safetensors")))
        for (w, s) in ["oyelaran": "ˈYləɹən", "fernway": "fˈɜɹnwA", "lindqvist": "lˈɪndvɪst", "takahashi": "tˌɑkəhˈɑʃi", "kubernetes": "kˌubəɹnˈits", "o'malley": "ˈOməli", "zoominfo": "zˈumənfˌO", "anthropic": "ænθɹˈɑpɪk"] { #expect(g(w) == s) }
        #expect(g("") == "")
        _ = g(String(repeating: "ab", count: 200))
    }
    @Test func voices() async throws {
        try await KokoroLite.download(to: folder!) { _ in }
        #expect(KokoroLite.isInstalled(in: folder!))
        let v = KokoroLite(folder: folder!), p = phrase("When the meeting was finally over, Peter carried both of the boxes back to the car.")
        var t = Date.now
        try await v.prepare()
        print("Loaded in", Date.now.timeIntervalSince(t))
        for c in Kokoro.choices {
            t = .now
            let clip = try await v.speak(p, as: c.id)
            print(c.name, "took", Date.now.timeIntervalSince(t), "for", Double(clip.samples.count) / clip.rate)
            check(clip, p)
        }
        #expect(!KokoroLite.endedTheApp(in: folder!))
        let long = phrase((0..<6).map { _ in "when the meeting was over they carried all of the boxes back to the car," }.joined(separator: " "))
        let clip = try await v.speak(long)
        #expect(clip.starts.count == long.words.count && zip(clip.starts, clip.starts.dropFirst()).allSatisfy { $0.at < $1.at })
        #expect(try await v.speak(phrase("\u{0663} \u{0664}")).starts.isEmpty)
    }
    @Test func aDamagedFileIsReported() async throws {
        try await KokoroLite.download(to: folder!) { _ in }
        let d = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: d) }
        for f in ["guess.safetensors", "words.json", "af_heart"] { try FileManager.default.copyItem(at: folder!.appending(path: f), to: d.appending(path: f)) }
        try Data("not a model".utf8).write(to: d.appending(path: "model.onnx"))
        await #expect(throws: VoiceError.self) { try await KokoroLite(folder: d).speak(phrase("Hello")) }
        #expect(throws: (any Error).self) { try Guess(Data("damaged damaged damaged".utf8)) }
    }
}
