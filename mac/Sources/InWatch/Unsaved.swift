import Bridge
import SwiftUI

/// A change the service does not have. Nothing the person entered is lost.
struct Unsaved: View {
    let change: UnsavedEvent
    let plan: Planner
    @Environment(Mail.self) private var mail
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("Only on \(Words.here)", systemImage: "exclamationmark.triangle").fontWeight(.semibold)
            Text("\(change.what) not saved to \(mail.serviceName(change.account)). \(change.reason ?? "")").fixedSize(horizontal: false, vertical: true)
            if let n = change.nextStep { Text(n).fixedSize(horizontal: false, vertical: true) }
            if let t = change.theirs {
                Text("The other version: \(t.title), \(plan.when(t))").fixedSize(horizontal: false, vertical: true)
                Button("Keep Mine") { plan.settle(change, .mine) }
                Button("Use the Other Version") { plan.settle(change, .discard) }
            } else if change.onlyAsNew {
                Button("Save as a New Event") { plan.settle(change, .new) }
                Button("Discard My Change") { plan.settle(change, .discard) }
            } else {
                HStack { Button("Try Now") { plan.settle(change, .again) }; Button("Discard") { plan.settle(change, .discard) } }
            }
        }
        .font(.note).foregroundStyle(Color.needsText).padding(10).frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 8))
    }
}
