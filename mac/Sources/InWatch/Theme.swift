#if os(macOS)
import AppKit
typealias Paint = NSColor
#else
import UIKit
typealias Paint = UIColor
#endif
import SwiftUI

/// How the app is dressed. The colors of each are in docs/ui-spec.md. In all of them, color means which account, or something
/// that needs the person.
enum Theme: String, CaseIterable {
    // As on fabrikant.ai.
    case light, dark, winamp

    var words: String { switch self { case .light: "Light"; case .dark: "Dark"; case .winamp: "Winamp 98 Tribute" } }
    /// Windows are dark in it, whatever the Mac or the iPhone itself is.
    var isDark: Bool { self != .light }
    /// What was kept, or the theme that looks like what the person had: before the first choice, or after that of an earlier theme.
    init(before: String?, dark: Bool) { self = before.flatMap(Theme.init) ?? (dark ? .dark : .light) }

    /// The chosen one. Views that ask for a color are drawn again when it changes.
    static var now: Theme {
        get { Chosen.shared.theme }
        set {
            guard newValue != now else { return }
            Chosen.shared.theme = newValue
            PageView.themeChanged()
        }
    }
    @Observable final class Chosen {
        static let shared = Chosen()
        fileprivate(set) var theme = Theme.light
    }

    /// One color for light and one for dark.
    struct Pair: Sendable {
        let light, dark: UInt32, paint: Paint
        init(_ light: UInt32, _ dark: UInt32) { (self.light, self.dark, paint) = (light, dark, Theme.pair(light, dark)) }
        init(_ one: UInt32) { self.init(one, one) }
        /// For a page.
        var css: String { "light-dark(\(Self.hex(light)),\(Self.hex(dark)))" }
        static func hex(_ v: UInt32) -> String { let s = String(v, radix: 16); return "#" + String(repeating: "0", count: 6 - s.count) + s }
    }
    struct Palette: Sendable {
        let reading, list, line, off, ink, ink2, ink3, selection, main, mainText, tick, needs, needsText: Pair
        /// Behind the folders.
        let sidebar: Pair
    }
    var palette: Palette { self == .winamp ? Self.winampColors : Self.plainColors }

    /// Warm paper and warm black, as on the site.
    private static let plainColors = Palette(
        reading: Pair(0xF6F5F2, 0x101010), list: Pair(0xEFEEEA, 0x151514), line: Pair(0xD9D7D1, 0x2A2A29), off: Pair(0xECEAE5, 0x0A0A0A),
        ink: Pair(0x21211F, 0xF2F2F0), ink2: Pair(0x4D4D49, 0xB9B9B5), ink3: Pair(0x5C5C56, 0x9C9C97), selection: Pair(0xDEDCD6, 0x2B2B2A),
        main: Pair(0x21211F, 0xF2F2F0), mainText: Pair(0xFFFFFF, 0x101010), tick: Pair(0x21211F, 0x6C6C68),
        needs: Pair(0xFFEBC4, 0x3B2D11), needsText: Pair(0x744600, 0xF5C872), sidebar: Pair(0xE8E7E2, 0x1B1B1A))
    /// Blue steel with silver buttons. The green of its displays is only ever inside a display, so it is not taken for an account.
    private static let winampColors = Palette(
        reading: Pair(0x1D222E), list: Pair(0x161B26), line: Pair(0x3C455C), off: Pair(0x171B25),
        ink: Pair(0xE7EAF3), ink2: Pair(0xB0B8CA), ink3: Pair(0xA3ACBE), selection: Pair(0x333B50),
        main: Pair(0xC5CCDD), mainText: Pair(0x1A1F2B), tick: Pair(0x4A5675),
        needs: Pair(0x453205), needsText: Pair(0xFFC233), sidebar: Pair(0x242A3A))

    static var reading: Paint { now.palette.reading.paint }
    static var list: Paint { now.palette.list.paint }
    static var line: Paint { now.palette.line.paint }
    /// Time in the calendar outside working hours.
    static var off: Paint { now.palette.off.paint }
    static var ink: Paint { now.palette.ink.paint }
    static var ink2: Paint { now.palette.ink2.paint }
    static var ink3: Paint { now.palette.ink3.paint }
    static var selection: Paint { now.palette.selection.paint }
    static var main: Paint { now.palette.main.paint }
    static var mainText: Paint { now.palette.mainText.paint }
    /// Behind the white tick of a chosen row on the iPhone.
    static var tick: Paint { now.palette.tick.paint }
    static var needs: Paint { now.palette.needs.paint }
    static var needsText: Paint { now.palette.needsText.paint }
    /// What a search found.
    static let mark = pair(0xFFE08A, 0xE5BE55), markText = pair(0x17202E, 0x17202E)
    /// A display of the Winamp theme: behind it, what it says, and what it says when something needs the person.
    static let display: UInt32 = 0x0D1117, displayText: UInt32 = 0x28F26A, displayNeeds: UInt32 = 0xFFC233

    /// How round a button is.
    static var corner: CGFloat { now == .winamp ? 3 : 11 }

    struct Tint: Sendable {
        let name: String
        let fill, text, dot: Paint
    }
    static let tints = [
        Tint(name: "Violet", fill: pair(0xE9E3FA, 0x372E60), text: pair(0x4A3298, 0xD3C8FF), dot: pair(0x7C5FD3, 0xA48BF0)),
        Tint(name: "Blue", fill: pair(0xD5E7FC, 0x1C3C62), text: pair(0x0E4A8C, 0xBBDAFF), dot: pair(0x2379D6, 0x5BA4F5)),
        Tint(name: "Green", fill: pair(0xCDEBE2, 0x15423A), text: pair(0x0A5646, 0xA9E9D8), dot: pair(0x16917A, 0x3CC0A2)),
        Tint(name: "Rose", fill: pair(0xFBDDE8, 0x5A2239), text: pair(0x8C1D4B, 0xFFC2D8), dot: pair(0xCF3F7C, 0xF07BA8)),
        Tint(name: "Cyan", fill: pair(0xCFECF3, 0x123F4C), text: pair(0x0B5265, 0xA8E4F3), dot: pair(0x148BA8, 0x45BCD8)),
        Tint(name: "Gray", fill: pair(0xE1E5EB, 0x38414E), text: pair(0x3A4656, 0xD5DCE6), dot: pair(0x66758A, 0x9AA8BA)),
    ]

    nonisolated static func pair(_ light: UInt32, _ dark: UInt32) -> Paint {
        // SwiftUI may ask for the color on a background thread. Without @Sendable that would end the app.
        #if os(macOS)
        NSColor(name: nil) { @Sendable a in a.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? rgb(dark) : rgb(light) }
        #else
        UIColor { @Sendable t in t.userInterfaceStyle == .dark ? rgb(dark) : rgb(light) }
        #endif
    }
    nonisolated static func rgb(_ v: UInt32) -> Paint {
        let (r, g, b) = (CGFloat(v >> 16 & 255) / 255, CGFloat(v >> 8 & 255) / 255, CGFloat(v & 255) / 255)
        #if os(macOS)
        return NSColor(srgbRed: r, green: g, blue: b, alpha: 1)
        #else
        return UIColor(red: r, green: g, blue: b, alpha: 1)
        #endif
    }
}

extension Color {
    #if os(iOS)
    /// The same name as on the Mac, so that both can share views.
    init(nsColor c: Paint) { self.init(uiColor: c) }
    #endif
    static var ink: Color { Color(nsColor: Theme.ink) }
    static var ink2: Color { Color(nsColor: Theme.ink2) }
    static var ink3: Color { Color(nsColor: Theme.ink3) }
    static var line: Color { Color(nsColor: Theme.line) }
    static var off: Color { Color(nsColor: Theme.off) }
    static var needs: Color { Color(nsColor: Theme.needs) }
    static var needsText: Color { Color(nsColor: Theme.needsText) }
}

extension Font {
    // On an iPhone, text follows the size that the person chose for all apps.
    #if os(macOS)
    static let formTitle = Font.system(size: 15, weight: .semibold), formText = Font.system(size: 13), note = Font.system(size: 12)
    #else
    static let formTitle = Font.headline, formText = Font.body, note = Font.footnote
    #endif
}

/// The one main action of a screen.
struct MainButton: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(Color(nsColor: Theme.mainText))
            .padding(.horizontal, 14).padding(.vertical, 7)
            .background(Color(nsColor: Theme.main), in: .rect(cornerRadius: Theme.corner)).bevel(Theme.corner, pressed: configuration.isPressed)
            .opacity(!enabled ? 0.45 : configuration.isPressed ? 0.8 : 1)
            .contentShape(.rect)
    }
}

/// A colored dot. The name or address always stands beside it.
struct Dot: View {
    let tint: Theme.Tint
    var size: CGFloat = 9
    var body: some View {
        Circle().fill(Color(nsColor: tint.dot)).frame(width: size, height: size).accessibilityHidden(true)
    }
}

// MARK: The small things of each theme

extension View {
    /// The raised edge of a button in the Winamp theme. The others have none.
    @ViewBuilder func bevel(_ corner: CGFloat, pressed: Bool = false) -> some View {
        if Theme.now == .winamp {
            overlay {
                RoundedRectangle(cornerRadius: corner).strokeBorder(
                    LinearGradient(colors: pressed ? [.black.opacity(0.6), .white.opacity(0.35)] : [.white.opacity(0.65), .black.opacity(0.6)], startPoint: .topLeading, endPoint: .bottomTrailing), lineWidth: 1.5)
                    .allowsHitTesting(false).accessibilityHidden(true)
            }
        } else { self }
    }
    /// A sunken display with green letters.
    func display(needs: Bool = false) -> some View {
        foregroundStyle(Color(nsColor: Theme.rgb(needs ? Theme.displayNeeds : Theme.displayText)))
            .background(Color(nsColor: Theme.rgb(Theme.display)), in: .rect(cornerRadius: 4)).bevel(4, pressed: true)
    }
    #if os(macOS)
    /// The title bar gets the color of the window below it.
    func themedWindow() -> some View {
        containerBackground(Color(nsColor: Theme.reading), for: .window).toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
    }
    #endif
    /// The theme's color behind a list or a form of the system.
    func themed(_ color: KeyPath<Theme.Palette, Theme.Pair>) -> some View {
        scrollContentBackground(.hidden).background(Color(nsColor: Theme.now.palette[keyPath: color].paint), ignoresSafeAreaEdges: .all)
    }
}

#if os(iOS)
/// A list of the system in the theme's colors.
struct ThemedList<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View { List { content.listRowBackground(Row()) }.themed(\.list) }
}
struct ThemedForm<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View { Form { content.listRowBackground(Row()) }.themed(\.list) }
}
/// Behind a row. A view, which asks for the color itself: a list that is open does not take over another color for its rows,
/// and the words of the new theme were then on the rows of the old one.
private struct Row: View {
    var body: some View { Color(nsColor: Theme.reading) }
}
#endif

/// What a conversation is about, above its messages.
struct Subject: View {
    let text: String
    #if os(macOS)
    private let serif = Font.system(size: 22, weight: .semibold, design: .serif), mono = Font.system(size: 15, weight: .medium, design: .monospaced)
    #else
    private let serif = Font.system(.title2, design: .serif, weight: .semibold), mono = Font.system(.callout, design: .monospaced, weight: .medium)
    #endif
    var body: some View {
        switch Theme.now {
        case .light, .dark: Text(text).font(serif)
        case .winamp:
            HStack(alignment: .top, spacing: 12) {
                Text(text).font(mono).frame(maxWidth: .infinity, alignment: .leading)
                Bars().padding(.top, 3)
            }
            .padding(.horizontal, 12).padding(.vertical, 9).display()
        }
    }
}

/// The bars beside a display. They move only while a message is read aloud, because moving all the time would cost power.
struct Bars: View {
    @Environment(\.accessibilityReduceMotion) private var still
    private static let rest: [CGFloat] = [0.75, 1, 0.55, 0.85, 0.4, 0.6, 0.25]
    var body: some View {
        let moving = Aloud.shared.message != nil && Aloud.shared.reader.isGoing && !still
        TimelineView(.animation(minimumInterval: 0.12, paused: !moving)) { t in
            HStack(alignment: .bottom, spacing: 2) {
                ForEach(Self.rest.indices, id: \.self) { i in
                    let n = t.date.timeIntervalSinceReferenceDate
                    let h = moving ? 0.2 + 0.8 * abs(sin(n * (2.1 + Double(i) * 0.7) + Double(i))) : Self.rest[i]
                    Rectangle().frame(width: 3, height: 14 * h)
                }
            }
            .frame(height: 14, alignment: .bottom)
        }
        .accessibilityHidden(true)
    }
}

extension Mail {
    var theme: Theme { setting("theme").flatMap(Theme.init) ?? .light }
    func setTheme(_ t: Theme) {
        set("theme", t.rawValue)
        showTheme()
    }
    func settleTheme(dark: Bool) {
        let old = setting("theme"), t = Theme(before: old, dark: dark)
        if old != t.rawValue { set("theme", t.rawValue) }
    }
}

/// The choice of a theme, for the settings of both apps.
struct ThemePicker: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        Picker("Theme", selection: Binding { mail.theme } set: { mail.setTheme($0) }) { ForEach(Theme.allCases, id: \.self) { Text($0.words).tag($0) } }
    }
}
