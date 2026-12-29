import Bridge
import SwiftUI

/// Drafts, or everything not confirmed as sent.
struct OutgoingList: View {
    @Environment(Mail.self) private var mail
    var body: some View {
        let drafts = mail.spot == .drafts, items = mail.outgoing.filter { ($0.state == .draft) == drafts }
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            List(items, id: \.id) { o in
                let s = OutboxState(o, sendProblem: mail.accounts.first { $0.id == o.account }?.sendProblem)
                Button { if drafts { mail.showWindow(o.id) } else { mail.chosenOutgoing = o.id } } label: {
                    VStack(alignment: .leading, spacing: 3) {
                        HStack {
                            Text(o.draft.to.isEmpty ? "Nobody yet" : o.draft.to.short).fontWeight(.semibold)
                            Spacer()
                            if !drafts {
                                Text(s.label).font(.footnote.weight(.semibold)).foregroundStyle(s.needsYou ? Color.needsText : Color.ink2)
                                    .padding(.horizontal, s.needsYou ? 7 : 0).padding(.vertical, 1).background(s.needsYou ? Color.needs : .clear, in: .capsule)
                            }
                        }
                        Text(o.draft.subject.isEmpty ? "No subject" : o.draft.subject)
                        HStack(spacing: 6) { Dot(tint: mail.look(o.account).tint, size: 7); Text("From \(o.draft.from.address)").foregroundStyle(Color.ink2) }.font(.footnote)
                    }
                    .font(.subheadline).foregroundStyle(Color.ink).lineLimit(1).contentShape(.rect)
                }
                .swipeActions { if drafts { Button("Delete", systemImage: "trash", role: .destructive) { mail.discard(o.id) } } }
                .listRowBackground(Color.clear)
            }
            .listStyle(.plain).themed(\.reading)
        }
        .overlay { if items.isEmpty { ContentUnavailableView(drafts ? "No drafts on this iPhone" : "Everything is sent", systemImage: drafts ? "doc.text" : "checkmark.circle") } }
    }
}

/// Why a message is still here, and what to do about it.
struct OutgoingDetail: View {
    @Environment(Mail.self) private var mail
    @State private var last: Outgoing?
    @State private var choosingTime = false
    @State private var asksAgain = false
    @State private var asksDelete = false
    @State private var signingIn = false
    @State private var height: CGFloat = 60

    var body: some View {
        let now = mail.outgoing.first { $0.id == mail.chosenOutgoing }
        ScrollView { if let o = now ?? last { detail(o) } }
            .foregroundStyle(Color.ink).background(Color(nsColor: Theme.reading))
            .safeAreaInset(edge: .bottom, spacing: 0) { NoticeBar() }
            .navigationTitle("Outbox").navigationBarTitleDisplayMode(.inline)
            .onChange(of: now, initial: true) { _, o in
                if let o { last = o }
                // Sent and gone from the Outbox, or back among the drafts.
                if o == nil || o?.state == .draft { mail.chosenOutgoing = nil }
            }
    }
    private func detail(_ o: Outgoing) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            TimelineView(.periodic(from: .now, by: 1)) { _ in
                let s = OutboxState(o, sendProblem: mail.accounts.first { $0.id == o.account }?.sendProblem)
                VStack(alignment: .leading, spacing: 10) {
                    Text(s.label).font(.title3.bold())
                    Text(s.why).font(.subheadline)
                    if let m = s.main { Button(m.rawValue) { act(m, o) }.prominent() }
                    ForEach(s.others, id: \.self) { a in Button(a.rawValue) { act(a, o) }.buttonStyle(.bordered) }
                }
                .padding(16).frame(maxWidth: .infinity, alignment: .leading)
                .background(s.needsYou ? Color.needs : Color(nsColor: Theme.list), in: .rect(cornerRadius: 14))
            }
            VStack(alignment: .leading, spacing: 4) {
                Text(o.draft.subject.isEmpty ? "No subject" : o.draft.subject).font(.headline)
                Text("To \((o.draft.to + o.draft.cc + o.draft.bcc).map(\.long).joined(separator: ", "))\nFrom \(o.draft.from.address)").font(.footnote).foregroundStyle(Color.ink2)
            }
            .textSelection(.enabled)
            let core = mail.core
            TextPage(page: Pages.reading(Bridge.Body(text: o.draft.text, html: o.draft.html, remotePictures: false), pictures: false), name: "Message text", height: $height) { name in
                try? await away {
                    guard let f = try core.draftFiles(draft: o.id).first(where: { $0.contentId == name }) else { return nil }
                    return try core.draftFileData(file: f.id).map { ($0, f.mime) }
                }
            }
            .frame(height: height)
        }
        .padding(16)
        .toolbar { Button("Delete", systemImage: "trash") { asksDelete = true }.disabled([.accepted, .confirmed].contains(o.state)) }
        .sheet(isPresented: $choosingTime) { LaterSheet { reschedule(o, $0) } }
        .sheet(isPresented: $signingIn) { AddAccount(again: mail.accounts.first { $0.id == o.account }) }
        .confirmationDialog("Send it again?", isPresented: $asksAgain, titleVisibility: .visible) {
            Button("Send Again") { mail.attempt { _ = try mail.core.sendAgain(id: o.id) }; mail.readOutgoing() }
        } message: { Text("The first one may have arrived. The recipients could get this message twice.") }
        .confirmationDialog("Delete this message?", isPresented: $asksDelete, titleVisibility: .visible) {
            Button("Delete", role: .destructive) { mail.discard(o.id) }
        } message: { Text("It is removed from this iPhone and will not be sent.") }
    }
    private func act(_ a: OutboxState.Act, _ o: Outgoing) {
        switch a {
        case .undo, .takeBack, .correct: mail.takeBack(o.id)
        case .now: reschedule(o, .now)
        case .time: choosingTime = true
        case .signIn: signingIn = true
        case .retry: mail.core.checkNow(); mail.say(.said("Trying again", id: 0))
        case .check: mail.core.checkNow(); mail.say(.said("Checking the Sent folder", id: 0))
        case .again: asksAgain = true
        case .mark: mail.attempt { _ = try mail.core.markSent(id: o.id) }; mail.readOutgoing()
        case .edit: mail.showWindow(o.id)
        }
    }
    private func reschedule(_ o: Outgoing, _ at: Moment) {
        if mail.attempt({ try mail.core.reschedule(id: o.id, at: at) }) == false {
            mail.problem = "The time could not be changed. The message may already be on its way. You can still take it back."
        }
        mail.readOutgoing()
    }
}

extension Mail {
    func discard(_ id: Int64) {
        if attempt({ try core.discard(id: id) }) == .alreadySent { say(.said("It was already sent", id: 0)) }
        readOutgoing()
    }
}
