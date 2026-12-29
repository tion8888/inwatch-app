# InWatch implementation plan

Status: **approved on 23 December 2026. Milestone 0 is done except for three checks that need the real Google service. See the [results](milestone-0-results.md). Milestone 1 is built and passes on the fake server, and its [7-day run on real accounts](milestone-1-results.md) ends on 30 December. Milestone 2 is [done](milestone-2-results.md), including a check with real Gmail. Milestone 4 is [done](milestone-4-results.md), including a check with a real Microsoft 365 account. The shared part of Milestone 6 is [built and passes on both fake servers](milestone-6-results.md). The shared part of Milestone 7 is [built and passes on fake servers and on three real server programs](milestone-7-results.md), and still needs a real iCloud or Fastmail account.**

Inputs: [requirements](requirements.md) and the [list of what InWatch promises](reliability.md). IDs such as SEND-1 refer to that list. Facts about services and libraries were checked on 23 December 2026.

## Decisions

| Question | Answer |
|---|---|
| Providers in v1 beyond Google and Microsoft | Standard IMAP/SMTP and CalDAV, tested against iCloud and Fastmail |
| Starting point | Build our own, borrowing what works from [Brev](https://github.com/henrikogaard/brev) and others |
| Other platforms | iOS, Windows and Android are planned later, so shared logic should not depend on the Mac |
| Language for shared logic | **Rust**, chosen in this plan. See the next section. |
| Microsoft accounts | Any Microsoft 365 organization must be able to sign in, not only the one that owns the app registration |

**Still needed:** a Google sign-in for the read-only run.

## Shared core in Rust, native app on each platform

Everything that decides whether mail is correct lives in one Rust core: sync, sending, storage, search, provider connections and calendar rules. Each platform then gets its own native interface on top. The Mac app is Swift.

| Option | For | Against |
|---|---|---|
| **Rust core (chosen)** | Runs on all four platforms. Strong mail, database and encryption libraries. One set of reliability tests covers every future app. | Two languages in the project, and a boundary between them to maintain |
| Swift everywhere | One language on Apple devices | Its official [Android support](https://www.swift.org/blog/nightly-swift-sdk-for-android/) only arrived in 2026, and the mail libraries are younger |
| Kotlin Multiplatform | Strong on Android and iOS | Less natural for a Mac-first app, with fewer suitable mail libraries |
| One web-based interface for all | Least interface work | Works against the fast, native Mac app that is the point of v1 |

**What this costs now:** the link between Rust and Swift has to be set up and kept simple. [UniFFI](https://github.com/mozilla/uniffi-rs), from Mozilla, generates it for Swift and Kotlin. Windows would use a [separate C# generator](https://github.com/NordSecurity/uniffi-bindgen-cs) that describes itself as young, so Windows carries the most risk. Milestone 0 tested the Swift link with 300,000 messages and it was fast enough.

**What stays out of v1:** no iOS, Windows or Android app is built. The core is only compiled and tested for those platforms, so that Mac-only assumptions are caught early.

**Borrowing from Brev:** its code is Swift, so its interface pieces can be reused directly with their MIT notice. Its sync and sending logic serves as a reference and a source of test cases.

## Proving the core later

The goal is to port the core to [Rattle](https://github.com/anthropics/rattle), a Rust-like language in which programs are proved correct. This starts only when the core is stable.

**It cannot run inside InWatch today.** As of December 2026, Rattle describes itself as an unmaintained research preview that should not be used in production. It only produces programs for x86-64 Linux, so nothing for this Mac, iPhone, Android or Windows. It also has no easy way to replace part of a Rust program, and calls to other languages are taken on trust.

So the way there is in steps:

1. **Now:** keep the rules that decide whether mail is correct apart from network and database code, as plain functions of their input. That helps the ordinary tests too.
2. **When the core is stable:** write the smallest and most important rules in Rattle beside the Rust code, and prove them. First the states of a message being sent (never lost, never sent twice), then how sync combines a listing with changes, then the change queue.
3. **Compare:** run the proved version and the Rust version on the same random input on Linux, so that a difference shows a mistake in the Rust version.
4. **Port the rest** if Rattle supports the platforms InWatch runs on by then.

## Architecture

| Part | Language | Job |
|---|---|---|
| `store` | Rust | Encrypted local database, search index, migrations |
| `sync` | Rust | Scheduling, saved positions, deadlines, watchdog, setting bad items aside, repair |
| `outbox` | Rust | Durable queue for sends. Changes to messages have one of their own in `changes`. |
| `providers` | Rust | One small interface, with Google, Microsoft and IMAP/SMTP/CalDAV implementations |
| `calendar` | Rust | Google and Microsoft calendars, the queue of calendar changes, recurrence, time zones, conflicts, invitations |
| `content` | Rust | Message parsing, HTML cleaning, building outgoing messages |
| `bridge` | Rust, generated Swift | The only connection between core and app. Small pages of results and change notices, never whole mailboxes. |
| Mac app | Swift | SwiftUI windows, with AppKit for the message list and editor where speed matters. Requires macOS 26. |

Each platform supplies a few services to the core: secure key storage, the sign-in browser window, notifications, and sleep or network changes.

**Main rule:** the interface reads only from the local database. Network work never blocks reading, writing or sending. Adding a provider means implementing one interface and passing a shared test suite, which is the main extension point for later contributors.

### Google
- **Mail uses the Gmail API**, not IMAP. Labels, category tabs and changes then come from Google directly, without treating every label as a folder.
- **First sync:** list all message IDs, saving each page so an interruption never restarts the list, then fetch newest first. New mail and anything the person opens always goes ahead of the backfill.
- **Changes:** poll Gmail's change history every 10 seconds while active. If the saved position has expired, compare lists of message IDs and labels instead of downloading again.
- **Speed limit:** Google allows [6,000 units per minute per user](https://developers.google.com/workspace/gmail/api/reference/quota). Fetching headers costs 20 units per message and full content costs 60. For 300,000 messages that is about **17 hours for headers and 50 hours for full content** at best. Listing the IDs takes only minutes.
- **What that means in use:** recent mail should be ready in minutes, while older mail fills in over a few days with visible progress. Search says what is not indexed yet and offers a server search for the rest.
- **Sending:** save a draft on the server, then send that draft. A draft that still exists after a lost reply was not sent.
- **Possible shortcut:** IMAP can fetch headers in bulk, but Google limits it to [2,500 MB a day](https://support.google.com/a/answer/1071518). Whether it is worth adding will be measured once Google sign-in works.

### Microsoft
- Mail and calendar use Microsoft Graph with [permanent item IDs](https://learn.microsoft.com/en-us/graph/outlook-immutable-id) and per-folder change tracking.
- Limits are [10,000 requests per 10 minutes and 4 at once per mailbox](https://learn.microsoft.com/en-us/graph/throttling-limits), so one shared limiter controls all requests.

### Other providers
- IMAP, SMTP and CalDAV, using change tracking where the server offers it and ID comparison where it does not.

### Sending
- Each message is saved with its permanent ID, then submitted, then confirmed by finding it in the provider's Sent folder. An unclear result is checked on the server and never blindly resent.
- Undo send holds the message locally. Send later runs from the Mac that is always on. Messages due while the app was closed are sent at next launch with a notice.

### Security
- The database is encrypted with AES-256. On the Mac, its key is protected by a post-quantum (ML-KEM) key held in the Secure Enclave, and sign-in tokens stay in the Keychain. Other platforms will supply their own equivalent.
- The core's connection library, [rustls](https://github.com/rustls/rustls), prefers post-quantum connections by default and falls back where a server lacks them. Server support tested on 23 December 2026:

| Post-quantum connection | Result |
|---|---|
| Google: Gmail API, sign-in, IMAP, SMTP | Yes |
| Fastmail: API, IMAP | Yes |
| iCloud: calendar | Yes |
| iCloud: IMAP, SMTP | No |
| Yahoo: IMAP | No |
| Microsoft: Graph, sign-in | No |

### Limits set by the providers
- The Gmail API has no documented way to schedule or snooze, so InWatch does both itself, as already decided.
- Rules run at Google and Microsoft through their own rule features. Anything those cannot express runs in InWatch and is labelled that way.

## Open source modules

All licenses below allow a later open source release. Exact versions will be pinned.

**Shared core (Rust)**

| Module | License | Use | Note |
|---|---|---|---|
| [UniFFI](https://github.com/mozilla/uniffi-rs) | MPL-2.0 | Connects the core to Swift, later Kotlin | Active. MPL covers changes to its own files only. |
| [rusqlite](https://github.com/rusqlite/rusqlite) | MIT | Database | Mature. Can build in SQLCipher. |
| [SQLCipher](https://github.com/sqlcipher/sqlcipher) | BSD-3-Clause | Database encryption | Mature |
| SQLite FTS5 | Public domain | Word, phrase and partial-word search | With all indexes, the database is about 2.6 times the size of the mail alone |
| [Tokio](https://github.com/tokio-rs/tokio), [reqwest](https://github.com/seanmonstar/reqwest) | MIT, MIT or Apache-2.0 | Background work and web requests | Mature |
| [rustls](https://github.com/rustls/rustls) | Apache-2.0, ISC or MIT | Secure connections | Mature |
| [oauth2](https://github.com/ramosbugs/oauth2-rs) | MIT or Apache-2.0 | Google and Microsoft sign-in | Works with the system browser on every platform |
| [mail-parser](https://github.com/stalwartlabs/mail-parser), [mail-builder](https://github.com/stalwartlabs/mail-builder) | Apache-2.0 or MIT | Reading and building messages | Active. Tested on malformed mail before adoption. |
| [async-imap](https://github.com/chatmail/async-imap) | MIT or Apache-2.0 | IMAP | Active. It can open a mailbox with change tracking, but InWatch must add the "changes since" and deletion requests. |
| [lettre](https://github.com/lettre/lettre) | MIT | SMTP | Mature |
| [icalendar](https://docs.rs/icalendar) | MIT or Apache-2.0 | Invitations and CalDAV | Active |
| [rrule](https://github.com/rrule-rs/rrule) | MIT or Apache-2.0 | Repeating events | Checked against Google's and Microsoft's own results |
| [jiff](https://github.com/BurntSushi/jiff) | MIT or Unlicense | Dates and time zones | Active |
| [pdf_oxide](https://crates.io/crates/pdf_oxide), [office_oxide](https://crates.io/crates/office_oxide) | MIT or Apache-2.0 | Text of attachments, for search | Young. Each file is read with a time limit, and one that fails is skipped. |
| [unicode-normalization](https://github.com/unicode-rs/unicode-normalization) | MIT or Apache-2.0, and Unicode-3.0 | Search without regard to accents | Mature |
| [ammonia](https://github.com/rust-ammonia/ammonia) | MIT or Apache-2.0 | HTML cleaning | Mature |

**Mac app (Swift):** Apple's own frameworks, plus [KeyboardShortcuts](https://github.com/sindresorhus/KeyboardShortcuts) (MIT) if global shortcuts are wanted.

**Fallbacks:** imap-codec (MIT or Apache-2.0) for IMAP, and calcard (Apache-2.0 or MIT) for calendars, although calcard's own repository is now archived. **Not usable as code:** Mailspring, because its GPL-3.0 license would force InWatch to use the same license.

## Milestones

Each milestone ends only when its checks pass.

| # | Delivers | Done when |
|---|---|---|
| **0. Prove the risky parts** | Fake servers and small experiments: Rust-to-Swift link speed, Gmail fetch speed, duplicate-send protection, encrypted search size, parser choice | Each experiment has a written result, and this plan is updated. The Swift app scrolls a 300,000-message list from the Rust core without stutter. |
| **1. Sync core** | Google mail sync and storage, no real interface, read-only. The core also compiles for iOS, Windows and Android. | SYNC-1 to SYNC-11 pass at 300,000 messages. A read-only run on the real accounts matches the server for 7 days. |
| **2. Sending core** | Outbox, undo, send later, aliases | SEND-1 to SEND-7 pass, with 0 lost and 0 duplicates in 10,000 fault-injected sends |
| **3. Daily mail app** | Outlook-style layout, unified inbox, threads, compose, signatures, shortcuts, Focused view for Google | It can be used for Google mail beside Outlook |
| **4. Microsoft mail** | Graph mail, Focused Inbox, categories | The same test suite passes for Microsoft |
| **5. Calendar** | Google and Microsoft calendars, combined view, three time zones, invitations, meeting links, conflicts | CAL-1 to CAL-5 pass, plus daylight-saving and repeating-event comparisons with both providers |
| **6. Full search and organizing** | Attachment contents, filters, rules, snooze, flags | Search results match a known answer set at 300,000 messages |
| **7. Other providers** | IMAP, SMTP, CalDAV | The shared suite passes for every provider chosen above |
| **8. Replace Outlook** | Polish, accessibility, backup, recovery | 14 days as the only client with no stuck item, no lost item and no manual reset |

## Testing against large Gmail mailboxes

| Layer | What it does |
|---|---|
| **1. Fake Gmail server** | Runs on this Mac with generated mailboxes of 10,000, 300,000 and 1 million messages, with realistic labels, threads and odd messages. No real mail is used. |
| **2. Fault injection** | Replays known failures: empty and expired positions, requests that never finish, dropped replies after a send, one message that blocks a folder, rate limits, bulk deletion of 280,000 items, app kills and sleep. |
| **3. IMAP test servers** | [Dovecot](https://github.com/dovecot/core) and [GreenMail](https://github.com/greenmail-mail-test/greenmail), as separate test programs that are not shipped |
| **4. Dedicated Google test account** | Seeded with 100,000 generated messages. At Google's limit this takes about 7 hours, once. It checks that the fake server behaves like the real one. |
| **5. Read-only run on the real accounts** | Compares message IDs and counts with Google. Uses read-only permission, never sends or changes anything, and logs only counts and hashed IDs. |

The core's tests need no interface, so the same suite will cover later platforms. Quick tests run on every change, and the 300,000-message and fault tests run nightly on that Mac.

**Performance targets at 300,000 messages**

| Action | Target (95% of the time) |
|---|---|
| App opens to a usable inbox | under 1 second |
| Open a downloaded message | under 100 ms |
| Switch folder | under 100 ms |
| Search results start to appear | under 200 ms |
| Scrolling during backfill | no visible stutter |
| New mail appears while online | under 30 seconds |
| Memory during backfill | under 500 MB |

## What this Mac needs

| Item | Status | Action |
|---|---|---|
| Mac Studio, M4 Max, 128 GB, macOS 27.0.1 | Ready | None |
| Disk | 222 GB free, 88% used | Enough. Full tests may use about 50 GB (estimate). |
| Xcode 27.1 with the macOS 27 SDK | Installed. A small test program compiled and ran. | None |
| Default Xcode | Set to 26.6, which has only the macOS 26.5 SDK | InWatch's build scripts will choose 27.1 themselves. The Mac's setting stays as it is. |
| Post-quantum keys, Secure Enclave, partial-word search | All available. ML-KEM works in the Secure Enclave. | None |
| FileVault disk encryption | On | None |
| Rust | Version 1.91 installed, for this Mac only | The project pins 1.100.1 for itself, because mail-parser needs 1.98. Your default stays as it is. |
| Code signing | A development certificate is present | Enough for personal use. Sharing the app later needs a Developer ID certificate and notarization. |
| Docker command | Installed, but its engine is not running | Needed only for the IMAP test servers |

### App registrations

These are being set up separately. The plan needs:

- **Google (Milestone 1):** a "Desktop app" client with the Gmail, Calendar and People APIs, type **External**, published to **In production** without verification. Google permits this for [fewer than 100 users](https://support.google.com/cloud/answer/13464323), with a warning at sign-in. In "Testing" status, sign-ins [expire after 7 days](https://support.google.com/cloud/answer/15549945). The Workspace account may also need the app allowed in its admin console.
- **Microsoft (Milestone 4):** a **multitenant** registration, meaning any organization's accounts can use it, for [mobile and desktop apps](https://learn.microsoft.com/en-us/entra/identity-platform/scenario-desktop-app-configuration), with `http://localhost` as a redirect address, no client secret, and permission for mail, sending, calendar and mailbox settings. This address suits the core's browser sign-in on both Mac and Windows. InWatch signs in through Microsoft's shared address for organizations, never one organization's own.
- **Microsoft approval in each organization:** allowing every organization does not mean each one accepts the app. Under [Microsoft's current default policy](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies), people cannot approve mail and calendar access themselves, so an administrator approves InWatch once per organization. [New apps without a verified publisher](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/configure-risk-based-step-up-consent) can also be sent to an administrator. InWatch should explain this at sign-in and offer an approval link to forward.
- **Later platforms** can be added to the same two registrations.
- **Open source:** contributors would use their own registration. One shared public sign-in requires Google's verification and [an outside security assessment](https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification).

Client details stay in a local file that git ignores.

## Main risks

| Risk | Response |
|---|---|
| The first Gmail sync takes days | Recent mail first, honest progress, server search for the rest, IMAP shortcut if measurements support it |
| Google may not keep our message ID, which would weaken duplicate protection | This happened: Gmail replaces it. InWatch now recognizes its messages by a header of its own, which Gmail keeps. See the [Milestone 2 results](milestone-2-results.md). |
| Google changes its limits. New rules [take effect on April 1, 2027](https://developers.google.com/workspace/gmail/api/reference/quota). | The plan already fits the free Standard tier |
| Smaller libraries stall or break | Each sits behind our own interface, with a fallback named for IMAP and calendars |
| The Rust-to-Swift link is slow or awkward | Tested in Milestone 0: fast enough, with room to spare |
| An organization's administrator does not approve InWatch | Ask for approval early for each organization that matters, and consider publisher verification before wider use |
| The young C# link delays Windows | Windows comes later, and a plain C interface is the fallback |
| v1 is large | Mail for Google becomes usable at Milestone 3, before the rest is finished |
