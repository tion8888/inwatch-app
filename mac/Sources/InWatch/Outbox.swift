import Bridge
import SwiftUI

/// What the Outbox says about a message, following the table in docs/ui-spec.md.
struct OutboxState {
    enum Act: String {
        case undo = "Undo Send", now = "Send Now", time = "Change Time", signIn = "Sign In Again", retry = "Try Now", takeBack = "Take Back"
        case correct = "Correct and Send", check = "Check Sent Again", again = "Send Again Anyway", mark = "Mark as Sent", edit = "Continue Writing"
    }
    let label: String
    let why: String
    var main: Act?
    var others: [Act] = []
    var needsYou = false

    /// Whether a new sign-in would fix this, as opposed to waiting for the network.
    static func needsSignIn(_ problem: String) -> Bool {
        let p = problem.lowercased()
        return p.contains("sign in") || p.contains("signed in") || p.contains("permission")
    }
    init(_ o: Outgoing, sendProblem: String?, now: Moment = .now) {
        let at = o.sendAt ?? now
        let reason = [o.reason, o.nextStep].compactMap { $0 }.map { $0.hasSuffix(".") ? $0 : $0 + "." }.joined(separator: " ")
        switch o.state {
        case .draft: (label, why, main) = ("Draft", "Saved on \(Words.here).", .edit)
        case _ where o.takingBack:
            (label, why) = ("Checking", "InWatch is checking that the message was not sent before it gives it back.")
        case .queued where at > now + 60_000:
            (label, why, main, others) = (Words.planned(at.date), "\(Words.here.prefix(1).uppercased() + Words.here.dropFirst()) sends it then. If InWatch is not open, it goes out when you next open it.", .time, [.now, .takeBack])
        case .queued where at > now:
            (label, why, main, others) = ("Sending", "You can still undo this.", .undo, [.now])
        case .queued, .submitting:
            if let p = sendProblem {
                (label, why, main, others, needsYou) = ("Not sent", reason.isEmpty ? p : reason, Self.needsSignIn(p) ? .signIn : .retry, [.takeBack], true)
            } else if now - at > 30_000 {
                (label, why, main) = ("Waiting", reason.isEmpty ? "InWatch keeps trying." : reason, .takeBack)
            } else {
                (label, why, others) = ("Sending", "On its way to the mail server.", [.takeBack])
            }
        case .failed: (label, why, main, needsYou) = ("Not sent", reason, .correct, true)
        case .uncertain: (label, why, main, others, needsYou) = ("Unclear", reason, .check, [.again, .mark], true)
        case .accepted: (label, why) = ("Sent, checking", "The mail server accepted it. InWatch is waiting to see it in the Sent folder.")
        case .confirmed: (label, why) = ("Sent", "It is in the Sent folder.")
        }
    }
}

#if os(macOS)
import AppKit

struct OutgoingList: View {
    @Environment(Mail.self) private var mail
    private var drafts: Bool { mail.spot == .drafts }
    private var items: [Outgoing] { mail.outgoing.filter { ($0.state == .draft) == drafts } }

    var body: some View {
        @Bindable var mail = mail
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            List(items, id: \.id, selection: $mail.chosenOutgoing) { o in
                let s = OutboxState(o, sendProblem: mail.accounts.first { $0.id == o.account }?.sendProblem)
                VStack(alignment: .leading, spacing: 3) {
                    HStack {
                        Text(o.draft.to.isEmpty ? "Nobody yet" : o.draft.to.short).fontWeight(.semibold).lineLimit(1)
                        Spacer()
                        if !drafts {
                            Text(s.label).font(.system(size: 12, weight: .semibold)).foregroundStyle(s.needsYou ? Color.needsText : Color.ink2)
                                .padding(.horizontal, s.needsYou ? 7 : 0).padding(.vertical, 1).background(s.needsYou ? Color.needs : .clear, in: .capsule)
                        }
                    }
                    Text(o.draft.subject.isEmpty ? "No subject" : o.draft.subject).lineLimit(1)
                    HStack(spacing: 6) { Dot(tint: mail.look(o.account).tint, size: 7); Text("From \(o.draft.from.address)").foregroundStyle(Color.ink2) }.font(.system(size: 12))
                }
                .font(.system(size: 13)).padding(.vertical, 6).accessibilityElement(children: .combine)
            }
            .scrollContentBackground(.hidden)
        }
        .background(Color(nsColor: Theme.list))
        .overlay { if items.isEmpty { ContentUnavailableView(drafts ? "No drafts on this Mac" : "Everything is sent", systemImage: drafts ? "doc.text" : "checkmark.circle") } }
        .overlay(alignment: .bottom) { NoticeBar() }
        .contextMenu(forSelectionType: Int64.self) { _ in } primaryAction: { ids in if drafts, let id = ids.first { mail.showWindow(id) } }
        .navigationTitle(drafts ? "Drafts" : "Outbox")
        .navigationSubtitle(drafts ? "On this Mac only" : "Everything not confirmed as sent")
    }
}

struct OutgoingDetail: View {
    let message: Outgoing
    @Environment(Mail.self) private var mail
    @State private var choosingTime = false
    @State private var asksAgain = false
    @State private var asksDelete = false
    @State private var signingIn = false
    @State private var height: CGFloat = 40
    @State private var files: [DraftFile] = []

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            let s = OutboxState(message, sendProblem: mail.accounts.first { $0.id == message.account }?.sendProblem)
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    VStack(alignment: .leading, spacing: 10) {
                        Text(s.label).font(.system(size: 20, weight: .bold))
                        Text(s.why).fixedSize(horizontal: false, vertical: true)
                        HStack {
                            if let m = s.main { Button(m.rawValue) { act(m) }.buttonStyle(MainButton()) }
                            ForEach(s.others, id: \.self) { a in Button(a.rawValue) { act(a) }.controlSize(.large) }
                        }
                    }
                    .padding(20).frame(maxWidth: .infinity, alignment: .leading)
                    .background(s.needsYou ? Color.needs : Color(nsColor: Theme.list), in: .rect(cornerRadius: 12))
                    .popover(isPresented: $choosingTime) { LaterPicker { at in choosingTime = false; reschedule(at) } }
                    Divider()
                    VStack(alignment: .leading, spacing: 5) {
                        Text(message.draft.subject.isEmpty ? "No subject" : message.draft.subject).font(.system(size: 16, weight: .bold))
                        Text("To \((message.draft.to + message.draft.cc + message.draft.bcc).map(\.long).joined(separator: ", "))").foregroundStyle(Color.ink2)
                        Text("From \(message.draft.from.address)").foregroundStyle(Color.ink2)
                    }
                    .textSelection(.enabled)
                    if !files.isEmpty {
                        VStack(alignment: .leading, spacing: 5) {
                            ForEach(files, id: \.id) { f in
                                Label { Text("\(Text(f.name).fontWeight(.medium))  \(Text(Words.size(f.size)).foregroundStyle(Color.ink2))") } icon: { Image(systemName: "doc.text") }
                            }
                        }
                    }
                    HStack {
                        if message.state != .draft {
                            Button("Move to Drafts", systemImage: "arrow.uturn.backward") { mail.takeBack(message.id) }.disabled([.accepted, .confirmed].contains(message.state))
                        }
                        Button("Copy to New Draft", systemImage: "square.on.square") { copy() }
                        Button("Delete", systemImage: "trash") { asksDelete = true }.disabled([.accepted, .confirmed].contains(message.state))
                    }
                    .controlSize(.large)
                    OutgoingPage(message: message, height: $height).frame(height: height)
                }
                .font(.system(size: 13)).padding(32)
            }
        }
        .task(id: message.id) { files = mail.attempt { try mail.core.draftFiles(draft: message.id) } ?? [] }
        .sheet(isPresented: $signingIn) { AddAccount(again: mail.accounts.first { $0.id == message.account }) }
        .confirmationDialog("Send it again?", isPresented: $asksAgain) {
            Button("Send Again") { mail.attempt { _ = try mail.core.sendAgain(id: message.id) }; mail.readOutgoing() }
        } message: { Text("The first one may have arrived. The recipients could get this message twice.") }
        .confirmationDialog("Delete this message?", isPresented: $asksDelete) {
            Button("Delete", role: .destructive) { delete() }
        } message: { Text("It is removed from this Mac and will not be sent.") }
    }
    private func act(_ a: OutboxState.Act) {
        switch a {
        case .undo, .takeBack, .correct: mail.takeBack(message.id)
        case .now: reschedule(.now)
        case .time: choosingTime = true
        case .signIn: signingIn = true
        case .retry: mail.core.checkNow(); mail.say(.said("Trying again", id: 0))
        case .check: mail.core.checkNow(); mail.say(.said("Checking the Sent folder", id: 0))
        case .again: asksAgain = true
        case .mark: mail.attempt { _ = try mail.core.markSent(id: message.id) }; mail.readOutgoing()
        case .edit: mail.showWindow(message.id)
        }
    }
    private func reschedule(_ at: Moment) {
        if mail.attempt({ try mail.core.reschedule(id: message.id, at: at) }) == false {
            mail.problem = "The time could not be changed. The message may already be on its way. You can still take it back."
        }
        mail.readOutgoing()
    }
    private func copy() {
        if let id = mail.attempt({ try mail.core.copyToDraft(id: message.id) }) ?? nil { mail.showWindow(id) }
    }
    private func delete() {
        if mail.attempt({ try mail.core.discard(id: message.id) }) == .alreadySent { mail.say(.said("It was already sent", id: 0)) }
        mail.readOutgoing()
    }
}

/// The text of a message that is not sent yet.
private struct OutgoingPage: NSViewRepresentable {
    let message: Outgoing
    @Binding var height: CGFloat
    @Environment(Mail.self) private var mail
    func makeNSView(context: Context) -> PageView { PagePool.take() }
    static func dismantleNSView(_ v: PageView, coordinator: ()) { PagePool.give(v) }
    func updateNSView(_ v: PageView, context: Context) {
        let height = $height, core = mail.core, id = message.id
        v.onHeight = { h in if h > 0, abs(h - height.wrappedValue) > 0.5 { height.wrappedValue = h } }
        let b = Bridge.Body(text: message.draft.text, html: message.draft.html, remotePictures: false)
        v.show(Pages.reading(b, pictures: false)) { name in
            try? await away {
                guard let f = try core.draftFiles(draft: id).first(where: { $0.contentId == name }) else { return nil }
                return try core.draftFileData(file: f.id).map { ($0, f.mime) }
            }
        }
    }
}
#endif
