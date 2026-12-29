import Bridge
import SwiftUI

extension RuleDraft: Identifiable {}

/// A new or a changed rule.
struct RuleEditor: View {
    @Bindable var draft: RuleDraft
    @Environment(Mail.self) private var mail
    @Environment(\.dismiss) private var dismiss
    @State private var place: Result<RuleRuns, Error>?
    @State private var matches: [Int64] = []
    @State private var alsoOld = false
    @State private var problem: String?
    @State private var ask: RuleAsk?

    private var ready: Bool { if case .success? = place { true } else { false } }
    var body: some View {
        NavigationStack {
            ThemedForm {
                conditions
                actions
                where_
                if !matches.isEmpty { old }
                Section("Name") { TextField("Name", text: $draft.name, prompt: Text(RuleDraft.name(draft.rule.when))).accessibilityLabel("Name of the rule") }
            }
            .foregroundStyle(Color.ink).scrollDismissesKeyboard(.interactively)
            .navigationTitle(draft.id == nil ? "New Rule" : "Change Rule").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel", role: .cancel) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button(draft.id == nil ? "Create" : "Save") { mail.asking(draft.account, draft.id, draft.rule, $ask, save) }.disabled(!ready) }
            }
        }
        .tint(Color.ink)
        // What was written is not lost by a swipe.
        .interactiveDismissDisabled()
        .alert("The rule was not saved", isPresented: Binding { problem != nil } set: { if !$0 { problem = nil } }) { Button("OK") {} } message: { Text(problem ?? "") }
        .ruleQuestion($ask)
        .task(id: draft.rule) {
            try? await Task.sleep(for: .milliseconds(150))
            if Task.isCancelled { return }
            let (core, a, r) = (mail.core, draft.account, draft.rule)
            let p = await away { Result { try core.rulePlace(account: a, rule: r) } }
            let m = (try? await away { try core.ruleMatches(account: a, rule: r) }) ?? []
            if !Task.isCancelled { (place, matches) = (p, m) }
        }
    }

    private var conditions: some View {
        Section {
            ForEach(Array(draft.conditions.enumerated()), id: \.element.id) { i, c in
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        // Different kinds must all fit. Of one kind, one is enough.
                        if i > 0 { Text(draft.conditions[..<i].contains { $0.kind == c.kind } ? "or" : "and").foregroundStyle(Color.ink2) }
                        Picker("Condition", selection: change(c, \.kind)) { ForEach(RuleDraft.Kind.allCases, id: \.self) { Text($0.words).tag($0) } }.labelsHidden().fixedSize().padding(.leading, i > 0 ? 0 : -12)
                        Spacer()
                        remove("Remove this condition") { draft.conditions.removeAll { $0.id == c.id } }
                    }
                    let people = c.kind == .from || c.kind == .to
                    TextField(c.kind.words, text: change(c, \.text), prompt: Text(people ? "Name, address or @company.com" : "Words"))
                        .keyboardType(people ? .emailAddress : .default).textInputAutocapitalization(.never).autocorrectionDisabled().accessibilityLabel(c.kind.words)
                    if people, let at = c.text.firstIndex(of: "@"), at != c.text.startIndex {
                        Button("Anyone at \(c.text[at...].dropFirst())") { change(c, \.text).wrappedValue = String(c.text[at...]) }.buttonStyle(.bordered).controlSize(.small)
                    }
                }
            }
            if draft.files { HStack { Text(draft.conditions.isEmpty ? "With an attachment" : "and with an attachment"); Spacer(); remove("Remove this condition") { draft.files = false } } }
            Menu {
                ForEach(RuleDraft.Kind.allCases, id: \.self) { k in Button(k.words.prefix(1).uppercased() + k.words.dropFirst()) { draft.conditions.append(.init(kind: k, text: "")) } }
                Button("With an attachment") { draft.files = true }.disabled(draft.files)
            } label: { whole("Add a Condition") }
        } header: {
            Lines { Text("When a message arrives in"); HStack { Dot(tint: mail.look(draft.account).tint); Text(mail.look(draft.account).name) } }
                .textCase(nil).accessibilityElement(children: .combine).accessibilityAddTraits(.isHeader)
        } footer: {
            if let s = draft.source { Text("Filled in from \(s)'s message. Change anything you like.") }
        }
    }
    /// By its id, because a removed line can still be asked for its text.
    private func change<T>(_ c: RuleDraft.Condition, _ part: WritableKeyPath<RuleDraft.Condition, T>) -> Binding<T> {
        Binding { (draft.conditions.first { $0.id == c.id } ?? c)[keyPath: part] } set: { new in
            if let i = draft.conditions.firstIndex(where: { $0.id == c.id }) { draft.conditions[i][keyPath: part] = new }
        }
    }
    private var actions: some View {
        let folders = mail.ownFolders(draft.account), google = mail.service(of: draft.account) == .google
        return Section {
            ForEach(Array(draft.acts.enumerated()), id: \.element) { _, a in
                HStack {
                    switch a {
                    case .move(let l): folder("Move to", l, folders) { swap(a, .move($0)) }
                    case .label(let l): folder("Add the label", l, folders) { swap(a, .label($0)) }
                    case .archive: Label("Archive", systemImage: "archivebox")
                    case .trash: Label("Delete", systemImage: "trash")
                    case .read: Label("Mark as read", systemImage: "envelope.open")
                    case .flag: Label("Flag", systemImage: "flag")
                    }
                    Spacer(minLength: 0)
                    remove("Remove this action") { draft.acts.removeAll { $0 == a } }
                }
            }
            if draft.stop { HStack { Text("Skip the rules after this one"); Spacer(); remove("Remove this action") { draft.stop = false } } }
            if !(draft.more.add + draft.more.remove).isEmpty { Text("This rule also does something that InWatch cannot show here. It stays as it is.").font(.note).foregroundStyle(Color.ink2) }
            Menu {
                if let f = folders.first { Button("Move to a folder") { draft.add(.move(f.label)) } }
                Button("Archive") { draft.add(.archive) }
                Button("Delete") { draft.add(.trash) }
                Divider()
                Button("Mark as read") { draft.add(.read) }
                Button("Flag") { draft.add(.flag) }
                if google, let f = folders.first(where: { f in !draft.acts.contains(.label(f.label)) && !draft.acts.contains(.move(f.label)) }) { Button("Add a label") { draft.add(.label(f.label)) } }
                Divider()
                Button("Skip the rules after this one") { draft.stop = true }.disabled(draft.stop)
            } label: { whole("Add an Action") }
        } header: { Text("Do this").textCase(nil) }
    }
    private func swap(_ old: RuleDraft.Act, _ new: RuleDraft.Act) {
        guard let i = draft.acts.firstIndex(of: old), !draft.acts.contains(new) else { return }
        draft.acts[i] = new
    }
    private func folder(_ words: String, _ l: String, _ all: [Place], _ set: @escaping (String) -> Void) -> some View {
        Picker(words, selection: Binding { l } set: { set($0) }) { ForEach(all, id: \.label) { Text($0.name).tag($0.label) } }
    }
    /// A menu takes a tap only on its label, which is made as wide as the line.
    private func whole(_ words: String) -> some View { Label(words, systemImage: "plus").frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect) }
    private func remove(_ words: String, _ run: @escaping () -> Void) -> some View {
        // Borderless, so that a tap elsewhere on the line does not remove it.
        Button(words, systemImage: "minus.circle", action: run).labelStyle(.iconOnly).buttonStyle(.borderless).foregroundStyle(Color.ink2).frame(minWidth: 44, minHeight: 32).contentShape(.rect)
    }
    @ViewBuilder private var where_: some View {
        switch place {
        case .success(.atService)?: note("globe", "Runs at \(mail.serviceName(draft.account))", "It works even when InWatch is closed, and on your other devices too.")
        case .success(.inInwatch(let why))?: note("iphone", "Runs in InWatch, only while it is open", why)
        case .success(.nowhere)?: note("pause.circle", "This rule is off", "Turn it on in the list of rules.")
        case .failure(let e)?: Section { Label(e.words, systemImage: "info.circle").foregroundStyle(Color.ink2) }
        case nil: EmptyView()
        }
    }
    private func note(_ icon: String, _ title: String, _ text: String) -> some View {
        let t = Theme.tints[1]
        return Section {
            Label { VStack(alignment: .leading, spacing: 2) { Text(title).fontWeight(.semibold); Text(text).font(.subheadline) } } icon: { Image(systemName: icon) }
                .foregroundStyle(Color(nsColor: t.text)).accessibilityElement(children: .combine).listRowBackground(Color(nsColor: t.fill))
        }
    }
    private var old: some View {
        let n = Int64(matches.count)
        return Section {
            Toggle("Also apply it to \(n == 1 ? "the message" : "the \(n.formatted()) messages") in the Inbox that already \(n == 1 ? "matches" : "match")", isOn: $alsoOld).tint(.green)
            NavigationLink(n == 1 ? "Show the Message" : "Show the Messages") { Matches(messages: matches).navigationTitle("Matching messages") }
        }
    }
    private func save() {
        let r = draft.rule
        do {
            _ = try mail.core.saveRule(id: draft.id, account: draft.account, rule: r)
            // Mail may have come in since they were counted.
            if alsoOld { mail.apply(r, to: try mail.core.ruleMatches(account: draft.account, rule: r)) }
            mail.rulesChanged += 1
            dismiss()
        } catch { problem = error.words }
    }
}

/// On one line if it fits, else below each other.
private struct Lines<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack { content }.lineLimit(1)
            VStack(alignment: .leading) { content }
        }
    }
}

/// Every rule, by account.
struct RuleList: View {
    @Environment(Mail.self) private var mail
    @State private var rules: [Int64: [SavedRule]] = [:]
    @State private var problems: [Int64: String] = [:]
    /// Accounts with rules that could also run at the service.
    @State private var held: Set<Int64> = []
    @State private var deleting: SavedRule?
    @State private var ask: RuleAsk?

    var body: some View {
        ThemedList {
            ForEach(mail.accounts, id: \.id) { a in
                Section {
                    if let p = problems[a.id] { Label(p, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText) }
                    if held.contains(a.id) {
                        Text("Some of these rules could also work while InWatch is closed.").foregroundStyle(Color.ink2)
                        Button("Keep at \(mail.serviceName(a.id))…", systemImage: "globe") { ask = mail.askToKeep(a.id) }
                    }
                    ForEach(rules[a.id] ?? [], id: \.id) { line($0) }
                    if rules[a.id]?.isEmpty == true { Text("No rules").foregroundStyle(Color.ink2) }
                    Button("New Rule…", systemImage: "plus") { mail.edit(RuleDraft(account: a.id)) }
                } header: { Lines { HStack(spacing: 7) { Dot(tint: mail.look(a.id).tint); Text(mail.look(a.id).name) }; Text(a.address).fontWeight(.regular).foregroundStyle(Color.ink2) }.textCase(nil).accessibilityElement(children: .combine) }
            }
        }
        .foregroundStyle(Color.ink).tint(Color.ink)
        .navigationTitle("Rules").navigationBarTitleDisplayMode(.inline)
        // Rules can also change at the service.
        .task(id: mail.rulesChanged) {
            while !Task.isCancelled {
                if let (new, bad, waiting) = await mail.allRules() {
                    if waiting != held { held = waiting }
                    if new != rules { rules = new }
                    if bad != problems { problems = bad }
                }
                try? await Task.sleep(for: .seconds(2))
            }
        }
        .sheet(item: Binding { mail.rule } set: { if $0 == nil { mail.rule = nil } }) { RuleEditor(draft: $0) }
        .alert("Delete “\(deleting?.title ?? "")”?", isPresented: Binding { deleting != nil } set: { if !$0 { deleting = nil } }, presenting: deleting) { r in
            Button("Delete Rule", role: .destructive) { mail.delete(r) }
            Button("Cancel", role: .cancel) {}
        } message: { r in Text(r.afterDeleting(mail.serviceName(r.account))) }
        .ruleQuestion($ask)
    }
    private func line(_ r: SavedRule) -> some View {
        HStack(spacing: 10) {
            Button { mail.edit(r) } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(r.title)
                    Text(r.place(mail.serviceName(r.account))).font(.note).foregroundStyle(r.problem == nil ? Color.ink2 : Color.needsText)
                }
                .frame(maxWidth: .infinity, alignment: .leading).contentShape(.rect)
            }
            .buttonStyle(.plain).allowsHitTesting(r.editable).accessibilityHint(r.editable ? "Opens this rule" : "")
            Toggle(r.title, isOn: Binding { r.rule.enabled } set: { on in mail.asking(r.account, r.id, r.turned(on), $ask) { mail.turn(r, on: on) } }).labelsHidden().tint(.green).disabled(!r.editable)
        }
        .swipeActions { Button("Delete", systemImage: "trash") { mail.asking(r.account, r.id, nil, $ask) { deleting = r } }.tint(.red) }
    }
}
