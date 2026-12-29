# Milestone 3 results

Run on 23 December 2026 on the Mac Studio, against fake Google and Microsoft servers. The app is in [`mac`](../mac/README.md).

**Status:** the app works on the fake servers. It has not been opened on a real account yet, so this milestone is not finished.

## What works

- All Inboxes and separate accounts, Focused and Other, folders, unread only, conversations
- Archive, delete, move, flag, mark read and unread, each with undo
- New message, reply, reply all and forward, with address suggestions, signatures, attachments, Cc and Bcc
- Undo send, send later, Outbox and drafts
- Find in message, notifications, the Dock count, settings and dark mode
- Adding a Google or Microsoft 365 account, tested against a fake sign-in page: allowed, cancelled, and waiting for an administrator
- Reading mail aloud
- Calendars from both services in one view: day, work week, week and month, with up to three time zones
- Events: create, change, move and resize by dragging, delete, repeat, invite guests, and answer invitations
- Event reminders, and offering free times in a message
- Search in all mail with filters, with the words found marked in the list and in the message. What is not searchable yet is said, and the mail service can be asked.
- Snooze, with undo, a list of what is snoozed and a notification when it comes back
- Rules: written from a message or from nothing, tried on older mail first, with undo. The window says where each rule runs.
- Signatures with formatting, links and pictures
- Printing a conversation
- Settings for the calendar, the Reply button and the attachment warning
- A menu bar that follows the screen, and a list of every shortcut

InWatch asks before it tells guests about a change. A change the service does not have yet is marked in the grid, in the details and in the sidebar.

## Speed

Two accounts with 300,000 messages each, during their first sync.

| Action | Target | Measured |
|---|---|---|
| App opens | under 1 second | 0.94 s three times, with 600 messages. Not measured with 300,000. |
| Open a message | under 100 ms | the window never waited more than 25 ms |
| Switch folder | under 100 ms | at most 87 ms |
| Scroll during a first sync | no visible stutter | at most 12 ms |
| Memory during a first sync | under 500 MB | 286 MB |

The calendar was measured with 5,000 events in one year, about 14 a day.

| Action | The window waited at most |
|---|---|
| Next or previous week | 39 ms |
| Month view, next or previous month | 80 ms |
| From month to week | 86 ms |

Each was measured once, not often enough to claim the target's 95%. Memory was read about 60,000 messages into each account, not at the end.

## Checks from the UI spec

| ID | Result |
|---|---|
| UI-1 | Passed at 1,080 × 560, with an open reply |
| UI-2 | Passed. A test measures the text and background colors in light and dark. |
| UI-3 | Seen in every list and message opened. No automatic test. |
| UI-4 | Passed. A test goes through the sending states. |
| UI-5 | Archive, delete, move, snooze and send came back. |
| UI-6 | Partly. With the server off, the lists opened and the app said what was not working. Not every screen was tried. |
| UI-7 | Partly. The keys of the mail and calendar menus, Search and Snooze were tried. Using every screen without a mouse was not. |
| UI-8 | See Speed |
| UI-9 | Not run |
| UI-10 | Reading worked during a first sync. Writing and sending in the app were not tried then. |

## Found and fixed on the way

- macOS's own address suggestions stopped the rest of the app while they were open, including saving drafts. InWatch now has its own.
- ⌘Delete and ⌃E deleted or archived the open email while a reply was being written. They now act on the text.
- Two copies of the app could open the same mail. The second one now refuses.
- Leaving the month view for the day or the work week closed the app. All 16 changes between views are now tried.
- Building the app while it ran made macOS close it. The build now moves the finished app into place.
- The first event reminder never came, because the first check did not save its time.
- After switching to the calendar, ⌘N and other keys still acted on mail, because SwiftUI brings a menu up to date only when it is opened. It is now brought up to date with every switch.
- Changing a setting during a first sync could hold up the window for a second, because it waited for its turn in the database. Settings are now saved in the background.
- Archiving or marking as read held up the app for up to 3.4 seconds while message contents were downloading, because the search index saved its work in large pieces. It now saves in steps of about 20 ms. With 120,000 messages arriving on a busy Mac, 480 such changes took 93 ms at most.
- Later in a first sync, the whole app could stop for 13 seconds or more, because SQLite joined parts of the search index in one very large step. InWatch now does that itself in small steps. The same 10 minutes of random use, with 60,000 messages in each of two accounts, then took 596 ms at most for any of 1,417 actions.
- Right after a mailbox was rebuilt, a check that had started before could mark it as up to date while it was still empty. A snoozed message could then be forgotten and stay in the archive.
- An account can be removed. The window first lists what exists only on this Mac, and the app refuses if that list has changed since.
- A long address or date pushed other parts of a message's header out of a narrow window.
- Quitting during the undo time sends the message first. If a message cannot go out, the app says so before it quits.

## iCloud, Fastmail and other services

"Add an account" now also takes an address and a password. InWatch looks up the servers, shows their names, tries them, and says which part does not work. When only the calendars fail, the account can be added without them. For iCloud and Fastmail it says where to make the separate password that they want. Signing in again keeps the servers. The passwords and servers are in the Keychain.

`mac/demo.sh` shows such an account next to the other two. On the fake servers these were tried by hand: adding an account, a wrong password, signing in again, reading, archiving, replying, changing an event, inviting a guest, and adding the account while its calendar server was down and the calendars later. No real iCloud or Fastmail account has been tried.

## Not built yet

Categories, and drafts that also appear in Gmail. VoiceOver has not been tried by hand.

Sign-in with Google asks for the permission to change filters (`gmail.settings.basic`) since December 26. An account that signed in before that keeps working, but its rules run in InWatch, only while it is open, until the next sign-in. The window says so.

## The latest stress run

Ten minutes of random use with a Google, a Microsoft and an iCloud-like account, 60,000 messages in each, during and after the first sync: 1,538 actions, 660 ms at most for any of them, no crash. The app used 180 to 300 MB most of the time and 513 MB at its peak, with up to 15 windows open.

A first sync that nobody touches needs 263 MB at most for these 180,000 messages. The peak comes from macOS: when the event editor opens, it takes about 250 MB for graphics and gives it back after about a second. The calendar's grid did the same until it was drawn from plain rectangles.

## First start with the real folder

The installed copy was started three times without an account. It made its encrypted database and its Keychain key, asked nothing, and a newer build opened the same database.

## Not tried yet

Any real account in the app, of any service. Real Google or Microsoft calendars, moving an event while another person changes it, saving a waiting calendar change after the connection returns (the core's tests cover both, the app's screens were not watched), and the Join button in a notification.

## Clicking through the app, December 24

The sidebar of the installed version (f09c500) did not react to clicks, and the open folder was not marked. In a
SwiftUI list, a badge or a label around a tagged row hides the tag. Nothing had found it, because the app's tests
check calculations and wording, and the stress runs opened folders by a command inside the app.

- `clicks` in demo mode now finds controls as a screen reader does and clicks where they are drawn. Before the fix, 32 of
  33 folders failed. After it, all 41 clicks on folders, headings and arrows work, also during a first sync of
  180,000 messages.
- `clicks others` uses the filters, messages, toolbar, drafts, the windows for moving and snoozing, and the calendar.
  Nothing else failed.
- Accounts and folders with folders in them can be closed. What is closed is remembered.

**A crash at every start with an account in the mailbox**, also in f09c500: each account asked for the calendar part
before it was made. Restarting with accounts was not tested when that call was added. There is now a test for it
(`opensAgainWithAccounts`), and data made by f09c500 opened in the new build three times in a row, with its accounts,
mail and draft.

### Writing, search, rules and settings, December 24

`mac/check.sh` starts from mail made by the installed version, opens the new one three times on it with a Google, a Microsoft and an IMAP account, and clicks and types through every screen. It takes about four minutes, and `mac/install.sh` does not install without it. Put back for a moment, the crash on reopening and the freeze below both made it fail.

| Screen | Things tried | Problems at the end |
| --- | --- | --- |
| Sidebar | 41 | 0 |
| Main controls | 43 | 0 |
| Writing and sending | 29 | 0 |
| Search | 16 | 0 |
| Rules | 14 | 0 |
| Settings | 36 | 0 |

It found these, all fixed:

- Typing a new address in To, Cc or Bcc by hand froze the app at the @. AppKit turned the text into a new object at every measurement and took that as a change to measure again. Choosing a suggested person did not do this.
- After Delete Draft the message window stayed open, although the draft was gone.
- The fields for people, subject, search, rules and some others had no name for a screen reader.

What it does not cover: the app stays in the background, so macOS gives the message text no clicks or keys. There the letters are handed to the page directly. Confirmation buttons are pressed as a screen reader does. After a search pop-over, a new window came up behind the main one. This was seen only in the background, and has not been tried with the app in front. Opening at login, the default mail app, the file chooser and the pages of real sign-ins are not clicked.
