import KokoroLite
import SwiftUI

/// The notices that must go with the work of others inside InWatch.
struct Licenses: View {
    var body: some View {
        ThemedList { ForEach(KokoroLite.notices, id: \.self) { n in NavigationLink(n.deletingPathExtension().lastPathComponent) { LicenseText(file: n) } } }
            .foregroundStyle(Color.ink).navigationTitle("Licenses").navigationBarTitleDisplayMode(.inline)
    }
}

private struct LicenseText: View {
    let file: URL
    /// In paragraphs, because one of them has thousands of lines.
    @State private var parts: [String] = []
    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 10) {
                ForEach(parts.indices, id: \.self) { Text(verbatim: parts[$0]).font(.footnote).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }
            }
            .padding()
        }
        .foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
        .navigationTitle(file.deletingPathExtension().lastPathComponent).navigationBarTitleDisplayMode(.inline)
        .task { parts = ((try? String(contentsOf: file, encoding: .utf8)) ?? "").replacing("\r\n", with: "\n").split(separator: "\n\n").map { $0.trimmingCharacters(in: .newlines) }.filter { !$0.isEmpty } }
    }
}
