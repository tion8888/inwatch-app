# Milestone 0 results

Run on 23 December 2026 on a Mac Studio (M4 Max, 128 GB, macOS 27.0.1). The code is in [`experiments/m0`](../experiments/m0). All mail was generated. No real mailbox was used.

**Summary:** the approach works, and nothing found here calls for a different design. Three checks still need the real Google service, and there is no fake IMAP, Microsoft or calendar server yet.

## What was tested

| Question | Result |
|---|---|
| Is the Rust-to-Swift link fast enough? | **Yes.** A call takes 0.011 µs and a callback from a Rust thread 0.06 µs. Fetching 100 rows from the encrypted database takes about 0.8 ms. |
| Does a 300,000-message list scroll without stutter? | **Yes.** In three full runs of 1,200 frames at 120 Hz, the most work in any frame was 3.0 ms of the 8.3 ms available. One or two frames per run were late, by up to about 50 ms. Two more runs placed them in the first 0.2 seconds, while the window was opening. |
| Does sync recover at full size? | **Yes.** A 300,000-message sync was killed 4 times, then 129,000 messages were deleted on the server. It recovered by itself and matched the server exactly, repeating 92 downloads. |
| Can one bad message block the rest? | **No.** With 25 messages that never answered and 25 that always failed, the other 9,950 arrived and the 50 were set aside. |
| Does sync survive being killed at any moment? | **Yes.** 60 kills out of 60 runs, with mail arriving, changing and being deleted, and the saved position expiring. Messages and labels matched afterwards. |
| Can a request with an empty sync position happen? | **No.** An empty or zero position cannot be created. A rejected position causes one repair and is never sent again. |
| Can sync block sending? | **No.** With every read request hanging, a message still went out in under a second. |
| Is anything ever sent twice? | **No.** 0 duplicates in 12,000 sends, with lost requests, lost replies and 73 kills. |
| How big is an encrypted search index? | About 0.9 times the text for words, and the same again for partial words. See below. |
| Does the message parser cope with broken mail? | **Yes**, with two adjustments. 16 million randomly damaged messages caused no crash, and the slowest took 0.5 ms. |
| Can the Secure Enclave hold a post-quantum key? | **Yes.** An ML-KEM-768 key was created, used, reloaded and used again. |

## What changes in the plan

**1. Send through a server draft.** Two ways of sending were compared, 6,000 messages each:

| Method | Sent twice | Left for the person to decide |
|---|---|---|
| Send in one request | 0 | 7 |
| Save a draft on the server, then send that draft | 0 | 0 |

After a lost reply, a one-request send cannot tell "never arrived" from "arrived but not visible yet". Sending a draft consumes it, so a draft that is still there was not sent. This relies on Gmail behaving as its documentation describes, which still needs a real check.

**2. The first listing of message IDs must be resumable.** The first version of the experiment restarted the listing after every kill, so repeated interruptions could have stopped it from ever finishing. The full-size test exposed this. Each page is now saved as it arrives.

**3. Search needs two indexes.** For 626 MB of generated text in 300,000 messages:

| Index | Encrypted database, including the text | Time to build | Slowest search |
|---|---|---|---|
| Words, phrases and word starts | 1.17 GB | 44 s | 0.2 ms |
| Partial words | 1.17 GB | 69 s | 15 ms |

Having both would take about 1.7 GB (calculated, not measured). Encryption added about 5% to the size in a smaller test. The text was made from dictionary words, so real mail will differ. The database was mostly in memory, so the first search after a restart will be slower.

**4. The parser choice is mail-parser**, with its `full_encoding` option switched on. Without it, older Japanese, Chinese and Korean mail is unreadable. When a message is too broken to have a readable part, InWatch must show the raw body.

**5. IMAP library:** async-imap 0.12 can open a mailbox with change tracking and reads the change numbers. It has no ready-made call for "changes since" or for deletions, so InWatch has to add those. This came from reading its source, not from running it.

## Not done yet

| Check | Waiting for |
|---|---|
| Real Gmail fetch speed, and whether bulk IMAP headers are worth adding | Google app registration and a sign-in |
| Whether Gmail keeps our message ID | Answered in [Milestone 2](milestone-2-results.md): it does not |
| Whether a sent draft disappears at once, and how soon it can be found in Sent | Answered in [Milestone 2](milestone-2-results.md): seen in Sent within 1 to 3.5 seconds |
| Fake IMAP, SMTP, CalDAV and Microsoft servers | Built with the milestones that use them |

## Limits of these results

- The fake Gmail server answers instantly. A sync that takes seconds here takes hours against Google's limits.
- "Killed" means the process was stopped. Power loss was not tested.
- Kills came at varied times, not at every possible instruction.

## Run it again

From `experiments/m0`:

```bash
cargo test --release
```

```bash
cargo test --release -p m0-sync -- --ignored --nocapture
```

```bash
./bridge/run.sh
```

```bash
cargo run --release -p m0-search -- 300000 enc trigram /tmp/m0-search.db
```

The last one needs a database path that does not exist yet.
