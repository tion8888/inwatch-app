import Bridge
import Foundation

/// One conversation in a list. The core packs them exactly like this.
nonisolated struct Entry: Equatable, Sendable {
    var message: Int64 = 0
    var date: Int64 = 0
    var conversation: Int64 = 0
}

/// A list's order with its headings. Table rows count both.
nonisolated struct Listing: Equatable, Sendable {
    struct Section: Equatable, Sendable {
        let title: String
        /// The first entry under it.
        let start: Int
    }
    private(set) var entries: [Entry] = []
    private(set) var sections: [Section] = []

    init() {}
    init(entries: [Entry], sections: [Section]) { (self.entries, self.sections) = (entries, sections) }
    init(packed: Data, heading: (Int64) -> (title: String, start: Int64)) {
        let n = packed.count / MemoryLayout<Entry>.stride
        self.init(entries: [Entry](unsafeUninitializedCapacity: n) { space, count in
            packed.copyBytes(to: UnsafeMutableRawBufferPointer(space))
            count = n
        }, heading: heading)
    }
    /// From new to old.
    init(entries: [Entry], heading: (Int64) -> (title: String, start: Int64)) {
        self.entries = entries
        let n = entries.count
        // Entries go from new to old, so each heading's end can be found by halving.
        var i = 0
        while i < n {
            let h = heading(entries[i].date)
            sections.append(Section(title: h.title, start: i))
            var (low, high) = (i + 1, n)
            while low < high {
                let middle = (low + high) / 2
                if entries[middle].date >= h.start { low = middle + 1 } else { high = middle }
            }
            i = low
        }
    }

    var rows: Int { entries.count + sections.count }

    enum Line: Equatable {
        case heading(String)
        case entry(Int)
    }
    func line(_ row: Int) -> Line {
        var (low, high) = (0, sections.count)
        while high - low > 1 {
            let middle = (low + high) / 2
            if sections[middle].start + middle <= row { low = middle } else { high = middle }
        }
        let first = sections[low].start + low
        return row == first ? .heading(sections[low].title) : .entry(row - low - 1)
    }
    func row(ofEntry i: Int) -> Int {
        i + (sections.lastIndex { $0.start <= i } ?? 0) + 1
    }
    func index(of conversation: Int64) -> Int? { entries.firstIndex { $0.conversation == conversation } }
}
