import Bridge
import SwiftUI

extension Account: Identifiable {
    /// Messages in the lists whose text is still to come. Of the others it is not known yet whether they are recent
    /// enough for their text to be kept here.
    var textLeft: Int64 { max(0, contentLeft - headersLeft) }
}

/// How far getting older mail is, over several accounts. Counts what was here before too, as the numbers next to it
/// do: a download that goes on after a pause does not begin at nothing.
struct Share: Equatable {
    /// The most texts that were still to come. More are found while the list of messages is coming in.
    private var texts: Int64 = 0
    private(set) var done: Int64 = 0
    private(set) var all: Int64 = 1
    /// True if more is here than the last time.
    mutating func count(_ accounts: [Account]) -> Bool {
        let before = done, left = accounts.reduce(0) { $0 + $1.textLeft }
        texts = max(texts, left)
        all = max(1, accounts.reduce(0) { $0 + $1.messages } + texts)
        done = min(all, accounts.reduce(0) { $0 + max(0, $1.messages - $1.headersLeft) } + texts - left)
        return done > before
    }
}

/// Two bars: senders and subjects first, then full messages.
struct Progress: View {
    let account: Account
    @Environment(Mail.self) private var mail
    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            bar("Senders and subjects", account.headersLeft, headers: true)
            #if os(iOS)
            // A phone gets the text of recent mail only, so a share of all messages would never fill up.
            Text(account.textLeft > 0 ? "Full messages: \(account.textLeft.formatted()) of the recent ones still to come" : "Full messages: the recent ones are here").monospacedDigit()
            #else
            bar("Full messages", account.contentLeft, headers: false)
            #endif
        }
        .tint(Color(nsColor: mail.look(account.id).tint.dot))
    }
    private func bar(_ title: String, _ left: Int64, headers: Bool) -> some View {
        let all = max(account.messages, 1), done = max(0, account.messages - left)
        return VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(left == 0 && account.complete ? "\(title): done" : "\(title): \(done.formatted()) of \(account.messages.formatted())\(account.complete ? "" : "+")").monospacedDigit()
                Spacer()
                if left > 0, account.receiveProblem == nil, let s = mail.timeLeft(account, headers: headers) {
                    Text("About \(Duration.seconds(s).formatted(.units(allowed: [.days, .hours, .minutes], width: .wide, maximumUnitCount: 1))) left").foregroundStyle(Color.ink2)
                }
            }
            ProgressView(value: Double(done), total: Double(all)).accessibilityLabel(title)
        }
    }
}
