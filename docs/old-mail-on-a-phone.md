# Keeping only newer mail on a phone

A phone has less room than a computer. It can therefore keep the text and attachments of newer mail only. The setting belongs to one device and is off unless an app turns it on, so nothing changes on the Mac.

## What stays

- **Every message keeps its header and first words**, so lists, folders and counts are complete.
- Text and attachments stay for mail newer than the limit, and for older messages that are flagged, snoozed or drafts, that were opened in the last 14 days, or that have a change or a rule still waiting.
- Outgoing mail is stored separately, and the limit never touches it.

Everything else has stage 3 in the `message` table. It does not count as "still to download". The code is in `keep.rs`.

## What the app uses

| Call | What it does |
|---|---|
| `keep_days`, `set_keep_days` | The limit in days, or nothing for all mail. It works in both directions, in the background |
| `body` | Returns nothing for an older message, and starts its download |
| `text_place` | Here, at the service, coming, no connection, or failed, with a reason |
| `unsearched().older` | Messages whose text only the service can search. Ask it with `search_at_service` |
| `space` | Bytes used by mail and calendars, and their files on disk |

Attachments of an older message are downloaded only when somebody opens them.

## Measured on the Mac

With 100,000 downloaded messages, a limit of 90 days removed the text of 87,000 in 3.5 seconds of work, in steps of 66 ms at most. The space in use went from 572 MB to 102 MB. An iPhone will be slower and has not been measured.

## Known limits

- A database made before this change can remove old mail, but its file does not get smaller. The free room is used for new mail.
- The search index keeps older messages by subject and people. Their text and the text in their attachments is found by the service only, which looks for whole words.
