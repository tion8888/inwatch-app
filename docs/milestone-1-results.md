# Milestone 1 results

Run from 23 to 30 December 2026 on the Mac Studio, first against a fake Gmail server with generated mail, then read-only on two real accounts. The code is in [`crates`](../crates).

**Status:** the read-only Gmail sync core is built and passes every sync requirement. It then matched two real Gmail accounts in every comparison that finished, over almost 7 days. Google ended both sign-ins 1 to 2 hours before the end.

## Sync requirements

The requirements are described in the [list of what InWatch promises](reliability.md).

| ID | Test | Result |
|---|---|---|
| SYNC-1 | Killed 100 times across at least 1,000 batches of changes, with positions expiring | Messages, labels and unread state matched the server |
| SYNC-2 | Position rejected after 1,000 deletions and 600 label changes | One rejected request, then repaired. Only the 40 new messages were downloaded. |
| SYNC-3 | 50 messages among 10,000 that hang, fail or return nonsense | 9,950 arrived and 50 were set aside. All 50 arrived once the server recovered. |
| SYNC-4 | Server goes silent, fails, or refuses for quota. A job hangs forever or crashes. | Each recovered without a restart of the app, and no message was blamed for an outage |
| SYNC-5 | One account's inbox listing and 1,000 of its newest messages hang | New mail in both accounts arrived in under 1 second |
| SYNC-6 | Rows deleted, added and altered at random, while mail kept changing | Repaired by the next comparison, three times out of three |
| SYNC-7 | Counts checked throughout the first sync of two accounts | The combined count always equalled the sum, and partial counts were marked as partial |
| SYNC-8 | Status compared with five kinds of fault | Each was named correctly, and no check was claimed that had not succeeded |
| SYNC-9 | Local copy rebuilt with an unsent message, a draft and a calendar change waiting | All three survived. The calendar change was a stand-in, because calendars do not exist yet. A test on Windows also showed that a check in progress during the rebuild could leave the mailbox empty. That is fixed and has its own test. |
| SYNC-10 | 280,000 of 300,000 messages deleted at once | Done in 5 to 6 seconds, whether reported as changes or found by comparing |
| SYNC-11 | Attachment downloads cut off, shortened, or with expired download IDs | Every file ended complete. No partial file was ever kept, and each failure gave its reason. |

## At 300,000 messages

| Measure | Target | Result |
|---|---|---|
| Memory during sync | under 500 MB | 30 MB |
| Read 100 rows of a folder during sync | under 100 ms, 95% of the time | 1.1 ms (slowest 9.5 ms) |
| Folder list with unread counts | none set | 40 ms, 95% of the time |
| Headers downloaded again after three kills | none set | 30 to 45 |

The fake server has no speed limit in these runs. On real Gmail, all headers for 300,000 messages take about 17 hours. The newest 500 messages are downloaded in full first.

## Bugs the tests found

- **Mail missing without an error.** If Google rejected the saved position just as a step of a comparison was finishing, the next comparison could skip its list of all messages. It appeared in 7 of 16 runs of SYNC-1 under load, and in none of 40 after the fix. A direct test now covers it.
- **A change made elsewhere could be overruled.** If a star was added in InWatch and removed on another device before InWatch had the server's answer, it stayed in InWatch until the next full comparison. A report that contradicts a recent change now makes InWatch ask for that message again.
- **An empty mailbox after a rebuild**, described under SYNC-9.
- **Slow turns at the database.** A busy sync could keep other work waiting for seconds. Access is now first come, first served.

## Design choices worth knowing

- **Losing the sync position is now cheap.** InWatch compares message IDs and labels in lists of 500, instead of downloading every message again. For 300,000 messages that should take minutes rather than most of a day (estimated from Google's quota).
- **Each job runs on its own:** checking for changes, comparing, and downloading new, recent and older mail. None waits for another.
- **An outage is never blamed on a message.** A message is set aside only if the server was answering other requests.
- **The Gmail client can only read.** It has no code for changing mail, it asks Google for read-only permission, and a test fails if it ever tries anything else.

## Platforms

| Platform | Result |
|---|---|
| macOS | Compiled, all tests pass |
| iOS, Android | Compiled. Tests were not run on a device. |
| Windows | Compiled, and every test passed on commits `755e4ca` and `f5b65e2`. Earlier runs had found the missing-mail bug described below. |

On Android, the app will also have to connect the system's certificate checks at startup.

## Trial on real accounts

The 7-day run started on 23 December 2026 with a large and a small account. It restarted that morning on the build that fixes the comparison bug above, and ends on 30 December. First findings:

- **Google's speed limit is the real limit, as planned.** Listing all messages of the larger one took about a minute. At the rate measured so far, headers for the larger account take roughly 5 hours and full messages about 15 more.
- **One problem that the fake server had hidden:** downloads used up the quota, so the list of messages barely moved until they finished. Listing now goes first, and a test at Google's real speed limit covers it.
- **Memory:** about 27 MB with the larger account.

`inwatch-cli` syncs real accounts read-only and compares the result with Google every 6 hours. It prints counts and fingerprints, never addresses or subjects. Keys and sign-ins stay in the Mac's Keychain, and mail stays in an encrypted database.

Build it with the script, which also signs it. macOS treats every unsigned build as a new program and would ask about the Keychain each time, so an unsigned copy refuses to use the Keychain.

```bash
scripts/build-cli.sh
```

```bash
target/signed/inwatch-cli login <file downloaded from Google>
```

```bash
target/signed/inwatch-cli run
```

While the Google registration is in "Testing", Google ends each sign-in after 7 days, so a 7-day run may need one more sign-in.

**A send or a click could wait seconds for sync.** On a busy Mac, a message sent during a first sync sometimes took over 5 seconds to leave. It was never lost or doubled. There were three causes:

- Sync saved almost every message by itself, which kept the database busy all the time. It now saves what arrives within 100 ms together.
- Several parts of sync could stand in line for the database at once. Now only one may, so what the person does waits for one save at most.
- SQLite makes whoever writes next move the log into the database, for everything written before. One send spent 4 seconds on that. A thread of its own does it now.

A second look showed the limits of this. When another program forces the disk constantly, macOS holds up all writes, and a save of 100 messages took up to 3 seconds. Saves now get smaller while that lasts, down to 16 messages, so the longest took about 1 second. Even smaller saves made it worse, because a save of a single message then takes over 100 ms as well.

The sending tests failed in 5 of 6 rounds before this, and passed in 6 of 6 after it. Headers of 300,000 messages now arrive in 22 seconds from the fake Gmail server, down from 68, and the log stayed at 100 MB or less.

**Opening several databases at once could fail**, with the message "An error occurred with PRAGMA key". SQLite lets other threads in a moment before SQLCipher has started, because of how the library we use builds it. With that moment stretched to 20 ms, opening 12 databases together failed 50 times out of 50. InWatch now opens the first one alone, and then none of 50 failed. A person with one mailbox database would hardly ever have met this, but the tests did.

### Comparisons with Google during the run

A separate check lists both sides every 6 hours and compares every message's existence and labels.

| | Larger account | Smaller account |
|---|---|---|
| Comparisons finished | 20 of 27 | 27 of 27 |
| Differences found | 0 | 0 |
| Last comparison | 30 December, 5:31 AM | 30 December, 5:31 AM |
| Messages set aside | 0 | 0 |
| Longest time since the last check for new mail, sampled every 10 minutes | 62 seconds, during the first download | 23 seconds |
| Google ended the sign-in | 30 December, about 8:35 AM | 30 December, about 9:20 AM |

Times are Eastern. The run was due to end at 10:18 AM on 30 December.

- **The run ended slightly early.** Google ends sign-ins after 7 days while the registration is in "Testing", and these were made shortly before the run started. InWatch stopped checking, said that a new sign-in was needed, and kept the mail it had. So the run covers about 6 days and 22 hours for the larger account, and 6 days and 23 hours for the smaller one. Nothing was compared after 5:31 AM that day.
- **Seven comparisons of the larger account did not finish**, four on 24 December and three on 26 December, because Google asked InWatch to slow down. Checks for new mail went on meanwhile. The next comparison that finished found 0 differences each time.
- **The program was never restarted** during the run.

## Still open

- A comparison that Google slows down is given up until the next one, 6 hours later. It could wait and carry on instead.
- Whether bulk IMAP headers are worth adding, given the measured speed
- Whether Gmail keeps our message ID and how sent drafts behave. Both need permission to send. See the [Milestone 2 results](milestone-2-results.md).
- Search, which comes in Milestone 6

## Run the tests

```bash
cargo test --release
```

```bash
cargo test --release -p inwatch-core --test full_size -- --ignored --nocapture
```

```bash
./platforms.sh
```
