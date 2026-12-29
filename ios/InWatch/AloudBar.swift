import KokoroLite
import ReadAloud
import SwiftUI

/// Starts or stops reading one message.
struct AloudButton: View {
    let message: Int64
    private var aloud: Aloud { .shared }
    var body: some View {
        let on = aloud.message == message
        Button(on ? "Stop Reading" : "Read Aloud", systemImage: on ? "speaker.slash" : "speaker.wave.2") { aloud.toggle(message) }
            .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(Color.ink2).frame(minWidth: 44, minHeight: 36).contentShape(.rect)
    }
}

/// Below the conversation while a message is read. Only its place changes many times a second. The rest is kept
/// apart from that, because a menu that is made again while it is open does not take a choice.
struct AloudBar: View {
    var body: some View {
        if Aloud.shared.message != nil {
            VStack(spacing: 4) {
                HStack(spacing: 0) {
                    Player()
                    Spacer()
                    SpeedMenu()
                    VoiceMenu()
                    Control("xmark", "Stop Reading") { Aloud.shared.stop() }
                }
                .font(.title3)
                Place()
                Note()
            }
            .foregroundStyle(Color.ink).padding(.horizontal, 12).padding(.vertical, 6)
            .background(Color(nsColor: Theme.list)).overlay(alignment: .top) { Divider() }
            // The buttons keep their place. The rest of the screen follows the chosen size.
            .dynamicTypeSize(...DynamicTypeSize.accessibility1)
            .accessibilityElement(children: .contain).accessibilityLabel("Read aloud")
        }
    }
}

private struct Control: View {
    let icon: String, name: String, act: () -> Void
    init(_ icon: String, _ name: String, _ act: @escaping () -> Void) { (self.icon, self.name, self.act) = (icon, name, act) }
    var body: some View {
        Button(name, systemImage: icon, action: act).labelStyle(.iconOnly).buttonStyle(.plain).frame(minWidth: 44, minHeight: 44).contentShape(.rect)
    }
}

private struct Player: View {
    private var reader: Reader { Aloud.shared.reader }
    var body: some View {
        Control("gobackward.10", "Back 10 Seconds") { reader.skip(-10) }
        Control(reader.isGoing ? "pause.fill" : "play.fill", reader.isGoing ? "Pause" : "Play") { Aloud.shared.playOrPause() }.font(.title2)
        Control("goforward.10", "Skip 10 Seconds") { reader.skip(10) }
    }
}

private struct SpeedMenu: View {
    private var aloud: Aloud { .shared }
    private static func times(_ s: Double) -> String { s.formatted(.number.precision(.fractionLength(0...1))) + "×" }
    var body: some View {
        Menu {
            Picker("Speed", selection: Binding { aloud.speed } set: { aloud.speed = $0 }) {
                ForEach(Set([0.5, 0.8, 1, 1.2, 1.5, 1.8, 2, 2.5, 3, aloud.speed]).sorted(), id: \.self) { Text(Self.times($0)).tag($0) }
            }
        } label: { Text(Self.times(aloud.speed)).font(.subheadline.weight(.semibold)).monospacedDigit().frame(minWidth: 48, minHeight: 44).contentShape(.rect) }
            .accessibilityLabel("Speed, \(Self.times(aloud.speed))")
    }
}

private struct VoiceMenu: View {
    private var aloud: Aloud { .shared }
    /// "Ava (Premium)" is just Ava here. The menu has the whole name.
    private static func short(_ n: String) -> String { n.prefix { $0 != "(" }.trimmingCharacters(in: .whitespaces) }
    var body: some View {
        Menu {
            Picker("Voice", selection: Binding { aloud.chosen } set: { aloud.chosen = $0 }) {
                Text("Most natural available").tag("")
                if aloud.hasKokoro {
                    Section("Natural (Kokoro, English)") { ForEach(Kokoro.choices) { Text("\($0.name), \($0.about)").tag("kokoro:\($0.id)") } }
                }
                Section("From Apple") {
                    ForEach(SystemVoice.choices(language: Locale.preferredLanguages.first ?? "en-US").prefix(12)) { v in
                        Text("\(v.name), \(Locale.current.localizedString(forIdentifier: v.language) ?? v.language)").tag("system:\(v.id)")
                    }
                }
            }
            if aloud.hasKokoro {
                Button("Remove Natural Voices", systemImage: "trash", role: .destructive) { aloud.removeKokoro() }
            } else if aloud.distrusted {
                Button("Use Natural Voices Again", systemImage: "arrow.clockwise") { aloud.trustAgain() }
            } else if aloud.download != .running {
                Button("Get Natural Voices (\(KokoroLite.megabytes) MB)", systemImage: "arrow.down.circle") { aloud.getKokoro() }
            }
        } label: {
            // Without the name where it does not fit whole.
            ViewThatFits(in: .horizontal) {
                if let u = aloud.using {
                    HStack(spacing: 5) { Image(systemName: "person.wave.2"); Text(Self.short(u.name)).font(.subheadline).lineLimit(1).fixedSize() }
                }
                Image(systemName: "person.wave.2")
            }
            .frame(minWidth: 44, minHeight: 44).contentShape(.rect)
        }
            .accessibilityLabel("Voice, \(aloud.using?.name ?? "none")")
    }
}

private struct Place: View {
    private var reader: Reader { Aloud.shared.reader }
    @State private var dragged: Double?
    var body: some View {
        HStack(spacing: 10) {
            Slider(value: Binding { dragged ?? min(reader.position, reader.duration) } set: { dragged = $0 }, in: 0...max(reader.duration, 0.1)) { editing in
                if !editing, let d = dragged { reader.seek(to: d); dragged = nil }
            }
            .accessibilityLabel("Position").accessibilityIdentifier("Position")
            // At the chosen speed, as a clock on the wall would show.
            Text("\(clock(dragged ?? reader.position)) / \(reader.complete ? "" : "~")\(clock(reader.duration))").font(.footnote).monospacedDigit().foregroundStyle(Color.ink2).fixedSize()
        }
        .padding(.horizontal, 8)
    }
    private func clock(_ s: Double) -> String { Duration.seconds(max(0, s / Aloud.shared.speed)).formatted(.time(pattern: .minuteSecond)) }
}

private struct Note: View {
    private var reader: Reader { Aloud.shared.reader }
    private var aloud: Aloud { .shared }
    private func line(_ s: String) -> some View { Text(s).font(.footnote).foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading).padding(8) }
    var body: some View {
        if case .failed(let e) = reader.state {
            Label(e, systemImage: "exclamationmark.triangle").font(.footnote).foregroundStyle(Color.needsText).frame(maxWidth: .infinity, alignment: .leading).padding(8)
        } else if reader.state == .ended, reader.duration == 0 {
            Text("This message has no text to read.").font(.footnote).foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading).padding(8)
        } else if aloud.distrusted {
            HStack {
                line("InWatch ended while the natural voice was at work, so an Apple voice reads.")
                Button("Use Again") { aloud.trustAgain() }.font(.footnote.weight(.semibold))
            }
        } else if let t = aloud.trouble, let u = aloud.using {
            line("\(t) \(u.name) reads instead.")
        } else if aloud.slow, aloud.hasKokoro {
            HStack { ProgressView(); line("Getting the voice ready.") }
        } else if !aloud.english, aloud.chosen.hasPrefix("kokoro:"), let u = aloud.using {
            line("The voice you chose reads only English. \(u.name) reads this message.")
        } else if aloud.download == .running {
            HStack { ProgressView(value: aloud.arrived).frame(width: 60); line("Getting the natural voices. Reading goes on meanwhile.") }.padding(.leading, 8)
        } else if case .failed(let e) = aloud.download {
            HStack {
                line("The natural voices could not be downloaded. \(e)")
                Button("Try Again") { aloud.getKokoro() }.font(.footnote.weight(.semibold))
            }
        } else if aloud.english, !aloud.hasKokoro, aloud.hintsAtVoices {
            HStack {
                line("More natural voices are free and run on this iPhone. They are a download of \(KokoroLite.megabytes) MB.")
                Button("Download") { aloud.getKokoro() }.font(.footnote.weight(.semibold))
                Control("xmark.circle", "Hide This Tip") { aloud.hinted() }.foregroundStyle(Color.ink2)
            }
        } else if !aloud.english, aloud.hintsAtVoices {
            HStack(alignment: .top, spacing: 0) {
                Text("This is the iPhone's basic voice. More natural ones are free: in Settings, open Accessibility, Read & Speak, Voices, and get one marked Premium. InWatch then uses it.")
                    .font(.footnote).foregroundStyle(Color.ink2).frame(maxWidth: .infinity, alignment: .leading).padding(8)
                Control("xmark.circle", "Hide This Tip") { Aloud.shared.hinted() }.foregroundStyle(Color.ink2)
            }
        }
    }
}
