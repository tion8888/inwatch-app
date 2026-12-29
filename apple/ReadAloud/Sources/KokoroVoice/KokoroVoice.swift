import FluidAudio
import Foundation
import ReadAloud

/// Kokoro, a small free speech model (Apache 2.0), on this device through FluidAudio (Apache 2.0). English only.
///
/// Nothing that is read leaves the device. The model itself is downloaded once from Hugging Face.
public actor KokoroVoice: Voice {
    public static let choices = Kokoro.choices

    private let folder: URL
    private let manager: KokoroAneManager
    private var name: String
    private var ready = false

    public init(folder: URL, voice: String = "af_heart") {
        self.folder = folder
        name = voice
        // Without the larger download that saves a few hundredths of a second for each sentence.
        manager = KokoroAneManager(directory: folder, version: .v3, foldedGenerator: false)
    }

    private static let mark = "ready-0.18.8"
    public static func isInstalled(in folder: URL) -> Bool { FileManager.default.fileExists(atPath: folder.appending(path: mark).path) }

    /// Downloads what is missing and loads the model.
    public func prepare() async throws {
        guard !ready else { return }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try await manager.initialize(preloadVoices: Self.isInstalled(in: folder) ? [name] : Set(Self.choices.map(\.id)))
        try Data().write(to: folder.appending(path: Self.mark))
        ready = true
    }
    public func use(voice: String) { name = voice }

    public func speak(_ phrase: Phrase) async throws -> Clip { try await speak(phrase, as: name) }
    /// The voice comes with each phrase, so a reading that is just ending cannot change it for the next one.
    public func speak(_ phrase: Phrase, as name: String) async throws -> Clip {
        try await prepare()
        let words = phrase.words.map(\.spelled)
        let text = words.filter { !$0.isEmpty }.joined(separator: " ")
        // Such as a phrase of numerals in another script, which has no English words.
        guard text.contains(where: \.isLetter) else { return Clip(samples: [0], rate: 24_000, starts: []) }
        let r = try await manager.synthesizeDetailed(text: text, voice: name)
        let total = r.durationSeconds
        let spoken = Kokoro.starts(ids: r.inputIds, frames: r.predictedDurations, perFrame: total / Double(max(1, r.acousticFrames)))
        return Clip(samples: r.samples, rate: Double(r.sampleRate), starts: Clip.complete(Kokoro.match(words, spoken), lengths: words.map(\.count), total: total))
    }
}
