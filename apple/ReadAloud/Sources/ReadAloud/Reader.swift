@preconcurrency import AVFoundation
import Observation

/// Plays a text aloud and says which word is being spoken.
@MainActor @Observable public final class Reader {
    public enum State: Equatable {
        case idle
        /// Waiting for the voice.
        case preparing
        case playing, paused, ended
        case failed(String)
    }
    public static let speeds = 0.5...3.0

    public private(set) var state = State.idle
    /// Seconds at normal speed, as is `duration`, which is an estimate until `complete`.
    public private(set) var position = 0.0
    public private(set) var duration = 0.0
    public private(set) var complete = false
    public private(set) var phrase: Phrase?
    public private(set) var word: Word?
    public var speed = 1.0 {
        didSet {
            let s = min(max(speed, Self.speeds.lowerBound), Self.speeds.upperBound)
            if s != speed { speed = s }
            pitch.rate = Float(s)
        }
    }
    /// Only for tests, which should not make noise.
    public var volume: Float = 1 { didSet { engine.mainMixerNode.outputVolume = volume } }

    /// How much is made before it is needed, in seconds of listening.
    @ObservationIgnored private let ahead = 90.0
    @ObservationIgnored private let engine = AVAudioEngine()
    @ObservationIgnored private let player = AVAudioPlayerNode()
    @ObservationIgnored private let pitch = AVAudioUnitTimePitch()
    @ObservationIgnored private var line = Timeline()
    @ObservationIgnored private var phrases: [Phrase] = []
    @ObservationIgnored private var letters: [Int] = []
    @ObservationIgnored private var format: AVAudioFormat?
    /// Where the player's own clock started.
    @ObservationIgnored private var base = 0.0
    /// A moment that is not made yet.
    @ObservationIgnored private var wanted: Double?
    @ObservationIgnored private var resumes = true
    @ObservationIgnored private var maker: Task<Void, Never>?
    @ObservationIgnored private var ticker: Task<Void, Never>?
    @ObservationIgnored nonisolated(unsafe) private var watcher: (any NSObjectProtocol)?

    public init() {
        engine.attach(player)
        engine.attach(pitch)
        // Headphones were plugged in, or another output was chosen. The engine has stopped.
        watcher = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.outputChanged() }
        }
    }
    deinit { watcher.map(NotificationCenter.default.removeObserver) }

    // MARK: Control

    public func start(_ phrases: [Phrase], voice: any Voice) {
        stop()
        guard !phrases.isEmpty else { return state = .ended }
        self.phrases = phrases
        letters = phrases.map(\.letters)
        state = .preparing
        wanted = 0
        resumes = true
        estimate()
        maker = Task { [weak self] in await self?.make(voice) }
    }
    public func stop() {
        maker?.cancel()
        ticker?.cancel()
        player.stop()
        engine.stop()
        (maker, ticker, format, wanted, phrase, word) = (nil, nil, nil, nil, nil, nil)
        (line, phrases, letters) = (Timeline(), [], [])
        (position, duration, base, complete, state) = (0, 0, 0, false, .idle)
    }
    public func toggle() {
        switch state {
        case .playing: pause()
        case .preparing: resumes.toggle()
        case .paused: play()
        case .ended where line.end > 0: go(to: 0, playing: true)
        default: break
        }
    }
    /// True while waiting too, if it will play by itself.
    public var isGoing: Bool { state == .playing || (state == .preparing && resumes) }
    public func skip(_ seconds: Double) {
        let from = wanted ?? now
        guard line.end > 0 || wanted != nil else { return }
        go(to: from + seconds, playing: state == .ended ? seconds < 0 : isGoing)
    }
    public func seek(to t: Double) { if line.end > 0 { go(to: t, playing: state != .paused && (state != .preparing || resumes)) } }

    /// When a place in the text is spoken, if that part is made.
    public func time(of place: Int) -> Double? {
        for p in line.pieces where phrases[p.phrase].range.contains(place) {
            let words = phrases[p.phrase].words
            return p.words.last { words[$0.word].range.lowerBound <= place }?.at ?? p.start
        }
        return nil
    }

    private func pause() {
        let t = now
        player.pause()
        engine.pause()
        ticker?.cancel()
        state = .paused
        show(t)
    }
    private func play() {
        // Starting again from the exact place also covers an output that changed meanwhile.
        go(to: position, playing: true)
    }

    private func go(to t: Double, playing: Bool) {
        let t = max(0, complete ? min(t, line.end) : t)
        player.stop()
        ticker?.cancel()
        resumes = playing
        if complete, t >= line.end { return finish() }
        guard t < line.end else {
            wanted = t
            state = .preparing
            position = min(t, duration)
            return
        }
        wanted = nil
        base = t
        let first = line.piece(at: t)!
        for i in first..<line.pieces.count { schedule(i, from: i == first ? t : nil) }
        show(t)
        guard playing else { return state = .paused }
        do {
            if !engine.isRunning { try engine.start() }
            player.play()
            state = .playing
            tick()
        } catch { fail(error) }
    }
    private func finish() {
        player.stop()
        engine.stop()
        ticker?.cancel()
        wanted = nil
        (position, state, phrase, word) = (line.end, .ended, nil, nil)
    }
    private func fail(_ e: any Error) {
        player.stop()
        engine.stop()
        ticker?.cancel()
        maker?.cancel()
        state = .failed(e.localizedDescription)
    }
    private func outputChanged() {
        guard format != nil else { return }
        connect()
        if state == .playing { go(to: position, playing: true) }
    }

    // MARK: Making

    private func make(_ voice: any Voice) async {
        for (i, p) in phrases.enumerated() {
            do {
                while line.end - max(position, wanted ?? 0) > ahead * speed { try await Task.sleep(for: .milliseconds(200)) }
                let c = try await voice.speak(p)
                try Task.checkCancellation()
                add(c.evened(pause: p.endsParagraph ? 0.55 : 0.3), phrase: i)
            } catch {
                // A stopped reading may already have been replaced by another.
                if !Task.isCancelled { fail(error) }
                return
            }
        }
        guard !Task.isCancelled else { return }
        complete = true
        estimate()
        if let w = wanted { go(to: w, playing: resumes) }
    }
    private func add(_ c: Clip, phrase i: Int) {
        line.add(c, phrase: i)
        if format == nil {
            format = AVAudioFormat(standardFormatWithSampleRate: c.rate, channels: 1)
            connect()
        }
        estimate()
        if let w = wanted {
            if w < line.end { go(to: w, playing: resumes) }
        } else if state == .playing || state == .paused { schedule(line.pieces.count - 1, from: nil) }
    }
    private func connect() {
        engine.connect(player, to: pitch, format: format)
        engine.connect(pitch, to: engine.mainMixerNode, format: format)
        engine.mainMixerNode.outputVolume = volume
        engine.prepare()
    }
    private func schedule(_ i: Int, from t: Double?) {
        let p = line.pieces[i]
        let skip = t.map { min(max(0, Int(($0 - p.start) * line.rate)), p.samples.count - 1) } ?? 0
        let n = p.samples.count - skip
        guard let format, n > 0, let b = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(n)) else { return }
        b.frameLength = AVAudioFrameCount(n)
        p.samples.withUnsafeBufferPointer { b.floatChannelData![0].update(from: $0.baseAddress! + skip, count: n) }
        player.scheduleBuffer(b, completionHandler: nil)
    }
    private func estimate() {
        guard !complete else { return duration = line.end }
        let made = line.pieces.count, done = letters[..<made].reduce(0, +)
        let each = done > 0 ? line.end / Double(done) : 0.065
        duration = line.end + Double(letters[made...].reduce(0, +)) * each
    }

    // MARK: Time

    private var now: Double {
        guard state == .playing, let n = player.lastRenderTime, n.isSampleTimeValid, let t = player.playerTime(forNodeTime: n) else { return position }
        // What was handed over is heard a little later.
        let late = (pitch.latency + engine.outputNode.presentationLatency) * speed
        return max(base, base + Double(t.sampleTime) / t.sampleRate - late)
    }
    private func tick() {
        ticker = Task { [weak self] in
            while !Task.isCancelled {
                self?.look()
                try? await Task.sleep(for: .milliseconds(16))
            }
        }
    }
    private func look() {
        guard state == .playing else { return }
        let t = now
        if t >= line.end - 0.005 {
            if complete { return finish() }
            // The voice did not keep up.
            return go(to: line.end, playing: true)
        }
        show(t)
    }
    private func show(_ t: Double) {
        // The bar does not need every step.
        if abs(t - position) > 0.09 || state != .playing { position = t }
        guard let w = line.word(at: t) else { return }
        let p = phrases[w.phrase]
        if phrase != p { phrase = p }
        if word != p.words[w.word] { word = p.words[w.word] }
    }
}
