import AuthenticationServices
import Bridge
import SwiftUI

/// How each account is doing: when it last worked, what is wrong, and one button that fixes it.
struct AccountsAndSync: View {
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var adding = false
    @State private var again: Account?
    @State private var removing: Account?

    var body: some View {
        NavigationStack {
            // An open menu loses a tap when the list changes, so whatever reads the accounts is apart, and only the times in it run on.
            ThemedList {
                Apart { ForEach(mail.accounts, id: \.id) { a in Section { account(a) } header: { header(a) } } }
                Apart { if Downloads.waits(mail) { Downloading() } }
                Section { Button("Add Account", systemImage: "plus") { adding = true } }
                Apart { if !mail.accounts.isEmpty { Section { NavigationLink("Rules") { RuleList() } } } }
                Apart { if !mail.accounts.isEmpty { Kept() } }
                Section { ThemePicker() }
                Apart {
                    if mail.senders.count > 1 {
                        Section { Picker("New messages from", selection: Binding { mail.newFrom } set: { if let s = $0 { mail.setNewFrom(s) } }) { ForEach(mail.senders, id: \.self) { Text($0.address).tag(Optional($0)) } } }
                    }
                }
                Section {
                    NavigationLink("Sync Log") { SyncLogScreen() }
                    NavigationLink("Licenses") { Licenses() }
                }
            }
            .foregroundStyle(Color.ink)
            .overlay { Apart { if mail.accounts.isEmpty { ContentUnavailableView("No account yet", systemImage: "tray") } } }
            .navigationTitle("Accounts and Sync").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Close", systemImage: "xmark") { dismiss() } }
                ToolbarItem(placement: .primaryAction) { Button("Check Everything Now", systemImage: "arrow.clockwise") { mail.core.checkNow() } }
            }
        }
        .sheet(isPresented: $adding) { AddAccount() }
        .sheet(item: $again) { AddAccount(again: $0) }
        .sheet(item: $removing) { RemoveAccount(account: $0) }
        .problems(when: !adding && again == nil && removing == nil)
    }
    private func header(_ a: Account) -> some View {
        HStack(spacing: 8) { Dot(tint: mail.look(a.id).tint); Text(mail.look(a.id).name).font(.headline); Text(a.address).lineLimit(1) }.textCase(nil)
    }
    @ViewBuilder private func account(_ a: Account) -> some View {
        part("Receiving", a.connected ? a.receiveProblem : mail.startProblems[a.id] ?? "Not signed in", a) { Checked(at: a.receivedAt) }
        part("Sending", a.connected ? a.sendProblem : "Not signed in", a) { Checked(at: a.sendingCheckedAt) }
        part("Your changes", a.changesProblem, a) { Text(a.changesWaiting == 0 ? "All saved at \(mail.serviceName(a.id))" : "\(Words.count(a.changesWaiting, "change", "changes")) waiting") }
        if !a.complete || a.contentLeft > 0 {
            Progress(account: a).font(.footnote)
        }
        NavigationLink("Name, Color and Signature") { AccountSettings(account: a) }
        Button("Remove Account…", role: .destructive) { removing = a }.foregroundStyle(.red)
    }
    @ViewBuilder private func part(_ title: String, _ problem: String?, _ a: Account, @ViewBuilder fine: () -> some View) -> some View {
        Label {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.subheadline.weight(.semibold))
                Group { if let problem { Text(problem) } else { fine() } }.font(.footnote)
            }
        } icon: { Image(systemName: problem == nil ? "checkmark" : "exclamationmark.triangle") }
        .foregroundStyle(problem == nil ? Color.ink : Color.needsText)
        if let p = problem, OutboxState.needsSignIn(p) { Button("Sign In Again") { again = a } }
    }
}

/// Redrawn by itself when something changes that only it reads.
private struct Apart<Content: View>: View {
    @ViewBuilder let content: () -> Content
    var body: some View { content() }
}

private struct Checked: View {
    let at: Moment?
    var body: some View {
        if let at { TimelineView(.periodic(from: .now, by: 1)) { t in Text("Checked \(Words.ago(at, now: t.date))") } } else { Text("Not checked yet") }
    }
}

/// How much old mail stays on the phone.
private struct Kept: View {
    @Environment(Mail.self) private var mail
    @State private var days: UInt32?
    @State private var used: Int64?
    var body: some View {
        Section {
            Picker("Keep on this iPhone", selection: Binding { days } set: { d in
                if mail.attempt({ try mail.core.setKeepDays(days: d) }) != nil { days = d }
            }) {
                ForEach(Set([30, 90, 365] + (days.map { [$0] } ?? [])).sorted(), id: \.self) { Text($0 == 365 ? "Mail of 1 year" : "Mail of \($0) days").tag(Optional($0)) }
                Text("All mail").tag(UInt32?.none)
            }
            if let used { LabeledContent("Space used", value: Words.size(used)) }
        } footer: {
            Text(days == nil ? "Everything is downloaded, also attachments." : "Older messages stay in every list. Their text and attachments are downloaded when you open them. Flagged mail always stays here.")
        }
        .onAppear { days = (try? mail.core.keepDays()) ?? nil }
        .task {
            while !Task.isCancelled {
                let core = mail.core
                if let s = try? await away({ try core.space() }) { used = Int64(s.used) }
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }
}

private struct AccountSettings: View {
    let account: Account
    @Environment(Mail.self) private var mail
    @State private var name = ""
    var body: some View {
        ThemedForm {
            TextField("Name", text: $name).onChange(of: name) { if !name.isEmpty { var l = mail.look(account.id); l.name = name; mail.setLook(l, for: account.id) } }
            ColorPick(color: Binding { mail.look(account.id).color } set: { c in var l = mail.look(account.id); l.color = c; mail.setLook(l, for: account.id) })
            Picker("Notifications", selection: Binding { mail.notifies(account.id) } set: { mail.set("account.\(account.id).notify", $0.rawValue) }) {
                ForEach(Notifier.Choice.allCases, id: \.self) { Text($0.words).tag($0) }
            }
            Section("Signature") {
                ForEach(mail.senders.filter { $0.account == account.id }, id: \.address) { s in
                    NavigationLink(s.address) {
                        ScrollView { SignatureEditor(sender: s).padding(16) }
                            .foregroundStyle(Color.ink).tint(Color.ink).background(Color(nsColor: Theme.reading)).navigationTitle("Signature").navigationBarTitleDisplayMode(.inline)
                    }
                }
            }
        }
        .navigationTitle(account.address).onAppear { name = mail.look(account.id).name }
    }
}
private struct ColorPick: View {
    @Binding var color: Int
    var body: some View {
        Picker("Color", selection: Binding { color % Theme.tints.count } set: { color = $0 }) { ForEach(Theme.tints.indices, id: \.self) { i in Text(Theme.tints[i].name).tag(i) } }
    }
}

/// Signing in, for a new account or one that needs it again.
struct AddAccount: View {
    var again: Account?
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @Environment(\.webAuthenticationSession) private var web
    private enum Step { case choose, start, other, name(Int64) }
    @State private var step = Step.choose
    @State private var service = Service.google
    @State private var registered = true
    @State private var clientID = ""
    @State private var needsApproval = false
    @State private var problem: String?
    @State private var working: Task<Void, Never>?
    @State private var name = ""
    @State private var color = 0
    @State private var standard = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    switch step {
                    case .choose: choose
                    case .start: start
                    case .other: OtherAccount(again: again, elsewhere: pick, done: added)
                    case .name(let id): naming(id)
                    }
                    if let problem {
                        Label(problem, systemImage: "exclamationmark.triangle").font(.subheadline).foregroundStyle(Color.needsText).padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 10)).textSelection(.enabled)
                    }
                }
                .padding(20)
            }
            .foregroundStyle(Color.ink).textFieldStyle(.roundedBorder).textInputAutocapitalization(.never).autocorrectionDisabled()
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { if !added { ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { dismiss() } } } }
        }
        .onAppear { if let again, case .choose = step { pick(mail.service(again)) } }
        .onDisappear { working?.cancel() }
    }
    /// Only its name is left to choose.
    private var added: Bool { if case .name = step { true } else { false } }
    private func pick(_ s: Service) {
        service = s
        if s == .other { step = .other; return }
        registered = ((try? mail.keys.registration(s)) ?? nil) != nil
        step = .start
    }
    @ViewBuilder private var choose: some View {
        Text("Add an account").font(.title2.bold())
        ForEach(Service.allCases, id: \.self) { s in
            Button { pick(s) } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(s == .google ? "Google" : s == .microsoft ? "Microsoft 365" : "iCloud, Fastmail or another service").fontWeight(.semibold)
                    Text(s == .google ? "Gmail and Google Workspace" : s == .microsoft ? "Outlook at work or school" : "With an address and a password").font(.subheadline).foregroundStyle(Color.ink2)
                }
                .padding(14).frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect).overlay { RoundedRectangle(cornerRadius: 12).stroke(Color.line) }
            }
            .buttonStyle(.plain)
        }
    }
    @ViewBuilder private var start: some View {
        Text(again.map { "Sign in to \($0.address) again" } ?? "Add a \(service.name) account").font(.title2.bold())
        if registered {
            if needsApproval, let id = (try? mail.keys.registration(.microsoft)) ?? nil, let l = (try? microsoftApprovalLink(clientId: id)).flatMap(URL.init) {
                Text("Your organization has to allow InWatch first. Send this link to an administrator. They approve it once for everyone, and then you sign in again.")
                ShareLink("Send the Link", item: l)
            }
            Text("\(service.name) asks whether InWatch may:")
            VStack(alignment: .leading, spacing: 8) {
                Label("Read your mail and keep a copy on this iPhone", systemImage: "envelope")
                Label("Send messages that you write", systemImage: "paperplane")
                Label("Archive, delete, move and mark messages", systemImage: "folder")
                Label("Show and change your calendars", systemImage: "calendar")
            }
            .foregroundStyle(Color.ink2)
            Text("Your sign-in stays in the Keychain of this iPhone. InWatch never sees your password.").foregroundStyle(Color.ink2)
            Button("Continue", action: signIn).prominent().controlSize(.large).disabled(working != nil)
        } else {
            Text(service == .google ? "This copy of InWatch was built without its registration with Google. Paste the client ID of the type “iOS” from Google Cloud. It is needed once."
                : "This copy of InWatch was built without its registration with Microsoft. Paste its “Application (client) ID” from Microsoft Entra. It is needed once.")
            TextField("Client ID", text: $clientID)
            Button("Save", action: register).prominent().disabled(clientID.isEmpty)
        }
    }
    @ViewBuilder private func naming(_ id: Int64) -> some View {
        Text(mail.accounts.first { $0.id == id }?.address ?? "").font(.title2.bold())
        TextField("Name", text: $name)
        HStack { Text("Color"); Spacer(); ColorPick(color: $color) }
        Toggle("Use this address for new messages", isOn: $standard)
        Button("Done") {
            mail.setLook(Look(name: name.isEmpty ? "Account" : name, color: color), for: id)
            if standard, let s = mail.senders.first(where: { $0.account == id && $0.main }) ?? mail.senders.first(where: { $0.account == id }) { mail.setNewFrom(s) }
            dismiss()
        }
        .prominent().controlSize(.large)
    }

    private func page(_ registration: String) throws -> BrowserSignIn {
        let test = (mail.keys as? Demo)?.server(service)
        return try service == .google ? mail.core.signInWithGoogleOnPhone(registration: registration, testServer: test)
            : mail.core.signInWithMicrosoftOnPhone(clientId: registration, bundle: Bundle.main.bundleIdentifier!, testServer: test)
    }
    private func register() {
        do {
            let id = clientID.trimmingCharacters(in: .whitespacesAndNewlines)
            // The core knows what one looks like.
            if service == .google { _ = try page(id) } else { _ = try microsoftApprovalLink(clientId: id) }
            try mail.keys.save(registration: id, service)
            (registered, problem) = (true, nil)
        } catch { problem = error.words }
    }
    private func signIn() {
        problem = nil
        working = Task {
            defer { working = nil }
            do {
                guard let r = try mail.keys.registration(service) else { registered = false; return }
                let s = try page(r)
                guard let u = URL(string: s.url()), let back = URLComponents(url: u, resolvingAgainstBaseURL: false)?.queryItems?.first(where: { $0.name == "redirect_uri" })?.value,
                      let scheme = back.split(separator: ":").first else { throw VaultError("The sign-in page could not be opened.") }
                let answer = try await web.authenticate(using: u, callback: .customScheme(String(scheme)), additionalHeaderFields: [:])
                let done = try await s.finishWith(address: answer.absoluteString)
                guard !Task.isCancelled else { return }
                if let again, again.address.caseInsensitiveCompare(done.address) != .orderedSame {
                    throw VaultError("You signed in as \(done.address), but this is \(again.address). Please choose that account.")
                }
                let first = mail.accounts.isEmpty
                added(try mail.use(done, of: service), first)
            } catch {
                if Task.isCancelled || (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin { return }
                needsApproval = service == .microsoft && error.words.contains("administrator")
                problem = needsApproval ? nil : error.words
            }
        }
    }
    private func added(_ id: Int64, _ first: Bool) {
        if again != nil { return dismiss() }
        (name, color, standard) = (mail.look(id).name, mail.look(id).color, first)
        step = .name(id)
    }
}

/// Asks before an account is removed, and shows what would be lost.
private struct RemoveAccount: View {
    let account: Account
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var here: [OnlyHere]?
    @State private var problem: String?
    @State private var working = false
    var body: some View {
        NavigationStack {
            ThemedList {
                Section { Text("Its mail and calendars are deleted from this iPhone. Nothing changes at \(mail.serviceName(account.id)).") }
                if let here {
                    if !here.isEmpty { Section { Text("This exists only on this iPhone and would be lost:").fontWeight(.semibold) } }
                    ForEach(OnlyHere.groups, id: \.1) { kind, title in
                        let l = here.filter { $0.kind == kind }
                        if !l.isEmpty { Section("\(title) (\(l.count.formatted()))") { ForEach(l, id: \.key) { Text($0.name) } } }
                    }
                } else { ProgressView() }
                if let problem { Text(problem).foregroundStyle(Color.needsText) }
                Section { Button("Remove Account", role: .destructive, action: remove).disabled(here == nil || working) }
            }
            .navigationTitle("Remove \(account.address)?").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { dismiss() } } }
        }
        .interactiveDismissDisabled(working).task { await read() }
    }
    private func read() async {
        await mail.saveWritings(of: account.id)
        let core = mail.core, id = account.id
        do { here = try await away { try core.onlyHere(account: id) } } catch { problem = error.words }
    }
    private func remove() {
        guard let here else { return }
        (working, problem) = (true, nil)
        Task {
            do { try await mail.remove(account, seen: here); dismiss() } catch {
                await read()
                problem = error.words
            }
            working = false
        }
    }
}
