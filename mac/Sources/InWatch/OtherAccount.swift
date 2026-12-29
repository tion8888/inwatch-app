import Bridge
import SwiftUI

/// Adding an account with an address and a password: find its servers, show them, try them.
struct OtherAccount: View {
    var again: Account?
    /// The address turned out to belong to Google or Microsoft.
    let elsewhere: (Service) -> Void
    let done: (Int64, Bool) -> Void
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var login = ""
    @State private var password = ""
    @State private var servers: Servers?
    @State private var service: String?
    @State private var help: String?
    @State private var page: URL?
    /// The servers could be wrong or forged, so the person looks at them before typing a password.
    @State private var confirm = false
    @State private var editing = false
    @State private var problems: [String] = []
    /// Everything but the calendars works.
    @State private var withoutCalendars: Servers?
    @State private var working: String?
    @State private var work: Task<Void, Never>?
    @FocusState private var focus: Field?
    private enum Field { case address, password }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(again.map { "Sign in to \($0.address) again" } ?? (servers == nil ? "Add an account" : address)).font(.system(size: 17, weight: .bold))
            if servers == nil { asking } else { signingIn }
            ForEach(problems, id: \.self) { p in
                Label(p, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText).padding(10).fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading).background(Color.needs, in: .rect(cornerRadius: 8)).textSelection(.enabled)
            }
            HStack {
                if let working { ProgressView().controlSize(.small); Text(working).foregroundStyle(Color.ink2) }
                Spacer()
                #if os(macOS)
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                #endif
                if servers == nil {
                    Button("Continue", action: find).keyboardShortcut(.defaultAction).disabled(!Self.isAddress(address) || working != nil)
                } else {
                    if let w = withoutCalendars { Button("Add Without Calendars") { finish(w) }.disabled(working != nil) }
                    Button(withoutCalendars != nil ? "Try Again" : confirm ? "Use These Servers and Sign In" : "Sign In", action: signIn).keyboardShortcut(.defaultAction).disabled(password.isEmpty || !complete || working != nil)
                }
            }
        }
        .onAppear(perform: begin).onDisappear { work?.cancel() }
    }
    static func isAddress(_ s: String) -> Bool {
        let p = s.trimmingCharacters(in: .whitespaces).split(separator: "@", omittingEmptySubsequences: false)
        return p.count == 2 && !p[0].isEmpty && p[1].contains(".") && !p[1].hasSuffix(".") && !s.trimmingCharacters(in: .whitespaces).contains(" ")
    }
    private var complete: Bool { servers.map { s in [s.receiving, s.sending].allSatisfy { !$0.host.isEmpty && !$0.user.isEmpty && $0.port > 0 } } ?? false }

    @ViewBuilder private var asking: some View {
        Text("InWatch looks up the servers of your address. Only the part after the @ is sent for that.").foregroundStyle(Color.ink2).fixedSize(horizontal: false, vertical: true)
        TextField("Email address", text: $address).focused($focus, equals: .address).textContentType(.emailAddress)
    }
    @ViewBuilder private var signingIn: some View {
        if let help { Text(help).fixedSize(horizontal: false, vertical: true) }
        if let page { Button("Open \(page.host() ?? "the Page")", systemImage: "arrow.up.forward.square") { Links.open(page) } }
        if confirm {
            Text(service.map { "This address is at \($0)." } ?? "InWatch looked up these servers. Your password goes to them, so check that they belong to your mail service.").fixedSize(horizontal: false, vertical: true)
            // With a domain of one's own, the account has another name.
            if service != nil { TextField("Main address of the account, if it is another one", text: $login) }
        }
        if editing { editor } else { summary }
        SecureField(help == nil ? "Password" : "Separate password for InWatch", text: $password).focused($focus, equals: .password)
        Text("The password stays in the Keychain of \(Words.here).").font(.system(size: 12)).foregroundStyle(Color.ink2)
    }
    private var summary: some View {
        HStack(alignment: .firstTextBaseline) {
            if let s = servers {
                Grid(alignment: .leading, horizontalSpacing: 10, verticalSpacing: 4) {
                    GridRow { Text("Receiving").foregroundStyle(Color.ink2); Text(s.receiving.host) }
                    GridRow { Text("Sending").foregroundStyle(Color.ink2); Text(s.sending.host) }
                    GridRow { Text("Calendars").foregroundStyle(Color.ink2); Text(s.calendars.map { URL(string: $0)?.host() ?? $0 } ?? "None") }
                }
                .textSelection(.enabled)
            }
            Spacer()
            Button("Change…") { editing = true }.buttonStyle(.borderless)
        }
        .padding(10).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 8))
    }
    @ViewBuilder private var editor: some View {
        if let s = Binding($servers) {
            Form {
                ServerFields(title: "Receiving", server: s.receiving, usual: [.tls: 993, .startTls: 143])
                ServerFields(title: "Sending", server: s.sending, usual: [.tls: 465, .startTls: 587])
                Section("Calendars") {
                    TextField("Address", text: Binding { s.wrappedValue.calendars ?? "" } set: { s.wrappedValue.calendars = $0.isEmpty ? nil : $0 }, prompt: Text("https://…, or empty for none"))
                    TextField("User name", text: s.calendarUser)
                }
            }
            .formStyle(.grouped).frame(height: 330).scrollContentBackground(.hidden).background(Color(nsColor: Theme.list), in: .rect(cornerRadius: 8))
        }
    }

    private func begin() {
        guard let again else { focus = .address; return }
        address = again.address
        if let r = mail.attempt({ try mail.keys.servers(of: again.id) }) ?? nil, let s = mail.attempt({ try registeredServers(registration: r) }) {
            (servers, service) = (s, mail.serviceName(again.id))
            focus = .password
            if s.calendars == nil { findCalendars() }
        } else { find() }
    }
    private func run(_ words: String, _ job: @escaping () async throws -> Void) {
        (working, problems, withoutCalendars) = (words, [], nil)
        work = Task {
            do { try await job() } catch { if !Task.isCancelled { problems = [error.words] } }
            working = nil
        }
    }
    private func find() {
        let a = address.trimmingCharacters(in: .whitespaces), core = mail.core
        address = a
        run("Looking up the servers") {
            if let s = (mail.keys as? Demo)?.found(a) { return show(.servers(servers: s, service: nil, passwordHelp: nil, passwordPage: nil, confirm: true)) }
            let w = try await away { try core.findServers(address: a, login: nil) }
            if !Task.isCancelled { show(w) }
        }
    }
    /// For an account that was added without them. Its mail servers stay as they are.
    private func findCalendars() {
        let a = address, core = mail.core
        run("Looking for calendars") {
            let w = if let s = (mail.keys as? Demo)?.found(a) { Way.servers(servers: s, service: nil, passwordHelp: nil, passwordPage: nil, confirm: true) } else { try await away { try core.findServers(address: a, login: nil) } }
            guard !Task.isCancelled, case .servers(let t, let name, _, _, let c) = w, let there = t.calendars else { return }
            servers?.calendars = there
            servers?.calendarUser = t.calendarUser
            if c { (confirm, service) = (true, name) }
        }
    }
    private func show(_ w: Way) {
        switch w {
        case .google: elsewhere(.google)
        case .microsoft: elsewhere(.microsoft)
        case .servers(let s, let name, let h, let p, let c):
            (servers, service, help, page, confirm) = (s, name, h, p.flatMap(URL.init), c)
            focus = .password
        case .unknown:
            let domain = address.split(separator: "@").last.map(String.init) ?? ""
            func at(_ port: UInt16) -> MailServer { MailServer(host: "", port: port, protection: .tls, user: address) }
            servers = Servers(address: address, receiving: at(993), sending: at(465), calendars: nil, calendarUser: address, aliases: [])
            (editing, confirm) = (true, false)
            problems = ["InWatch found no servers for \(domain). Your mail service lists them in its help, often under IMAP and SMTP."]
        }
    }
    private func signIn() {
        guard var s = servers else { return }
        let core = mail.core, p = password, a = address, main = login.trimmingCharacters(in: .whitespaces)
        run("Trying the servers") {
            if service != nil, !main.isEmpty, main.caseInsensitiveCompare(a) != .orderedSame, !editing,
               case .servers(let t, let name, _, _, _) = try await away({ try core.findServers(address: a, login: main) }), name == service { s = t }
            let tried = s
            let t = await away { core.tryServers(servers: tried, password: p) }
            guard !Task.isCancelled else { return }
            // It may have corrected the user name.
            servers = t.servers
            if t.receivingProblem == nil, t.sendingProblem == nil {
                guard let c = t.calendarProblem else { return finish(t.servers) }
                problems = ["Mail works, but the calendars do not. \(c)"]
                withoutCalendars = t.servers
                withoutCalendars?.calendars = nil
            } else { problems = Self.words(t) }
            if !t.wrongPassword { editing = true } else { focus = .password }
        }
    }
    static func words(_ t: Tried) -> [String] {
        let l = [("Receiving", t.receivingProblem), ("Sending", t.sendingProblem), ("Calendars", t.calendarProblem)].compactMap { n, p in p.map { (n, $0) } }
        // One wrong password would otherwise be reported three times, each in the words of its server.
        let rejected = "The name or the password was not accepted."
        if t.wrongPassword, l.count > 1, l.allSatisfy({ $0.1.hasPrefix(rejected) }) { return [l[0].1] }
        return l.map { "\($0.0): \($0.1)" }
    }
    private func finish(_ s: Servers) {
        let first = mail.accounts.isEmpty
        do { done(try mail.use(s, password: password, called: service), first) } catch { problems = [error.words] }
    }
}

private struct ServerFields: View {
    let title: String
    @Binding var server: MailServer
    let usual: [Protection: UInt16]
    var body: some View {
        Section(title) {
            TextField("Server", text: $server.host)
            Picker("Encryption", selection: $server.protection) {
                Text("From the start (TLS)").tag(Protection.tls)
                Text("After connecting (STARTTLS)").tag(Protection.startTls)
                if server.protection == .none { Text("None, for tests").tag(Protection.none) }
            }
            .onChange(of: server.protection) { old, new in if server.port == usual[old], let p = usual[new] { server.port = p } }
            TextField("Port", value: $server.port, format: .number.grouping(.never))
            TextField("User name", text: $server.user)
        }
    }
}
