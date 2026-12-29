# InWatch requirements

Status: requirements recorded. [Implementation plan](implementation-plan.md) approved, and [Milestone 0 results](milestone-0-results.md) recorded. Testable sync, send and calendar requirements are in the [list of what InWatch promises](reliability.md). The Mac screens are described in the [interface spec](ui-spec.md).

A macOS email and calendar client with an Outlook-style layout, without Outlook's sync failures.

## Scope
- Personal use first. Open source under the Apache License 2.0, so the licenses of dependencies must allow that.
- Use existing open source modules where they fit.
- Target the newest macOS. iOS, Windows and Android ports are planned for later, so shared logic should not be tied to the Mac.
- Build our own app, borrowing from open source projects such as Brev where parts work well.
- v1 covers essentially all everyday email and calendar functions.

## Accounts
- Google (personal and Workspace) and Microsoft fully. Microsoft sign-in must work for any Microsoft 365 organization, including ones added later. Standard IMAP/SMTP and CalDAV too, tested against iCloud and Fastmail.
- Reply and send from aliases (for example, support@ aliased to a user's own address).
- No shared mailboxes needed today.

## Sync
- Core problem to solve: Outlook gets stuck sending and receiving with large Gmail inboxes and folders.
- Local storage strategy is open, as long as the app stays fast.

## Mail
- Outlook-style layout: left sidebar with All Mail and per-account folders, detail on the right.
- Unified inbox always shows which address received a message, never "You".
- Threading, rules, snooze, send later, undo send, per-address signatures, flags/categories, keyboard shortcuts.
- Replies default to the receiving address. New mail uses a chosen default, shown prominently.
- Focused view uses the provider's own classification. No in-house classifier. For Gmail, follow Primary and the account's existing category tabs.
- Rules must be easy to add. Run them at the provider wherever practical for each account. Behaviour will be refined later.
- Where a provider's API has no snooze or send later, the app does it. Snoozes need not show in Gmail web. The owner's Mac is always on, so send later can rely on it.

## Calendar
- Combined view across accounts. This must be exactly right.
- Up to 3 time zones, easy switching when travelling, following Outlook's defaults.
- Duplicate events and cross-account conflicts: do what Outlook does.
- Meet, Zoom, Teams and other meeting links. Follow Outlook's defaults for views and actions.
- Offer free times in a message, as Outlook for iOS does: choose blocks in the calendar while writing, and they go into the message as formatted text.

## Search
- All accounts at once, exact words and phrases, partial words, attachment contents.
- Filters such as from, to, date and has attachment. Newest first.
- Say clearly when something is not indexed yet. No "magic" ranking.

## Security and privacy
- Post-quantum protection for local data and credentials, and for provider connections where the provider supports it.
- No end-to-end encrypted mail in scope.
- No generative AI features, in-house sorting or suggested text. Address autocomplete and provider spam filtering are fine.

## Provable correctness
- Goal for after the core is stable: port the core Rust parts to Anthropic's [Rattle](https://github.com/anthropics/rattle), so that security and correctness can be proved and not only tested. See [the plan](implementation-plan.md#proving-the-core-later).

## Web view
- Open any message or calendar item in the provider's web view, in the right mailbox, in the default browser.

## Next steps
1. Run the [sync core](milestone-1-results.md) read-only on real accounts for 7 days.
2. Measure real Gmail speed.
3. Start Milestone 2, sending, after a go-ahead.
