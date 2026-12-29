# Milestone 2 results

Run on 23 December 2026 on the Mac Studio, first against a fake Gmail server and then with 11 test messages on real Gmail. The code is in [`outbox.rs`](../crates/inwatch-core/src/outbox.rs) and [`compose.rs`](../crates/inwatch-core/src/compose.rs).

**Status:** done. Sending passes every sending requirement on the fake server, and a check with real Gmail.

## Sending requirements

The requirements are described in the [list of what InWatch promises](reliability.md).

| ID | Test | Result |
|---|---|---|
| SEND-1 | Sending program killed 1,000 times, aimed at the moments around each request | 2,000 messages, each sent exactly once |
| SEND-2 | Three answers lost after the server sent the message, and three requests lost before | Exactly one copy of each, and the Outbox cleared itself |
| SEND-3 | Answer lost, and the message hidden from search | Marked uncertain and never sent again without being asked. It settles itself if the message turns up in Sent. |
| SEND-4 | Only the sending request hangs | A notice with the reason and next step, due after 30 seconds. A refused message shows the server's reason at once. |
| SEND-5 | All sync requests hang during a first sync of 300,000 messages. Separately, sync uses Google's full allowance. | Accepted within 5 seconds of the undo period ending, both times |
| SEND-6 | Permission to send withdrawn, while reading still works | Sending shows "Sign in again" and receiving stays healthy, even with nothing to send. The waiting message goes out by itself after the fix. |
| SEND-7 | Take back, throw away and copy, from each of the four unsent states, with sending stopped | Text and attachments stayed intact, and nothing was sent afterwards |
| Milestone | 10,000 messages while one request in five goes wrong, and some are taken back | 9,504 sent exactly once. The other 496 were taken back and never sent. |

## How it works

1. **Send** writes the finished message to disk, with a permanent ID, before it reports success. The write is flushed to the disk itself, which is meant to survive a power cut. A power cut was not tested.
2. When the undo period or planned time is over, InWatch saves a draft on the server and then sends that draft. Sending uses the draft up, so a draft that still exists was not sent.
3. After any interruption, it looks for the message in Sent and then for the draft, before doing anything else.
4. If both are missing for 2 minutes, the person decides.

**Taking a message back is honest.** If the message may already be on its way, InWatch says it is checking. It deletes the draft on the server first, because that proves the message can no longer be sent.

**Sync cannot crowd out a send.** Under load, a busy sync job kept retaking the database, and a send waited 5 seconds. Access is now first come, first served. In a direct test, the longest wait fell from 1.7 seconds to 15 ms.

## Also included

- Undo and send later. A message that was due while InWatch was closed goes out at the next start, with a notice.
- Sending from confirmed aliases. InWatch refuses an address the account cannot use, because Gmail may otherwise replace it.
- Replies that come from the address the message was sent to, honor Reply-To and stay in their conversation.
- Attachments, up to 35 MB for the whole message. A larger message is refused before sending, with the reason.
- Messages do not contain this computer's name.

## Check with real Gmail

On 23 December 2026, 11 test messages went out from two real accounts, each only to itself. Every one arrived exactly once.

| Checked | Result |
|---|---|
| Plain text, accents in the subject, and a 300 KB attachment | Arrived unchanged |
| Time from Send until seen in Sent | 1 to 3.5 seconds |
| Undo | Never sent |
| Reply | Joined the right conversation |
| Alias, on the one account that has one | Arrived from the alias |
| Connection dropped after Gmail took the message | At first, InWatch had to ask the person. After the fix below, it found the message by itself in about 4 seconds, on both accounts. |

**Gmail replaces our permanent message ID.** It does so as soon as a draft is saved, and keeps no trace of the old one. InWatch therefore could not find its own message after a dropped connection, and after 2 minutes asked the person whether it was sent. It never sent a second copy. InWatch now also puts the ID in a header of its own, `X-InWatch-ID`, which Gmail keeps, and looks for that in the conversation and among the newest messages in Sent. The fake server now replaces IDs the same way.

Recipients can see this header. It holds a random number and the sender's domain, which they already know.

**Not checked with real Gmail:** Bcc, attachments larger than 300 KB, and a power cut.

## Not included yet

- Drafts are kept only on this computer until they are sent. Showing them on other devices comes with the compose window in Milestone 3.
- Choosing and editing signatures, also in Milestone 3.

## Run the tests

```bash
cargo test --release -p inwatch-core --test send
```

```bash
cargo test --release -p inwatch-core --test send -- --ignored --nocapture
```
