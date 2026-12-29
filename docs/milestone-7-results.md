# Milestone 7 results: iCloud, Fastmail and other services

Run on 23 December 2026 on Linux. This is the shared Rust part: mail over IMAP and SMTP, calendars over CalDAV, and finding a service's servers from an address. The sign-in and settings screens are part of the Mac app.

**Status:** built, and passes every test on fake servers and on three real server programs. Nothing has been tried with a real iCloud or Fastmail account, and nothing on Windows. See [what only a real account can show](#to-check-with-a-real-account).

## What was tested

| Against | What | Result |
|---|---|---|
| Fake servers that behave like iCloud, like Fastmail, and like very basic ones | The tests that Gmail and Microsoft also pass: sync, changes, sending, search, rules, snooze | All pass |
| Fake calendar servers of the same three kinds | CAL-1 to CAL-5, repeating events, random changes with faults | All pass |
| [Cyrus](https://www.cyrusimap.org) 3.8, the open source server that Fastmail works on | 300 awkward messages, changes from both sides, sending, search, folders; calendars with the 21 saving steps, guests and a series | All pass |
| [Dovecot](https://www.dovecot.org) 2.3 | The same mail test | Passes |
| [Radicale](https://radicale.org) 3.9 | The same calendar test, without guests | Passes |

The fake servers also ran the large tests: a first sync of 300,000 messages, 1,000 forced quits while sending, and 1,000 sends with one request in five going wrong. No message was lost or sent twice.

To repeat the tests on real servers, see [`real-servers.sh`](../scripts/real-servers.sh) and [`real_servers.rs`](../crates/inwatch-core/tests/real_servers.rs).

## How an account is added

1. InWatch looks up the servers. It knows iCloud and Fastmail. For others it asks the domain itself, its DNS, and Mozilla's public list, and then tries usual names. Only the part after the @ leaves the computer.
2. The person sees the server names before any password is sent, unless the service is a known one.
3. InWatch signs in to receiving, sending and calendars once each, and says which of them work.
4. The settings and the password go into the Keychain.

iCloud and Fastmail need a separate password that the person makes on their website. The normal one does not work. Fastmail's Basic plan does not include access for other apps.

The steps for the app are in [`servers.rs`](../crates/inwatch-bridge/src/servers.rs).

## Why InWatch has its own IMAP and CalDAV code

The plan named async-imap and icalendar. Both leave the difficult parts open: requests for what changed or vanished, pipelining, and keeping everything that other programs wrote into an event. What remains is small enough to own, and has no unsafe code.

## Faults that the tests found

- **About half the messages were missing at Dovecot.** It works on several requests side by side, and InWatch took the late answers for deleted messages. The fake server now does the same.
- **No mail loaded at Cyrus 3.8.** It sends random bytes as a folder's permanent ID. InWatch now notices and uses names.
- **A folder that its server numbered anew lost its messages** if a connection still had it open.
- **A message that had just arrived could be missing until the next full comparison**, if another request had opened its folder within the 50 ms before.
- **A new place for a whole series did not reach times that had been changed on their own.** Google and Microsoft pass it on to them, so InWatch now writes it there too.
- **A crossed-out draft stayed behind** when the connection broke at the wrong moment.

## Known limits

**Mail**
- If the answer to a sent message is lost and the server does not file sent mail itself, only the person can say whether it went out. InWatch asks instead of guessing.
- A message moved by another program gets a new ID. Its snooze ends, and a rule may run on it again if it comes back to the inbox.
- All mail counts as "Focused", because these services do not sort it.
- Rules run only in InWatch.
- Basic servers tell about read and flagged marks only for the newest 500 messages of a folder until the next full comparison. Without UIDPLUS, removed messages stay there, crossed out.
- After sending, the crossed-out draft can stay in Drafts for about 15 seconds. InWatch does not show it.

**Calendars**
- The server always tells guests about changes, and there is no online meeting to add.
- A server that cannot send invitations gets no events with guests. InWatch says why.
- Changes by other programs to "this and all later" times, written as one exception, are shown as unreadable instead of guessed.
- The only sign-in is a name and password.

## To check with a real account

The steps for iCloud are `login-icloud`, `check-icloud` and `check-icloud-send` of the [trial tool](../crates/inwatch-cli/src/icloud_check.rs). The last one sends at most ten messages from the account to itself, and [a guard](../crates/inwatch-core/src/imap/trial.rs) refuses to touch any other.

1. Signing in with an app-specific password, at both services
2. iCloud: whether the name before the @ is accepted for receiving, and moving messages, which it can do without saying so
3. Whether iCloud or Fastmail put sent mail into Sent by themselves
4. How many connections each allows, and how fast a large mailbox arrives
5. Calendars at iCloud: a shared calendar, an invitation, and the saving test with temporary events
6. An address at a domain of one's own
