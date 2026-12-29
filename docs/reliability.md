# What InWatch promises

These are the failures of mail apps that InWatch is built to avoid: messages that wait in the Outbox without a word, a sync that stops at one message, a calendar change that never reaches the server, and an account shown as "connected" while nothing works. Tests and other documents use the IDs, such as SEND-1.

Each one has a pass/fail test. "Fake server" means the local test servers described in the [implementation plan](implementation-plan.md).

## Sending

| ID | Requirement | Test |
|---|---|---|
| SEND-1 | A message is saved to disk before Send reports success. It moves through named states: queued, submitting, accepted, confirmed in Sent, failed, or uncertain. | Kill the app at every state change, 1,000 runs. No message is lost and none is sent twice. |
| SEND-2 | Every message gets a permanent ID before the first attempt. After a dropped connection, InWatch looks for that ID on the server before doing anything else. | Fake server accepts the message, then drops the reply. Exactly one copy exists and the Outbox clears itself. |
| SEND-3 | If the server cannot say whether a message was sent, it is marked uncertain and the person decides. It is never resent silently. | Fake server drops the reply and hides the message from search. No second send occurs. |
| SEND-4 | Nothing waits silently. If a message is not accepted within 60 seconds while online, a visible notice gives the reason and the next step. | Block only the sending endpoint. The notice appears within 60 seconds. |
| SEND-5 | Sending never waits for sync. | Hang all sync requests during a 300,000-message backfill. A new message is accepted within 5 seconds of its undo period ending. |
| SEND-6 | Receiving and sending health are checked and shown separately. | Reject only the sending sign-in. Receiving shows healthy, sending shows "sign in again". |
| SEND-7 | Any unsent message can be opened, copied, returned to Drafts or cancelled, including offline. | Do each action from every unsent state. The text and attachments stay intact. |

## Sync

| ID | Requirement | Test |
|---|---|---|
| SYNC-1 | A saved position is stored in the same database transaction as the changes it covers. An empty or invalid position can never be sent. | Kill the app during 1,000 sync batches. Local state always matches the server afterwards. Request builder rejects an empty position. |
| SYNC-2 | A rejected or expired position triggers one automatic resync of that scope. The same rejected request is never repeated in a loop. | Fake server rejects the position. At most one retry, then recovery with no action by the person. |
| SYNC-3 | One bad item cannot block others. After 3 failed attempts it is set aside, shown as a placeholder, and retried later. | Put 50 broken or hanging messages among 10,000. The other 9,950 load. |
| SYNC-4 | Every network request has a deadline, and a watchdog restarts any sync job with no progress for 60 seconds. | Fake server accepts requests and never answers. Work resumes without an app restart. |
| SYNC-5 | Folders and accounts sync independently, with recent mail first. | Hang one folder of one account. New mail elsewhere still appears within 30 seconds. |
| SYNC-6 | InWatch regularly compares its message IDs with the server and repairs differences by itself, including Sent. | Delete, add and alter local rows at random. All are repaired in the next check without a reset. |
| SYNC-7 | Unread counts come from one source. Partly synced folders are labelled as such, and "All Accounts" always equals the sum of its accounts. | Check the sum after every batch of a full backfill. |
| SYNC-8 | Status shows facts for each account: last successful check, items left, items set aside, last error. "Connected" alone is never shown. | Compare the status with the fake server's log for each injected fault. |
| SYNC-9 | A full rebuild of local data never touches unsent mail, drafts or unsaved calendar changes. | Rebuild with all three present. All survive. |
| SYNC-10 | Large remote changes are handled in batches without freezing the app. | Delete 280,000 messages on the fake server. The app stays within its response limits and ends in the right state. |
| SYNC-11 | Attachments download separately, resume or restart after failure, and are checked for size before use. Errors name the real cause. | Cut the connection at random points. The file is either complete or offered for retry. |

## Calendar

| ID | Requirement | Test |
|---|---|---|
| CAL-1 | Calendars sync directly with the provider. Changes made elsewhere appear within 60 seconds while online. | Change 100 events on the fake server and measure. |
| CAL-2 | An event not yet saved on the server is visibly marked. A failure shows a notice and keeps everything the person entered. | Reject the save with each known error type. |
| CAL-3 | Event saves use the same durable queue and duplicate protection as mail. | Drop the reply after the server saves. Exactly one event exists. |
| CAL-4 | For any change to a meeting with guests, InWatch asks whether to notify them and passes that choice to the provider explicitly. It reports "accepted by provider", never "delivered". | Check the recorded request for every kind of change. |
| CAL-5 | Unanswered invitations stay visible on the calendar with their meeting link, whatever happens to the email. | Move the invitation email to Trash. The event remains. |
