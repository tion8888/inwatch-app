import Bridge
import SwiftUI

/// Stands above a message that suggests another time for a meeting: when it was planned, when it should be, and what came of it.
struct ProposalCard: View {
    let proposal: MeetingProposal
    @Environment(Mail.self) private var mail

    var body: some View {
        let w = proposal.words, plan: Planner = mail.planner
        VStack(alignment: .leading, spacing: 10) {
            Text(w.title).font(big).fontWeight(.semibold).accessibilityAddTraits(.isHeader)
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 14, verticalSpacing: 6) {
                row("Original", proposal.original.map(plan.full) ?? "Not given in the message")
                row("Proposed", plan.full(proposal.proposed), strong: true)
                // The original time is one to compare with, unless it is unknown or the meeting is at a third one.
                if let now = proposal.now, proposal.outcome == .moved || (proposal.original == nil && proposal.outcome != .accepted) { row("Now", plan.full(now)) }
            }
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: w.icon).accessibilityHidden(true)
                Text("\(Text(w.status).fontWeight(.semibold)) \(w.why)")
            }
            .foregroundStyle(proposal.needsPerson ? Color.needsText : Color.ink)
            .padding(.horizontal, 8).padding(.vertical, 5)
            .background(proposal.needsPerson ? Color.needs : .clear, in: .rect(cornerRadius: 6))
            .padding(.horizontal, -8)
            if let t = proposal.asOf { Text("The calendar cannot be checked right now. This is from \(Words.full(t)).").foregroundStyle(Color.ink2) }
        }
        .font(plain).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
        .padding(12).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 10))
        .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.line) }
        .accessibilityElement(children: .contain).accessibilityIdentifier("proposal")
    }
    private func row(_ name: String, _ time: String, strong: Bool = false) -> some View {
        GridRow {
            Text(name).foregroundStyle(Color.ink2)
            Text(time).fontWeight(strong ? .semibold : .regular)
        }
        .accessibilityElement(children: .ignore).accessibilityLabel("\(name): \(time)")
    }
    #if os(macOS)
    private let plain = Font.system(size: 13), big = Font.system(size: 14)
    #else
    private let plain = Font.footnote, big = Font.subheadline
    #endif
}

extension MeetingProposal {
    /// The person has to answer it.
    var needsPerson: Bool { outcome == .waiting && mine && !own }
    /// Neither Google nor Microsoft says what came of a proposal, so the words say what the calendar shows.
    var words: (title: String, status: String, why: String, icon: String) {
        let title = own ? "You proposed a new time" : "\(by) proposed a new time"
        let still = original == nil ? "The meeting is not at the proposed time." : "The meeting is still at its original time."
        let (status, why, icon): (String, String, String) = switch outcome {
        case .accepted: ("Accepted.", "The meeting is at the proposed time.", "checkmark.circle.fill")
        case .waiting: (needsPerson ? "Waiting for your answer." : "Not accepted yet.", still, "clock")
        case .notAccepted: ("Not accepted.", "The time passed and the meeting had not moved.", "xmark.circle")
        case .moved: ("Not accepted.", "The meeting moved to another time.", "arrow.right.circle")
        case .cancelled: ("Cancelled.", "The meeting does not take place.", "xmark.circle")
        case .replaced: ("Replaced.", "\(own ? "You" : by) proposed another time later.", "arrow.uturn.forward.circle")
        case .notOnCalendar: ("Status unknown.", "The meeting is not on your calendar.", "questionmark.circle")
        case .noCalendar: ("Status unknown.", "InWatch does not have all of this account's calendar.", "questionmark.circle")
        }
        return (title, status, why, icon)
    }
}

extension Planner {
    /// With the year, unless it is this one.
    func full(_ t: MeetingTime) -> String {
        let s = when(t.start, t.end)
        let day: Date? = switch t.start { case .moment(let a, _): a.date; case .day(let d): Self.date(d, calendar) }
        guard let day, !calendar.isDate(day, equalTo: .now, toGranularity: .year) else { return s }
        return "\(s) (\(calendar.component(.year, from: day)))"
    }
}
