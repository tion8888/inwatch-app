import AppKit
import Bridge
import SwiftUI
import UniformTypeIdentifiers

/// How each account is doing: when it last worked, what is wrong, and one button that fixes it.
struct AccountsAndSync: View {
    @Environment(Mail.self) private var mail
    @State private var again: Account?
    @State private var adding = false

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { t in
            ScrollView {
                VStack(spacing: 14) {
                    ForEach(mail.accounts, id: \.id) { card($0, t.date) }
                    if !mail.aside.isEmpty { aside }
                }
                .padding(20).frame(maxWidth: .infinity)
            }
        }
        .overlay {
            if mail.accounts.isEmpty {
                ContentUnavailableView { Label("No account yet", systemImage: "tray") } actions: { Button("Add Account") { adding = true } }
            }
        }
        .frame(minWidth: 620, maxWidth: .infinity, minHeight: 360, maxHeight: .infinity)
        .background(Color(nsColor: Theme.list)).foregroundStyle(Color.ink)
        .toolbar {
            Button("Add Account", systemImage: "plus") { adding = true }
            Button("Check Everything Now", systemImage: "arrow.clockwise") { mail.core.checkNow() }
        }
        .sheet(item: $again) { AddAccount(again: $0) }
        .sheet(isPresented: $adding) { AddAccount() }
    }
    private func card(_ a: Account, _ now: Date) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 9) {
                Dot(tint: mail.look(a.id).tint)
                Text(mail.look(a.id).name).font(.system(size: 15, weight: .bold))
                Text(a.address).foregroundStyle(Color.ink2)
            }
            HStack(alignment: .top, spacing: 20) {
                part("Receiving", a.connected ? a.receiveProblem : mail.startProblems[a.id] ?? "Not signed in",
                     a.receivedAt.map { "Checked \(Words.ago($0, now: now))" } ?? "Not checked yet", a)
                part("Sending", a.connected ? a.sendProblem : "Not signed in",
                     a.sendingCheckedAt.map { "Checked \(Words.ago($0, now: now))" } ?? "Not checked yet", a)
                part("Your changes", a.changesProblem,
                     a.changesWaiting == 0 ? "All saved at \(mail.serviceName(a.id))" : "\(Words.count(a.changesWaiting, "change", "changes")) waiting", a)
            }
            if let c = mail.planner.states.first(where: { $0.account == a.id }) {
                part("Calendar", a.connected ? c.problem : "Not signed in", c.incomplete ? "Still being read" : c.checkedAt.map { "Checked \(Words.ago($0, now: now)), \(Words.count(c.events, "event", "events"))" } ?? "Not checked yet", a)
            } else if mail.mailOnly.contains(a.id) {
                VStack(alignment: .leading, spacing: 5) {
                    Label("Calendar", systemImage: "minus").fontWeight(.semibold)
                    Text("Added without calendars").font(.system(size: 12))
                    Button("Set Up Calendars…") { again = a }
                }
            }
            if !a.complete || a.contentLeft > 0 {
                Divider()
                Progress(account: a)
                Text("New mail is not waiting for this.").foregroundStyle(Color.ink2)
            }
            if let e = a.lastError, a.receiveProblem == nil, let at = a.lastErrorAt {
                Text("Last hiccup \(Words.ago(at, now: now)): \(e)").font(.system(size: 12)).foregroundStyle(Color.ink2).textSelection(.enabled)
            }
        }
        .font(.system(size: 13)).padding(20).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: Theme.reading), in: .rect(cornerRadius: 12)).overlay { RoundedRectangle(cornerRadius: 12).stroke(Color.line) }
    }
    private func part(_ title: String, _ problem: String?, _ fine: String, _ a: Account) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Label(title, systemImage: problem == nil ? "checkmark" : "exclamationmark.triangle").fontWeight(.semibold)
            Text(problem ?? fine).font(.system(size: 12)).fixedSize(horizontal: false, vertical: true)
            if let p = problem, OutboxState.needsSignIn(p) {
                Button("Sign In Again") { again = a }
            }
        }
        .foregroundStyle(problem == nil ? Color.ink : Color.needsText).frame(maxWidth: .infinity, alignment: .leading)
    }
    private var aside: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("\(Words.count(Int64(mail.aside.count), "message", "messages")) set aside").font(.system(size: 15, weight: .bold))
            Text("These could not be downloaded so far. Everything else carried on, and InWatch keeps trying them.").foregroundStyle(Color.ink2)
            ForEach(mail.aside, id: \.message) { s in
                Divider()
                HStack {
                    VStack(alignment: .leading) {
                        Text(s.subject.isEmpty ? "Message without a header yet" : s.subject).fontWeight(.semibold)
                        Text("\(mail.look(s.account).name)\(s.date > 0 ? ", \(Words.full(s.date))" : ""). \(s.reason)").font(.system(size: 12)).foregroundStyle(Color.ink2)
                    }
                    Spacer()
                    if mail.service(of: s.account) == .google {
                        Button("Open in Gmail", systemImage: "arrow.up.forward.square") { mail.openInGmail(account: s.account, id: s.remoteId) }
                    }
                }
            }
        }
        .font(.system(size: 13)).padding(20).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: Theme.reading), in: .rect(cornerRadius: 12)).overlay { RoundedRectangle(cornerRadius: 12).stroke(Color.line) }
    }
}

struct FirstSync: View {
    let account: Account
    @Environment(Mail.self) private var mail
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("You can use InWatch now").font(.system(size: 20, weight: .bold))
            Text("Older mail of \(account.address) is still arriving. New mail, opening old messages and sending do not wait for it.")
                .foregroundStyle(Color.ink2).fixedSize(horizontal: false, vertical: true)
            Progress(account: account)
        }
        .font(.system(size: 13)).padding(24).frame(width: 440)
        .background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 14)).frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// Signing in, for a new account or one that needs it again.
struct AddAccount: View {
    var again: Account?
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    private enum Step { case choose, start, other, browser(BrowserSignIn), name(Int64) }
    @State private var step = Step.choose
    @State private var service = Service.google
    @State private var clientID = ""
    @State private var needsApproval = false
    @State private var problem: String?
    @State private var registered = true
    @State private var name = ""
    @State private var color = 0
    @State private var standard = false
    @State private var waiting: Task<Void, Never>?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            switch step {
            case .choose: choose
            case .start: start
            case .other: OtherAccount(again: again, elsewhere: pick, done: added)
            case .browser(let s): browser(s)
            case .name(let id): naming(id)
            }
            if let problem {
                Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText).padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 8)).textSelection(.enabled)
            }
        }
        .font(.system(size: 13)).padding(24).frame(width: 440)
        .onAppear { if let again { pick(mail.service(again)) } }
        .onDisappear { waiting?.cancel() }
    }
    private func pick(_ s: Service) {
        service = s
        if s == .other { step = .other; return }
        registered = ((try? mail.keys.registration(s)) ?? nil) != nil
        step = .start
    }
    @ViewBuilder private var choose: some View {
        Text("Add an account").font(.system(size: 17, weight: .bold))
        ForEach(Service.allCases, id: \.self) { s in
            Button { pick(s) } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(s == .google ? "Google" : s == .microsoft ? "Microsoft 365" : "iCloud, Fastmail or another service").font(.system(size: 14, weight: .semibold))
                    Text(s == .google ? "Gmail and Google Workspace" : s == .microsoft ? "Outlook at work or school" : "With an address and a password").foregroundStyle(Color.ink2)
                }
                .padding(12).frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect)
                .overlay { RoundedRectangle(cornerRadius: 9).stroke(Color.line) }
            }
            .buttonStyle(.plain)
        }
        HStack { Spacer(); Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction) }
    }
    /// An administrator approves once, for everyone in the organization. InWatch is not told about it.
    @ViewBuilder private var approval: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Your organization has to allow InWatch first. Send this link to an administrator. They approve it once for everyone, and then you sign in again.")
                .fixedSize(horizontal: false, vertical: true)
            Button("Copy the Link for an Administrator", systemImage: "doc.on.doc") {
                guard let id = mail.attempt({ try mail.keys.registration(.microsoft) }) ?? nil, let l = mail.attempt({ try microsoftApprovalLink(clientId: id) }) else { return }
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(l, forType: .string)
            }
        }
        .padding(10).frame(maxWidth: .infinity, alignment: .leading).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 8))
    }
    @ViewBuilder private var start: some View {
        Text(again.map { "Sign in to \($0.address) again" } ?? "Add a \(service.name) account").font(.system(size: 17, weight: .bold))
        if registered, needsApproval { approval } else if registered {
            Text("\(service.name) opens in your browser and asks whether InWatch may:")
            VStack(alignment: .leading, spacing: 6) {
                Label("Read your mail and keep a copy on this Mac", systemImage: "envelope")
                Label("Send messages that you write", systemImage: "paperplane")
                Label("Archive, delete, move and mark messages", systemImage: "folder")
                Label("Show and change your calendars", systemImage: "calendar")
            }
            .foregroundStyle(Color.ink2)
            Text("Your sign-in stays in this Mac's Keychain. InWatch never sees your password.").foregroundStyle(Color.ink2)
        } else if service == .microsoft {
            Text("InWatch first needs its own registration with Microsoft. Paste its \"Application (client) ID\" from Microsoft Entra. It is needed once and stays in this Mac's Keychain.")
                .fixedSize(horizontal: false, vertical: true)
            TextField("Application (client) ID", text: $clientID)
        } else {
            Text("InWatch first needs its own registration with Google, a small file named client_secret….json that you download from Google Cloud. It is needed once and stays in this Mac's Keychain.")
                .fixedSize(horizontal: false, vertical: true)
        }
        HStack {
            Spacer()
            Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
            if registered { Button(needsApproval ? "Try Signing In Again" : "Continue in Browser", action: signIn).keyboardShortcut(.defaultAction) } else if service == .microsoft {
                Button("Continue", action: saveClientID).keyboardShortcut(.defaultAction).disabled(clientID.isEmpty)
            } else {
                Button("Choose File…", action: chooseRegistration).keyboardShortcut(.defaultAction)
            }
        }
    }
    @ViewBuilder private func browser(_ s: BrowserSignIn) -> some View {
        Text("Finish signing in with your browser").font(.system(size: 17, weight: .bold))
        HStack { ProgressView().controlSize(.small); Text("InWatch continues by itself when \(service.name) is done.") }
        if service == .microsoft { if needsApproval { approval } else { Button("Microsoft says I need approval") { needsApproval = true }.buttonStyle(.link) } }
        HStack {
            Button("Open the Page Again") { open(s) }
            Button("Copy Its Link") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(s.url(), forType: .string) }
            Spacer()
            Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
        }
    }
    @ViewBuilder private func naming(_ id: Int64) -> some View {
        Text(mail.accounts.first { $0.id == id }?.address ?? "").font(.system(size: 17, weight: .bold))
        TextField("Name", text: $name)
        Picker("Color", selection: $color) { ForEach(Theme.tints.indices, id: \.self) { i in Text(Theme.tints[i].name).tag(i) } }
        Toggle("Use this address for new messages", isOn: $standard)
        HStack {
            Spacer()
            Button("Done") {
                mail.setLook(Look(name: name.isEmpty ? "Account" : name, color: color), for: id)
                if standard, let s = mail.senders.first(where: { $0.account == id && $0.main }) ?? mail.senders.first(where: { $0.account == id }) { mail.setNewFrom(s) }
                dismiss()
            }
            .keyboardShortcut(.defaultAction)
        }
    }

    private func saveClientID() {
        do {
            let id = clientID.trimmingCharacters(in: .whitespacesAndNewlines)
            // The core knows what one looks like.
            _ = try microsoftApprovalLink(clientId: id)
            try mail.keys.save(registration: id, .microsoft)
            (registered, problem) = (true, nil)
        } catch { problem = error.words }
    }
    private func chooseRegistration() {
        let p = NSOpenPanel()
        p.allowedContentTypes = [.json]
        p.message = "Choose the file you downloaded from Google Cloud"
        guard p.runModal() == .OK, let u = p.url else { return }
        do {
            let s = try String(contentsOf: u, encoding: .utf8)
            // The core knows whether it is the right kind of file.
            _ = try mail.core.signInWithGoogle(registration: s, testServer: nil)
            try mail.keys.save(registration: s, .google)
            (registered, problem) = (true, nil)
        } catch { problem = error.words }
    }
    private func signIn() {
        problem = nil
        do {
            guard let r = try mail.keys.registration(service) else { registered = false; return }
            let test = (mail.keys as? Demo)?.server(service)
            let s = try service == .google ? mail.core.signInWithGoogle(registration: r, testServer: test) : mail.core.signInWithMicrosoft(clientId: r, testServer: test)
            step = .browser(s)
            open(s)
            waiting = Task {
                do {
                    let done = try await s.finish()
                    guard !Task.isCancelled else { return }
                    if let again, again.address.caseInsensitiveCompare(done.address) != .orderedSame {
                        throw VaultError("You signed in as \(done.address), but this is \(again.address). Please choose that account in the browser.")
                    }
                    let first = mail.accounts.isEmpty
                    added(try mail.use(done, of: service), first: first)
                } catch {
                    guard !Task.isCancelled else { return }
                    let w = error.words
                    needsApproval = service == .microsoft && w.contains("administrator")
                    problem = needsApproval ? nil : w.contains("cancelled in the browser") ? "The sign-in was cancelled in the browser. No account was added." : w
                    step = .start
                }
            }
        } catch { problem = error.words }
    }
    private func added(_ id: Int64, first: Bool) {
        if again != nil { return dismiss() }
        (name, color, standard) = (mail.look(id).name, mail.look(id).color, first)
        step = .name(id)
    }
    private func open(_ s: BrowserSignIn) { if let u = URL(string: s.url()) { DemoControl.takes?(u) ?? { _ = NSWorkspace.shared.open(u) }() } }
}
