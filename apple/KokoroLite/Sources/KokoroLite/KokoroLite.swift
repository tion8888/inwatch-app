import COnnx
import CryptoKit
import Foundation
import ReadAloud
import Synchronization

/// Kokoro for the iPhone, run by ONNX Runtime on the processor alone. English only.
///
/// `KokoroVoice` is quicker, but works through Core ML, which can end the whole app on an iPhone. Nothing that is read
/// leaves the device. The model is downloaded once from Hugging Face.
public actor KokoroLite: Voice {
    public static let megabytes = files.reduce(0) { $0 + $1.size } / 1_000_000

    private struct File: Sendable { let name: String, from: String, size: Int, hash: String }
    private static let model = "onnx-community/Kokoro-82M-v1.0-ONNX-timestamped/resolve/dd4401a9add81ac692d20e240d22ec9dda82cc29"
    /// All Apache 2.0, and each fixed to one version.
    private static let files = [
        File(name: "model.onnx", from: model + "/onnx/model_quantized.onnx", size: 92_361_055, hash: "c0c02b3299fd97c34ea92a98e6d41eaa1a739c8f77bf685aac34bd7b34c1132c"),
        File(name: "words.json", from: "FluidInference/kokoro-82m-coreml/resolve/2a6fab11d9a58509115c37b56a82a1b3357893b9/us_lexicon_cache.json", size: 10_444_631, hash: "6b36ba313202227d6914ad32cd684a0304bd2757e9ec4158ea7bc36ec40e224e"),
        File(name: "guess.safetensors", from: "PeterReid/graphemes_to_phonemes_en_us/resolve/a5631b285d18d59483c32c0c3379cb9fac924f4b/model.safetensors", size: 3_011_692, hash: "dc4a02e62d4fcb4bb4097ecf00db89b8e1a12a549a52ab6adfbba220b80a55c5"),
        File(name: "af_heart", from: model + "/voices/af_heart.bin", size: 522_240, hash: "d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b"),
        File(name: "af_bella", from: model + "/voices/af_bella.bin", size: 522_240, hash: "f69d836209b78eb8c66e75e3cda491e26ea838a3674257e9d4e5703cbaf55c8b"),
        File(name: "am_michael", from: model + "/voices/am_michael.bin", size: 522_240, hash: "1d1f21dd8da39c30705cd4c75d039d265e9bc4a2a93ed09bc9e1b1225eb95ba1"),
        File(name: "am_fenrir", from: model + "/voices/am_fenrir.bin", size: 522_240, hash: "c27989f741f7ee34d273a39d8a595cc0837d35f5ced9a29b7cc162614616df43"),
    ]

    private let folder: URL
    /// A run blocks its thread for a second or so, which the shared threads are not for.
    private let queue = DispatchSerialQueue(label: "InWatch.Kokoro", qos: .userInitiated)
    public nonisolated var unownedExecutor: UnownedSerialExecutor { queue.asUnownedSerialExecutor() }
    private var engine: Engine?
    private var english: English?
    private var styles: [String: [Float]] = [:]

    public init(folder: URL) { self.folder = folder }

    // MARK: Files

    private static func ready(_ f: URL) -> URL { f.appending(path: "ready-1") }
    public static func isInstalled(in folder: URL) -> Bool { FileManager.default.fileExists(atPath: ready(folder).path) }
    public static func remove(from folder: URL) { try? FileManager.default.removeItem(at: folder) }

    /// Goes on where an earlier download stopped, file by file. `progress` runs from 0 to 1.
    public static func download(to folder: URL, progress: @escaping @Sendable (Double) -> Void) async throws {
        let m = FileManager.default
        try m.createDirectory(at: folder, withIntermediateDirectories: true)
        // It can be downloaded again, so it does not belong in a backup.
        var u = folder, v = URLResourceValues()
        v.isExcludedFromBackup = true
        try u.setResourceValues(v)
        let all = Double(files.reduce(0) { $0 + $1.size })
        var done = 0
        for f in files {
            let to = folder.appending(path: f.name)
            if try !fits(to, f) {
                let before = done
                let (got, r) = try await URLSession.shared.download(from: URL(string: "https://huggingface.co/" + f.from)!, delegate: Watch { n in progress((Double(before) + n * Double(f.size)) / all) })
                defer { try? m.removeItem(at: got) }
                guard (r as? HTTPURLResponse)?.statusCode == 200 else { throw VoiceError("The server of the voice gave no file.") }
                guard try fits(got, f) else { throw VoiceError("The voice did not arrive whole.") }
                try? m.removeItem(at: to)
                try m.moveItem(at: got, to: to)
            }
            done += f.size
            progress(Double(done) / all)
        }
        try Data().write(to: ready(folder))
    }
    private static func fits(_ u: URL, _ f: File) throws -> Bool {
        guard (try? FileManager.default.attributesOfItem(atPath: u.path)[.size] as? Int) == f.size else { return false }
        let hash = SHA256.hash(data: try Data(contentsOf: u, options: .alwaysMapped))
        return hash.map { String(format: "%02x", $0) }.joined() == f.hash
    }
    private final class Watch: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
        private let tell: @Sendable (Double) -> Void
        private var seen: NSKeyValueObservation?
        init(_ tell: @escaping @Sendable (Double) -> Void) { self.tell = tell }
        func urlSession(_: URLSession, didCreateTask t: URLSessionTask) {
            seen = t.progress.observe(\.fractionCompleted) { [tell] p, _ in tell(p.fractionCompleted) }
        }
    }

    /// The licenses of everything this voice is made of, to be shown in the app.
    public static let notices = (Bundle.module.urls(forResourcesWithExtension: "txt", subdirectory: "Notices") ?? []).map { $0.absoluteURL }
        .sorted { $0.lastPathComponent < $1.lastPathComponent }

    // MARK: Safety

    /// While the app is not on screen, iOS ends it if it works too hard for a minute.
    private static let isHidden = Atomic(false)
    public static func hide(_ on: Bool, in folder: URL) {
        isHidden.store(on, ordering: .relaxed)
        // What happens from now on says nothing about the voice.
        if on, busy.load(ordering: .relaxed) { forgive(in: folder) }
    }
    private static func working(_ f: URL) -> URL { f.appending(path: "working") }
    /// The app ended in the middle of a phrase the last time, which may have been this voice's doing.
    public static func endedTheApp(in folder: URL) -> Bool { !busy.load(ordering: .relaxed) && FileManager.default.fileExists(atPath: working(folder).path) }
    public static func forgive(in folder: URL) { try? FileManager.default.removeItem(at: working(folder)) }
    private static let busy = Atomic(false)

    // MARK: Speaking

    /// Loads the model, so that the first phrase does not have to wait for it.
    public func prepare() throws {
        guard engine == nil else { return }
        try Self.needs(700_000_000)
        let guess = try Guess(Data(contentsOf: folder.appending(path: "guess.safetensors")))
        english = try English(dictionary: Data(contentsOf: folder.appending(path: "words.json"), options: .alwaysMapped)) { guess($0) }
        engine = try Engine(folder.appending(path: "model.onnx"))
    }
    public func speak(_ phrase: Phrase) async throws -> Clip { try await speak(phrase, as: "af_heart") }
    public func speak(_ phrase: Phrase, as name: String) async throws -> Clip {
        let hidden = Self.isHidden.load(ordering: .relaxed)
        // iOS often ends an app that is not on screen, and that says nothing about the voice.
        if !hidden {
            Self.busy.store(true, ordering: .relaxed)
            try? Data().write(to: Self.working(folder))
        }
        defer { if !hidden { Self.forgive(in: folder); Self.busy.store(false, ordering: .relaxed) } }
        try prepare()
        let words = phrase.words.map(\.spelled), start = ContinuousClock.now
        let text = words.filter { !$0.isEmpty }.joined(separator: " ")
        // Such as a phrase of numerals in another script, which has no English words.
        guard text.contains(where: \.isLetter) else { return Clip(samples: [0], rate: 24_000, starts: []) }
        var samples: [Float] = [], spoken: [Double] = []
        for part in Self.parts(english!.sounds(text).unicodeScalars.compactMap { Self.ids[$0] }) {
            try Task.checkCancellation()
            try Self.needs(400_000_000)
            let (more, frames) = try engine!.speak([0] + part + [0], style: try style(name, part.count))
            let before = Double(samples.count) / 24_000, all = frames.reduce(0) { $0 + Int($1) }
            spoken += Kokoro.starts(ids: [0] + part.map(Int32.init) + [0], frames: frames, perFrame: Double(more.count) / 24_000 / Double(max(1, all))).map { before + $0 }
            samples += more
        }
        guard !samples.isEmpty else { return Clip(samples: [0], rate: 24_000, starts: []) }
        if hidden { try await Task.sleep(for: (ContinuousClock.now - start) * (Double(Engine.threads) / 0.6 - 1)) }
        return Clip(samples: samples, rate: 24_000, starts: Clip.complete(Kokoro.match(words, spoken), lengths: words.map(\.count), total: Double(samples.count) / 24_000))
    }
    /// iOS ends an app that takes more memory than it may. Measured on a Mac: about 260 MB at rest, and 600 MB at the most.
    private static func needs(_ bytes: Int) throws {
        // The simulator says that nothing is free.
        #if os(iOS) && !targetEnvironment(simulator)
        guard os_proc_available_memory() > bytes else { throw VoiceError("The natural voice needs more memory than this iPhone has free now.") }
        #endif
    }
    /// The memory grows with the length, so a long phrase is made in parts: after a comma or the like if there is one, and otherwise between two words.
    static func parts(_ ids: [Int64], most: Int = 200) -> [[Int64]] {
        let space: Int64 = 16, pauses: ClosedRange<Int64> = 1...10
        var out: [[Int64]] = [], rest = ids[...]
        while rest.count > most {
            let l = rest.prefix(most), gaps = l.indices.dropFirst().filter { l[$0] == space }
            let at = gaps.last { pauses.contains(l[$0 - 1]) && $0 - l.startIndex > most / 3 } ?? gaps.last ?? l.endIndex
            out.append(Array(rest[..<at]))
            rest = rest[at...].drop { $0 == space }
        }
        return (out + [Array(rest)]).filter { $0.contains { $0 > space } }
    }
    /// A voice has 256 numbers for every length of a phrase.
    private func style(_ name: String, _ n: Int) throws -> [Float] {
        if styles[name] == nil {
            let d = try Data(contentsOf: folder.appending(path: name))
            styles[name] = [Float](unsafeUninitializedCapacity: d.count / 4) { b, n in n = d.copyBytes(to: b) / 4 }
        }
        let l = styles[name]!, row = min(n - 1, l.count / 256 - 1)
        guard row >= 0 else { throw VoiceFileError() }
        return Array(l[row * 256..<(row + 1) * 256])
    }

    private final class Engine {
        /// An iPhone has two fast cores.
        static let threads = 2
        private let k: OpaquePointer
        init(_ model: URL) throws {
            var why = [CChar](repeating: 0, count: 500)
            guard let k = konnx_open(model.path, Int32(Self.threads), &why, why.count) else { throw VoiceError(Self.text(why)) }
            self.k = k
        }
        deinit { konnx_close(k) }
        func speak(_ ids: [Int64], style: [Float]) throws -> ([Float], [Int32]) {
            var why = [CChar](repeating: 0, count: 500), s = KonnxSound()
            guard konnx_speak(k, ids, ids.count, style, &s, &why, why.count) == 1 else { throw VoiceError(Self.text(why)) }
            defer { konnx_free(s) }
            let samples = Array(UnsafeBufferPointer(start: s.samples, count: s.count))
            guard s.count > 0, samples.allSatisfy(\.isFinite) else { throw VoiceError("The voice made no sound.") }
            return (samples, UnsafeBufferPointer(start: s.lengths, count: ids.count).map { Int32(max(0, min($0, 10_000))) })
        }
        private static func text(_ l: [CChar]) -> String { String(decoding: l.prefix { $0 != 0 }.map(UInt8.init(bitPattern:)), as: UTF8.self) }
    }

    /// The sounds and signs the model knows, from its tokenizer.
    private static let ids: [Unicode.Scalar: Int64] = {
        let l: [(Int64, String)] = [
            (1, ";:,.!?"), (9, "—…\"()“” \u{303}ʣʥʦʨᵝꭧAI"), (31, "O"), (33, "Q"), (35, "ST"), (39, "W"), (41, "Yᵊabcdef"), (50, "hijklmnopqrstuvwxyzɑɐɒæ"), (75, "βɔɕç"), (80, "ɖðʤə"),
            (85, "ɚɛɜ"), (90, "ɟ"), (92, "ɡ"), (99, "ɥ"), (101, "ɨɪʝ"), (110, "ɯɰŋɳɲɴø"), (118, "ɸθœ"), (123, "ɹ"), (125, "ɾɻ"), (128, "ʁɽʂʃʈʧ"), (135, "ʊʋ"), (138, "ʌɣɤ"), (142, "χʎ"), (147, "ʒʔ"),
            (156, "ˈˌː"), (162, "ʰ"), (164, "ʲ"), (169, "↓"), (171, "→↗↘"), (177, "ᵻ"),
        ]
        return Dictionary(uniqueKeysWithValues: l.flatMap { n, s in s.unicodeScalars.enumerated().map { ($1, n + Int64($0)) } })
    }()
}
