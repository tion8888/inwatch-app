import Bridge

/// A folder of an account's own, placed under the folder that it is in.
struct FolderRow: Identifiable, Equatable {
    let place: Place
    let title: String
    let depth: Int
    /// It has folders in it.
    let parent: Bool
    var id: String { "\(place.account)|\(place.label)" }

    static func rows(_ all: [Place], closed: Set<String> = []) -> [FolderRow] {
        let names = Set(all.map(\.name))
        // The nearest folder that exists. Gmail can have "A/B" without "A".
        func home(_ n: String) -> String? {
            var n = n[...]
            while let i = n.lastIndex(of: "/") { n = n[..<i]; if names.contains(String(n)) { return String(n) } }
            return nil
        }
        let inside = Dictionary(grouping: all) { home($0.name) }
        func below(_ n: String?, _ depth: Int) -> [FolderRow] {
            (inside[n] ?? []).flatMap { p in
                let r = FolderRow(place: p, title: n.map { String(p.name.dropFirst($0.count + 1)) } ?? p.name, depth: depth, parent: inside[p.name] != nil)
                return [r] + (r.parent && !closed.contains(r.id) ? below(p.name, depth + 1) : [])
            }
        }
        return below(nil, 0)
    }
}
