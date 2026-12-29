import SwiftUI

/// A short menu that can open the list of every time zone. A menu holding all of them takes a third of
/// a second to build, whether or not anyone opens it.
struct ZoneButton<Items: View, Name: View>: View {
    @ViewBuilder let items: (_ more: @escaping () -> Void) -> Items
    @ViewBuilder let label: () -> Name
    let choose: (TimeZone) -> Void
    @State private var open = false
    var body: some View {
        Menu { items { open = true } } label: { label() }
            .popover(isPresented: $open, arrowEdge: .bottom) { ZonePicker { open = false; choose($0) } }
    }
}

/// A button that opens the list of every time zone.
struct ZoneChoice: View {
    let title: String
    let choose: (TimeZone) -> Void
    @State private var open = false
    var body: some View {
        Button(title) { open = true }.popover(isPresented: $open, arrowEdge: .bottom) { ZonePicker { open = false; choose($0) } }
    }
}

/// Every time zone, found by typing part of its name.
struct ZonePicker: View {
    struct Entry: Identifiable, Sendable {
        let zone: TimeZone, city: String, about: String, words: String
        var id: String { zone.identifier }
    }
    let choose: (TimeZone) -> Void
    @State private var text = ""
    @State private var all: [Entry] = []
    @State private var chosen: String?
    @FocusState private var typing: Bool
    private static var kept: [Entry] = []

    static func find(_ s: String, in l: [Entry]) -> [Entry] {
        let words = s.split(separator: " ")
        guard !words.isEmpty else { return l }
        // Cities that begin with what was typed come first.
        let l = l.filter { e in words.allSatisfy { e.words.localizedStandardContains($0) } }
        func first(_ e: Entry) -> Bool { e.city.range(of: s.trimmingCharacters(in: .whitespaces), options: [.anchored, .caseInsensitive, .diacriticInsensitive]) != nil }
        return l.filter(first) + l.filter { !first($0) }
    }
    nonisolated static func entries(_ now: Date) -> [Entry] {
        TimeZone.knownTimeZoneIdentifiers.filter { $0.contains("/") }.compactMap(TimeZone.init(identifier:)).map { z in
            let city = Zones.city(z), name = Zones.name(z), m = z.secondsFromGMT(for: now) / 60
            let offset = "GMT\(m < 0 ? "−" : "+")\(abs(m) / 60)" + (m % 60 == 0 ? "" : String(format: ":%02d", abs(m) % 60))
            return Entry(zone: z, city: city, about: name == city ? offset : "\(name), \(offset)", words: "\(city) \(name) \(offset) \(z.identifier) \(z.abbreviation(for: now) ?? "")")
        }
        .sorted { $0.city.localizedStandardCompare($1.city) == .orderedAscending }
    }

    var body: some View {
        let found = Self.find(text, in: all)
        VStack(spacing: 8) {
            TextField("City or time zone", text: $text).accessibilityLabel("City or time zone").textFieldStyle(.roundedBorder).focused($typing)
                .onSubmit { if let e = found.first(where: { $0.id == chosen }) ?? found.first { choose(e.zone) } }
                .onKeyPress(.downArrow) { step(1, found); return .handled }
                .onKeyPress(.upArrow) { step(-1, found); return .handled }
            ScrollViewReader { p in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(found) { e in
                            Button { choose(e.zone) } label: {
                                VStack(alignment: .leading, spacing: 1) { Text(e.city).foregroundStyle(Color.ink); Text(e.about).font(.system(size: 11)).foregroundStyle(Color.ink2) }
                                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 8).padding(.vertical, 5)
                                    .background(e.id == chosen ? Color.accentColor.opacity(0.2) : .clear, in: .rect(cornerRadius: 6)).contentShape(.rect)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .onChange(of: chosen) { if let chosen { p.scrollTo(chosen) } }
            }
            .overlay { if found.isEmpty && !all.isEmpty { Text("No such place").foregroundStyle(Color.ink2) } }
        }
        .padding(12).frame(width: 300, height: 340)
        .onChange(of: text) { chosen = nil }
        .task {
            typing = true
            if Self.kept.isEmpty { let now = Date.now; Self.kept = await Task.detached { Self.entries(now) }.value }
            all = Self.kept
        }
    }
    private func step(_ by: Int, _ l: [Entry]) {
        guard !l.isEmpty else { return }
        let i = l.firstIndex { $0.id == chosen } ?? (by > 0 ? -1 : 1)
        chosen = l[min(max(i + by, 0), l.count - 1)].id
    }
}
