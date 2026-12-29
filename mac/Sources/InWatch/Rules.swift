import Bridge
import SwiftUI

/// A rule while someone is writing it.
@Observable final class RuleDraft {
    enum Kind: String, CaseIterable {
        case from, to, subject, words
        var words: String { switch self { case .from: "from"; case .to: "sent to"; case .subject: "with the subject"; case .words: "with the words" } }
    }
    struct Condition: Identifiable, Equatable {
        let id = UUID()
        var kind: Kind
        var text: String
    }
    enum Act: Hashable {
        case move(String), label(String), archive, trash, read, flag
        /// A message can go to only one place.
        var goes: Bool { switch self { case .move, .archive, .trash: true; default: false } }
    }

    let id: Int64?
    let account: Int64
    /// Whose message it was filled in from.
    let source: String?
    var name: String
    var enabled = true
    var conditions: [Condition]
    var files = false
    var acts: [Act]
    var stop = false
    /// What a rule made elsewhere also does. It is kept.
    let more: (add: [String], remove: [String])

    init(from m: Message, main: String?, folder: String?) {
        (id, account, source, name, more) = (nil, m.account, m.from.short, "", ([], []))
        acts = [folder.map { .move($0) } ?? .archive]
        conditions = [Condition(kind: .from, text: m.from.address)]
        // The account's own address says nothing. Another one, such as a list or a support address, may be the point.
        if m.address.caseInsensitiveCompare(main ?? "") != .orderedSame { conditions.insert(Condition(kind: .to, text: m.address), at: 0) }
    }
    init(account: Int64) {
        (id, self.account, source, name, more, conditions, acts) = (nil, account, nil, "", ([], []), [Condition(kind: .from, text: "")], [.archive])
    }
    init(_ s: SavedRule, own: Set<String>) {
        let r = s.rule, w = r.when
        (id, account, source, name, enabled, files, stop) = (s.id, s.account, nil, r.name, r.enabled, w.withFiles, r.stop)
        conditions = [(Kind.from, w.from), (.to, w.to), (.subject, w.subject), (.words, w.words)].flatMap { k, l in l.map { Condition(kind: k, text: $0) } }
        var add = r.add, remove = r.remove, l: [Act] = []
        func take(_ n: String, _ from: inout [String]) -> Bool { if let i = from.firstIndex(of: n) { from.remove(at: i); return true } else { return false } }
        let leaves = take("INBOX", &remove), folders = add.filter(own.contains)
        add.removeAll(where: own.contains)
        if take("TRASH", &add) { l.append(.trash); l += folders.map { .label($0) } } else if let first = folders.first, leaves || s.moves {
            l.append(.move(first))
            l += folders.dropFirst().map { .label($0) }
            // Outlook has one place for a message.
            _ = take("ARCHIVE", &add)
        } else {
            if take("ARCHIVE", &add) || leaves { l.append(.archive) }
            l += folders.map { .label($0) }
        }
        if take("UNREAD", &remove) { l.append(.read) }
        if take("STARRED", &add) { l.append(.flag) }
        (acts, more) = (l, (add, remove))
    }

    var rule: MailRule {
        func texts(_ k: Kind) -> [String] { conditions.filter { $0.kind == k }.map { $0.text.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty } }
        var add = more.add, remove = more.remove
        for a in acts {
            switch a {
            case .move(let l): add.append(l); remove.append("INBOX")
            case .label(let l): add.append(l)
            case .archive: remove.append("INBOX")
            case .trash: add.append("TRASH"); remove.append("INBOX")
            case .read: remove.append("UNREAD")
            case .flag: add.append("STARRED")
            }
        }
        let when = RuleConditions(from: texts(.from), to: texts(.to), subject: texts(.subject), words: texts(.words), withFiles: files)
        return MailRule(name: name.isEmpty ? Self.name(when) : name, enabled: enabled, when: when, add: add, remove: remove, stop: stop)
    }
    static func name(_ w: RuleConditions) -> String {
        if let f = w.from.first { return "Mail from \(f)" }
        if let t = w.to.first { return "Mail to \(t)" }
        if let s = w.subject.first ?? w.words.first { return "Mail with “\(s)”" }
        return "Mail with attachments"
    }
    func add(_ a: Act) {
        if a.goes, let i = acts.firstIndex(where: \.goes) { acts[i] = a } else if !acts.contains(a) { acts.append(a) }
    }
}
extension SavedRule {
    var title: String { rule.name.isEmpty ? RuleDraft.name(rule.when) : rule.name }
    /// Where it runs, or what is wrong with it.
    func place(_ service: String) -> String {
        if let problem { return problem }
        let more = editable ? "" : ". Made at \(service), where it can be changed"
        return switch runs {
        case .atService: "Runs at \(service)\(more)"
        case .inInwatch(let why): "Runs only while InWatch is open. \(why)"
        case .nowhere: "Off\(more)"
        }
    }
    func turned(_ on: Bool) -> MailRule { var n = rule; n.enabled = on; return n }
    func afterDeleting(_ service: String) -> String { runs == .atService ? "It is also deleted at \(service). Mail it already sorted stays where it is." : "Mail it already sorted stays where it is." }
    /// Except at Google, a folder takes the message out of the Inbox by itself.
    fileprivate var moves: Bool { Delegate.mail.map { $0.service(of: account) != .google } ?? false }
}

extension Mail {
    func newRule() {
        guard let m = opened?.messages.last(where: { m in !senders.contains { $0.address.caseInsensitiveCompare(m.from.address) == .orderedSame } }) ?? opened?.messages.last else { return }
        let a = accounts.first { $0.id == m.account }
        rule = RuleDraft(from: m, main: a?.address, folder: nil)
        openWindow?("rule", nil)
    }
    func edit(_ d: RuleDraft) { rule = d; openWindow?("rule", nil) }
    func edit(_ r: SavedRule) { edit(RuleDraft(r, own: Set(ownFolders(r.account).map(\.label)))) }
    func turn(_ r: SavedRule, on: Bool) {
        attempt { try core.saveRule(id: r.id, account: r.account, rule: r.turned(on)) }
        rulesChanged += 1
    }
    func delete(_ r: SavedRule) {
        attempt { try core.deleteRule(id: r.id) }
        rulesChanged += 1
    }
    /// The rules of every account, what is wrong with getting them, and the accounts that wait for a yes to keep them at the service.
    func allRules() async -> (rules: [Int64: [SavedRule]], problems: [Int64: String], held: Set<Int64>)? {
        let core = core, ids = accounts.map(\.id)
        guard let l = try? await away({ try ids.map { ($0, try core.rules(account: $0), try core.rulesProblem(account: $0), try core.rulesHeldBack(account: $0)) } }) else { return nil }
        return (Dictionary(uniqueKeysWithValues: l.map { ($0.0, $0.1) }), Dictionary(uniqueKeysWithValues: l.compactMap { a in a.2.map { (a.0, $0) } }), Set(l.filter(\.3).map(\.0)))
    }
    func ownFolders(_ account: Int64) -> [Place] { places.filter { $0.own && $0.account == account } }
}

/// The question before InWatch changes rules at a service for the first time.
struct RuleAsk {
    let account: Int64
    let title: String
    /// The button that agrees.
    let yes: String
    /// What this is about, before the part that is always said.
    var first = ""
    /// Whether the rules may also stay in InWatch.
    var may = false
    let go: () -> Void
}
extension Mail {
    /// Goes on at once if there is nothing to ask. Without a rule, `id` is about to be deleted.
    func asking(_ account: Int64, _ id: Int64?, _ r: MailRule?, _ ask: Binding<RuleAsk?>, _ go: @escaping () -> Void) {
        let s = serviceName(account)
        switch attempt({ try core.ruleQuestion(account: account, id: id, rule: r) }) {
        case .where?: ask.wrappedValue = RuleAsk(account: account, title: "Keep rules at \(s)?", yes: "Keep at \(s)", may: true, go: go)
        case .there?: ask.wrappedValue = RuleAsk(account: account, title: "Change rules at \(s)?", yes: "Change at \(s)", first: "This rule is kept at \(s). ", go: go)
        case RuleQuestion.none?: go()
        case nil: break
        }
    }
    /// For rules that were made before anyone was asked.
    func askToKeep(_ account: Int64) -> RuleAsk {
        RuleAsk(account: account, title: "Keep rules at \(serviceName(account))?", yes: "Keep at \(serviceName(account))", may: true) {}
    }
    fileprivate func answer(_ a: RuleAsk, _ yes: Bool) {
        guard attempt({ try core.answerRules(account: a.account, yes: yes) }) != nil else { return }
        rulesChanged += 1
        // What comes next can open or close a window, which waits until the question is gone.
        Task { try? await Task.sleep(for: .milliseconds(400)); a.go() }
    }
}
extension View {
    func ruleQuestion(_ ask: Binding<RuleAsk?>) -> some View { modifier(RuleQuestionAlert(ask: ask)) }
}
private struct RuleQuestionAlert: ViewModifier {
    @Binding var ask: RuleAsk?
    @Environment(Mail.self) private var mail
    func body(content: Content) -> some View {
        content.alert(ask?.title ?? "", isPresented: Binding { ask != nil } set: { if !$0 { ask = nil } }, presenting: ask) { a in
            Button(a.yes) { mail.answer(a, true) }
            if a.may { Button("Only in InWatch") { mail.answer(a, false) } }
            Button("Cancel", role: .cancel) {}
        } message: { a in
            let s = mail.serviceName(a.account)
            Text("\(a.first)InWatch will keep all rules of this account at \(s) if \(s) can run them. They then work even when InWatch is closed.\n\nIf you also use Outlook for Windows, you may lose some of the rules you made there: those that are turned off, and those for mail you send.")
        }
    }
}

/// The messages a rule fits.
struct Matches: View {
    let messages: [Int64]
    @Environment(Mail.self) private var mail
    var body: some View {
        let rows = (try? mail.core.rows(messages: Array(messages.prefix(200)), label: nil)) ?? []
        let by = Dictionary(rows.map { ($0.message, $0) }) { a, _ in a }
        VStack(alignment: .leading, spacing: 0) {
            List(messages.prefix(200).compactMap { by[$0] }, id: \.message) { r in
                VStack(alignment: .leading, spacing: 1) {
                    HStack { Text(r.from.short).fontWeight(.medium); Spacer(); Text(r.date.date.formatted(date: .abbreviated, time: .omitted)).foregroundStyle(Color.ink2) }
                    Text(r.subject.isEmpty ? "No subject" : r.subject).foregroundStyle(Color.ink2)
                }
                .lineLimit(1)
            }
            if messages.count > 200 { Text("And \((messages.count - 200).formatted()) more").foregroundStyle(Color.ink2).padding(10) }
        }
        #if os(macOS)
        .font(.system(size: 13)).frame(width: 420, height: 320)
        #endif
    }
}

#if os(macOS)
/// The window for a new or a changed rule.
struct RuleWindow: View {
    @Environment(Mail.self) private var mail
    @Environment(\.dismissWindow) private var dismissWindow
    var body: some View {
        Group {
            if let d = mail.rule { RuleEditor(draft: d) { mail.rule = nil; dismissWindow(id: "rule") }.id(ObjectIdentifier(d)) } else {
                ContentUnavailableView("No rule is open", systemImage: "line.3.horizontal.decrease.circle")
            }
        }
        .frame(minWidth: 560, idealWidth: 640, minHeight: 480, idealHeight: 600).background(Color(nsColor: Theme.reading)).foregroundStyle(Color.ink)
    }
}

private struct RuleEditor: View {
    @Bindable var draft: RuleDraft
    let close: () -> Void
    @Environment(Mail.self) private var mail
    @State private var place: Result<RuleRuns, Error>?
    @State private var matches: [Int64] = []
    @State private var alsoOld = false
    @State private var showing = false
    @State private var problem: String?
    @State private var ask: RuleAsk?

    private var service: String { mail.serviceName(draft.account) }
    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    if let s = draft.source { Text("Filled in from \(s)'s message. Change anything you like.").foregroundStyle(Color.ink2) }
                    conditions
                    actions
                    where_
                    if !matches.isEmpty { old }
                    LabeledContent("Name") { TextField("Name", text: $draft.name, prompt: Text(RuleDraft.name(draft.rule.when))).labelsHidden().accessibilityLabel("Name").textFieldStyle(.roundedBorder) }
                }
                .padding(.horizontal, 24).padding(.vertical, 20).frame(maxWidth: .infinity, alignment: .leading)
            }
            Divider()
            HStack(spacing: 10) {
                Button(draft.id == nil ? "Create Rule" : "Save Rule") { mail.asking(draft.account, draft.id, draft.rule, $ask, save) }.buttonStyle(MainButton()).keyboardShortcut(.defaultAction).disabled(!ready)
                Button("Cancel", action: close).keyboardShortcut(.cancelAction).controlSize(.large)
                Spacer()
                if let problem { Text(problem).foregroundStyle(Color.needsText).lineLimit(2) }
            }
            .padding(.horizontal, 24).padding(.vertical, 14)
        }
        .font(.system(size: 13))
        .ruleQuestion($ask)
        .task(id: draft.rule) {
            problem = nil
            try? await Task.sleep(for: .milliseconds(150))
            if Task.isCancelled { return }
            let (core, a, r) = (mail.core, draft.account, draft.rule)
            let p = await away { Result { try core.rulePlace(account: a, rule: r) } }
            let m = (try? await away { try core.ruleMatches(account: a, rule: r) }) ?? []
            if !Task.isCancelled { (place, matches) = (p, m) }
        }
    }
    private var ready: Bool { if case .success? = place { true } else { false } }

    private var conditions: some View {
        VStack(alignment: .leading, spacing: 9) {
            HStack { Text("When a message arrives in").font(.system(size: 15, weight: .semibold)); Dot(tint: mail.look(draft.account).tint); Text(mail.look(draft.account).name).font(.system(size: 15, weight: .semibold)) }
                .accessibilityElement(children: .combine).accessibilityAddTraits(.isHeader)
            ForEach($draft.conditions) { $c in
                let i = draft.conditions.firstIndex(of: c) ?? 0
                HStack(spacing: 8) {
                    // Different kinds must all fit. Of one kind, one is enough.
                    Text(i == 0 ? "" : draft.conditions[..<i].contains { $0.kind == c.kind } ? "or" : "and").foregroundStyle(Color.ink2).frame(width: 26, alignment: .trailing)
                    Picker("Condition", selection: $c.kind) { ForEach(RuleDraft.Kind.allCases, id: \.self) { Text($0.words).tag($0) } }.labelsHidden().frame(width: 150)
                    TextField(c.kind.words, text: $c.text, prompt: Text(c.kind == .from || c.kind == .to ? "Name, address or @company.com" : "Words")).textFieldStyle(.roundedBorder).accessibilityLabel(c.kind.words)
                    if c.kind == .from || c.kind == .to, let at = c.text.firstIndex(of: "@"), at != c.text.startIndex {
                        Button("Anyone at \(c.text[at...].dropFirst())") { c.text = String(c.text[at...]) }.controlSize(.small)
                    }
                    remove("Remove this condition") { draft.conditions.removeAll { $0.id == c.id } }
                }
            }
            if draft.files {
                HStack(spacing: 8) { Text(draft.conditions.isEmpty ? "" : "and").foregroundStyle(Color.ink2).frame(width: 26, alignment: .trailing); Text("with an attachment"); remove("Remove this condition") { draft.files = false } }
            }
            Menu("Add a Condition", systemImage: "plus") {
                ForEach(RuleDraft.Kind.allCases, id: \.self) { k in Button(k.words.prefix(1).uppercased() + k.words.dropFirst()) { draft.conditions.append(.init(kind: k, text: "")) } }
                Button("With an attachment") { draft.files = true }.disabled(draft.files)
            }
            .fixedSize()
        }
    }
    private var actions: some View {
        let folders = mail.ownFolders(draft.account), google = mail.service(of: draft.account) == .google
        return VStack(alignment: .leading, spacing: 9) {
            Text("Do this").font(.system(size: 15, weight: .semibold)).accessibilityAddTraits(.isHeader)
            ForEach(Array(draft.acts.enumerated()), id: \.offset) { i, a in
                HStack(spacing: 8) {
                    switch a {
                    case .move(let l): Text("Move to"); folder(l, folders) { draft.acts[i] = .move($0) }
                    case .label(let l): Text("Add the label"); folder(l, folders) { draft.acts[i] = .label($0) }
                    case .archive: Label("Archive", systemImage: "archivebox")
                    case .trash: Label("Delete", systemImage: "trash")
                    case .read: Label("Mark as read", systemImage: "envelope.open")
                    case .flag: Label("Flag", systemImage: "flag")
                    }
                    remove("Remove this action") { draft.acts.remove(at: i) }
                }
            }
            if draft.stop { HStack(spacing: 8) { Text("Skip the rules after this one"); remove("Remove this action") { draft.stop = false } } }
            if !(draft.more.add + draft.more.remove).isEmpty { Text("This rule also does something that InWatch cannot show here. It stays as it is.").foregroundStyle(Color.ink2) }
            Menu("Add an Action", systemImage: "plus") {
                if let f = folders.first { Button("Move to a folder") { draft.add(.move(f.label)) } }
                Button("Archive") { draft.add(.archive) }
                Button("Delete") { draft.add(.trash) }
                Divider()
                Button("Mark as read") { draft.add(.read) }
                Button("Flag") { draft.add(.flag) }
                if google, let f = folders.first(where: { f in !draft.acts.contains(.label(f.label)) && !draft.acts.contains(.move(f.label)) }) { Button("Add a label") { draft.add(.label(f.label)) } }
                Divider()
                Button("Skip the rules after this one") { draft.stop = true }.disabled(draft.stop)
            }
            .fixedSize()
        }
    }
    private func folder(_ l: String, _ all: [Place], _ set: @escaping (String) -> Void) -> some View {
        Picker("Folder", selection: Binding { l } set: { set($0) }) { ForEach(all, id: \.label) { Text($0.name).tag($0.label) } }.labelsHidden().fixedSize()
    }
    private func remove(_ words: String, _ run: @escaping () -> Void) -> some View {
        Button(words, systemImage: "minus.circle", action: run).labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(Color.ink3).help(words)
    }
    @ViewBuilder private var where_: some View {
        switch place {
        case .success(.atService)?: note("globe", "Runs at \(service)", "It works even when this Mac is off, and on your phone too.")
        case .success(.inInwatch(let why))?: note("macbook", "Runs in InWatch, only while it is open", why)
        case .success(.nowhere)?: note("pause.circle", "This rule is off", "Turn it on in Settings.")
        case .failure(let e)?: Label(e.words, systemImage: "info.circle").foregroundStyle(Color.ink2)
        case nil: EmptyView()
        }
    }
    private func note(_ icon: String, _ title: String, _ text: String) -> some View {
        let t = Theme.tints[1]
        return HStack(alignment: .top, spacing: 12) {
            Image(systemName: icon).font(.system(size: 17)).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) { Text(title).fontWeight(.semibold); Text(text).fixedSize(horizontal: false, vertical: true) }
        }
        .foregroundStyle(Color(nsColor: t.text)).padding(.horizontal, 16).padding(.vertical, 13).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: t.fill), in: .rect(cornerRadius: 11)).accessibilityElement(children: .combine)
    }
    private var old: some View {
        let n = Int64(matches.count)
        return HStack(spacing: 12) {
            Toggle("Also apply it to \(n == 1 ? "the message" : "the \(n.formatted()) messages") in the Inbox that already \(n == 1 ? "matches" : "match")", isOn: $alsoOld)
            Button("Show") { showing = true }.controlSize(.small).popover(isPresented: $showing, arrowEdge: .bottom) { Matches(messages: matches) }
        }
    }
    private func save() {
        let r = draft.rule
        do {
            _ = try mail.core.saveRule(id: draft.id, account: draft.account, rule: r)
            // Mail may have come in since they were counted.
            if alsoOld { mail.apply(r, to: try mail.core.ruleMatches(account: draft.account, rule: r)) }
            mail.rulesChanged += 1
            close()
        } catch { problem = error.words }
    }
}

/// Every rule, by account, in Settings.
struct RuleList: View {
    @Environment(Mail.self) private var mail
    @State private var rules: [Int64: [SavedRule]] = [:]
    @State private var problems: [Int64: String] = [:]
    /// Accounts with rules that could also run at the service.
    @State private var held: Set<Int64> = []
    @State private var deleting: SavedRule?
    @State private var ask: RuleAsk?

    var body: some View {
        Form {
            ForEach(mail.accounts, id: \.id) { a in
                Section {
                    if let p = problems[a.id] { Label(p, systemImage: "exclamationmark.triangle").foregroundStyle(Color.needsText) }
                    if held.contains(a.id) {
                        HStack {
                            Text("Some of these rules could also work while InWatch is closed.").foregroundStyle(Color.ink2)
                            Spacer()
                            Button("Keep at \(mail.serviceName(a.id))…") { ask = mail.askToKeep(a.id) }
                        }
                    }
                    ForEach(rules[a.id] ?? [], id: \.id) { line($0) }
                    if rules[a.id]?.isEmpty == true { Text("No rules").foregroundStyle(Color.ink2) }
                    Button("New Rule…") { mail.edit(RuleDraft(account: a.id)) }
                } header: { HStack(spacing: 7) { Dot(tint: mail.look(a.id).tint); Text(mail.look(a.id).name) } }
            }
        }
        .formStyle(.grouped).themed(\.reading).frame(height: 460)
        // Rules can also change at the service.
        .task(id: mail.rulesChanged) { while !Task.isCancelled { await read(); try? await Task.sleep(for: .seconds(2)) } }
        .confirmationDialog("Delete “\(deleting?.rule.name ?? "")”?", isPresented: Binding { deleting != nil } set: { if !$0 { deleting = nil } }, presenting: deleting) { r in
            Button("Delete", role: .destructive) { mail.delete(r) }
        } message: { r in Text(r.afterDeleting(service(r))) }
        .ruleQuestion($ask)
    }
    private func service(_ r: SavedRule) -> String { mail.serviceName(r.account) }
    private func read() async {
        guard let (new, bad, waiting) = await mail.allRules() else { return }
        if waiting != held { held = waiting }
        if new != rules { rules = new }
        if bad != problems { problems = bad }
    }
    private func line(_ r: SavedRule) -> some View {
        HStack(spacing: 10) {
            Toggle(r.title, isOn: Binding { r.rule.enabled } set: { on in mail.asking(r.account, r.id, r.turned(on), $ask) { mail.turn(r, on: on) } })
            .labelsHidden().toggleStyle(.checkbox).disabled(!r.editable)
            VStack(alignment: .leading, spacing: 2) {
                Text(r.title)
                Text(r.place(service(r))).font(.system(size: 12)).foregroundStyle(r.problem == nil ? Color.ink2 : Color.needsText).fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            if r.editable { Button("Edit…") { mail.edit(r) } }
            Button("Delete \(r.title)", systemImage: "trash") { mail.asking(r.account, r.id, nil, $ask) { deleting = r } }.labelStyle(.iconOnly).help("Delete")
        }
    }
}
#endif
