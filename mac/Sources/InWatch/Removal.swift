import Bridge

extension Mail {
    /// Everything being written in an account is on the disk, so that the list of what would be lost is right.
    func saveWritings(of account: Int64) async { for w in writings.values where w.account == account { await w.save() } }

    /// Removes an account from this device, and nothing at the mail service. `seen` is what the person was shown.
    func remove(_ a: Account, seen: [OnlyHere]) async throws {
        await saveWritings(of: a.id)
        let core = core, keys = seen.map(\.key)
        do { try await away { try core.removeAccount(account: a.id, seen: keys) } } catch {
            // Nothing was removed, so it goes on as before.
            restart(a)
            throw error
        }
        forget(a)
    }
}
extension OnlyHere {
    static let groups: [(OnlyHereKind, String)] = [
        (.unsent, "Messages not sent yet"), (.draft, "Drafts"), (.calendarChange, "Calendar changes not saved yet"), (.mailChange, "Changes to mail not saved yet"),
        (.snooze, "Snoozed messages. They stay out of the Inbox"), (.rule, "Rules that run only in InWatch"), (.signature, "Signatures"),
    ]
    var name: String { title.isEmpty ? (kind == .rule ? "Rule without a name" : "No subject") : title }
}
