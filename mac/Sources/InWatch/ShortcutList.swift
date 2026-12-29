import SwiftUI

/// Every shortcut in one place, from the Help menu.
struct ShortcutList: View {
    private static let mail = [
        ("New message", "⌘N"), ("Send", "⌘Return"), ("Reply", "⌘R"), ("Reply all", "⇧⌘R"), ("Forward", "⌘J"), ("Archive", "⌃E"), ("Delete", "Delete"), ("Snooze", "⌃S"), ("Move to folder", "⇧⌘M"),
        ("Mark as read, unread", "⌘T, ⇧⌘T"), ("Next, previous message", "⌃], ⌃["), ("Search all mail", "⌥⌘F"), ("Find in message", "⌘F"), ("Print", "⌘P"),
    ]
    private static let calendar = [
        ("New event", "⌘N"), ("Edit event", "⌘E"), ("Today", "⌘T"), ("Next, previous", "⌥⌘→, ⌥⌘←"), ("Day, work week, week, month", "⌥⌘1 to ⌥⌘4"),
    ]
    private static let both = [
        ("Mail, Calendar", "⌘1, ⌘2"), ("Undo", "⌘Z"), ("Send and receive now", "⌃⌘K"), ("Read aloud, or stop", "⌥⌘R"), ("Reading: pause", "⌥⌘K"), ("Reading: back, skip 10 seconds", "⌥⌘J, ⌥⌘L"), ("Settings", "⌘,"),
    ]
    var body: some View {
        HStack(alignment: .top, spacing: 36) {
            part("Mail", Self.mail)
            VStack(alignment: .leading, spacing: 22) { part("Calendar", Self.calendar); part("Everywhere", Self.both) }
        }
        .padding(28).fixedSize().background(Color(nsColor: Theme.reading))
    }
    private func part(_ name: String, _ l: [(String, String)]) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            Text(name).font(.system(size: 14, weight: .semibold)).accessibilityAddTraits(.isHeader)
            ForEach(l, id: \.0) { what, keys in
                HStack { Text(what); Spacer(minLength: 20); Text(keys).foregroundStyle(Color.ink2) }.accessibilityElement(children: .combine)
            }
        }
        .font(.system(size: 13)).frame(width: 270)
    }
}
