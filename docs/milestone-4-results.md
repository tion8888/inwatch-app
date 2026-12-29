# Milestone 4 results

Run on 23 December 2026 on Linux, against a fake Microsoft server on the same computer. The code is in [`microsoft.rs`](../crates/inwatch-core/src/microsoft.rs) and [`graph.rs`](../crates/inwatch-core/src/graph.rs).

**Status:** built, and passes every test on the fake server. On 24 December 2026 it also passed the checks with a real Microsoft 365 account. See [what is known now](#with-a-real-account).

## The same tests as Gmail

Every sync, sending and mail-change test now runs once for Gmail and once for Microsoft. All of them pass for both.

| Test | Microsoft |
|---|---|
| SYNC-1: killed 100 times during more than 1,000 batches of changes | Nothing lost, in 3 of 3 runs |
| SYNC-2 to SYNC-9 and SYNC-11 | Pass |
| SYNC-10: 280,000 of 300,000 messages deleted at once | 29 seconds when reported as changes, 12 seconds when found by comparing |
| SEND-1: killed 1,000 times while sending | Every message sent exactly once |
| SEND-2 to SEND-7 | Pass |
| 10,000 messages with one request in five going wrong | 9,504 sent exactly once. The other 496 were taken back and never sent. |
| Archive, delete, flag, move, mark as read, undo | Pass |

At 300,000 messages:

| Measure | Target | Result |
|---|---|---|
| Memory during sync | under 500 MB | 123 MB |
| Read 100 rows of a folder during sync | under 100 ms, 95% of the time | 0.6 ms |
| All headers, with three kills on the way | none set | 81 to 86 seconds, on a server without a speed limit |

## How it works

- **Sign-in** is open to every Microsoft 365 organization. If an administrator has to approve InWatch first, the error says so, and there is a link to forward to them. Microsoft renews the lasting sign-in each time it is used, so the app must save the new one (`keep_secrets` in the bridge).
- **Changes come per folder.** Microsoft has no list of changes for the whole mailbox and no "start from now". InWatch keeps a position for each folder, and the first one takes a walk through that folder. Listing and new mail do not wait for those walks.
- **Headers come with the lists**, 500 at a time. A second list request adds each message's size and references, because Microsoft refuses to include those in its lists of changes. This should make the first sync much faster than at Gmail, where each header is a request of its own.
- **Four requests at once** is the limit for a mailbox. One is always free for sending and one more for new mail. Calendar has to use the same connection (`Graph::beside`).
- **One folder per message.** Exchange has folders, not labels. Archiving means moving to Archive, and any other move means leaving the old folder. InWatch writes down both sides, so Undo returns each message to where it was.
- **Labels in the database:** the well-known folders have the same names as at Gmail (`INBOX`, `SENT`, `DRAFT`, `TRASH`, `SPAM`) plus `ARCHIVE`. Other folders use their Microsoft ID. Flagged is `STARRED`, Focused Inbox is `FOCUSED`, and categories are `category:<name>`.
- **Sending** saves a draft and sends it. The draft and the sent message keep the same ID, so InWatch can ask what became of it. Files over 3 MB are uploaded in pieces, and until all have arrived the draft carries an ID that marks it as unfinished.
- **Deleting never erases.** It moves to Deleted Items. Only InWatch's own unsent drafts are erased.

## Bugs the tests found

- **A picture inside the text was dropped** from messages over about 3 MB. Fixed before any use.
- **Microsoft refused every list of changes** at the first try with a real account, because InWatch asked it to include size and references. The documentation does not mention this limit. The fake server now refuses the same request.
- Comparing the fake server with Microsoft's documentation and known faults, and making it as strict, brought up four more:
  - **A draft edited in Outlook stayed as it was in InWatch**, because at Microsoft it keeps its ID. It is now downloaded again.
  - **A folder that Microsoft lost for a moment was emptied in InWatch.** Someone reported this for the inbox during an outage. InWatch now makes sure before it believes that a folder is gone.
  - **A folder whose pages take Microsoft too long never finished loading.** InWatch now asks for smaller pages.
  - **Some files of almost exactly 3 MB might have been refused**, because Microsoft does not say how it counts a MB. InWatch now tries both ways.
- **The first download was slow.** The list ran ahead of the headers, and those that no longer fit in memory were fetched one by one. The list now waits for them.
- **It stayed slow after quitting part way, or when answers took long.** InWatch guessed from pauses which headers nobody needed, and threw good ones away. At 300,000 messages up to 48,000 headers were then fetched one by one. Sync now says which ones are not needed. With three interruptions about 8,000 are left, which are the ones that were in memory at that moment.

## With a real account

Run on 24 December 2026 on a Mac, with one small real Microsoft 365 mailbox:

- **Reading:** every header arrived within 26 seconds, and the copy matched the server with no differences.
- **Sending:** 6 test messages from the account to itself each arrived exactly once, including two whose answers were deliberately lost. One message was taken back and never sent.
- **Changing:** flag, read state, archive and delete worked on one of those messages, and so did undoing each of them.
- **Afterwards:** every message was downloaded in full, none was set aside, and the copy still matched with no differences.

Point by point, with what is still open:

Reading:

1. Sign-in, and approval by the organization: **works**
2. The folder list reports which folders have new mail. If it does not, new mail in less used folders takes longer to appear. *Open.*
3. Lists include each message's size and references: **only ordinary lists do**, so InWatch now asks one of those
4. Speed and limits with many folders. *Open*, as this mailbox is small. A large real mailbox is also still untested.
5. Attachments: **a small and a large file came back identical**. Pictures inside the text are *open*.

Sending and changing:

6. Microsoft **keeps our Message-ID**, unlike Gmail, so InWatch finds its own message again after a lost answer.
7. A reply **joins the right conversation**.
8. How a message looks while it is in the Outbox. *Open.*
9. A message that leaves a folder and comes back may not be reported there ([known fault](https://learn.microsoft.com/en-us/graph/known-issues)). InWatch relies on the other folder's report instead, which passes on the fake server. *Open.*
10. Moving a message to the folder it is already in **does no harm**.
11. Aliases, *open*. They are off by default, because Microsoft replaces them with the main address unless the organization allows them.

The trial tool can repeat these checks, and prints no addresses. `check-microsoft` only reads. `check-microsoft-send` sends six messages from the account to itself, so it needs the owner's approval first:

```
scripts/build-cli.sh
target/signed/inwatch-cli login-microsoft <client ID>
target/signed/inwatch-cli check-microsoft
target/signed/inwatch-cli check-microsoft-send
```

## Not included

- Shared mailboxes, mail rules and automatic replies
- Personal Microsoft accounts (outlook.com), which the registration does not allow
- Finishing the new bridge functions in the Mac app
