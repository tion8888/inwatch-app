# InWatch Mac interface

Status: **first version, 23 December 2026.** It describes the screens designed for v1. The first ten were reviewed with "all looks good so far". Adding an account, First sync and Settings were added afterwards and have not been reviewed yet. It covers Milestone 3 (mail) and Milestone 5 (calendar), and the screens that later milestones fill in.

It builds on the [requirements](requirements.md), the [list of what InWatch promises](reliability.md) (IDs such as SEND-4) and the [implementation plan](implementation-plan.md). Where they disagree, the requirements win.

## Principles

1. **Say what is true.** Show when something last worked, what is waiting and why. Never show "Connected" alone (SYNC-8).
2. **Color means one of two things:** which account, or something that needs the person. Buttons, selection and icons stay neutral.
3. **Color is never the only sign.** The account's address or name, or a warning icon with words, is always beside it.
4. **The receiving address is always written out**, never "You".
5. **Nothing waits for the network.** Every screen reads from the local database. A slow server changes a status line, not the screen.
6. **Undo instead of asking.** Ask first only when other people are affected or the step cannot be undone.

## Window

| Part | Width | Contents |
|---|---|---|
| Sidebar | 236 pt | Mail/Calendar switch, New button, folders or calendars, status |
| List | 388 pt | Search, title, Focused and Other, messages |
| Reading pane | The rest | Actions, conversation, reply |

- The switch at the top of the sidebar moves between Mail and Calendar. There is no separate strip of icons.
- The calendar replaces the list and reading pane with the grid and a 292 pt details pane.
- The sidebar's middle part scrolls. The switch, New button and status stay in place.
- Pane widths can be dragged and are remembered.
- Widths are the design's starting values. Use the system's own sidebar, toolbar and split view, and do not fix control heights.
- The window must stay usable at 1,080 × 560 pt. A reply box is never cut off: the reading pane scrolls to it.

## Colors

| Role | Light | Dark | Winamp 98 Tribute |
|---|---|---|---|
| Reading pane | `#F6F5F2` | `#101010` | `#1D222E` |
| List | `#EFEEEA` | `#151514` | `#161B26` |
| Sidebar | `#E8E7E2` | `#1B1B1A` | `#242A3A` |
| Lines | `#D9D7D1` | `#2A2A29` | `#3C455C` |
| Text: main, second, third | `#21211F` `#4D4D49` `#5C5C56` | `#F2F2F0` `#B9B9B5` `#9C9C97` | `#E7EAF3` `#B0B8CA` `#A3ACBE` |
| Selection | `#DEDCD6` | `#2B2B2A` | `#333B50` |
| Main button: fill, text | `#21211F` `#FFFFFF` | `#F2F2F0` `#101010` | `#C5CCDD` `#1A1F2B` |
| Needs you: fill, text | `#FFEBC4` `#744600` | `#3B2D11` `#F5C872` | `#453205` `#FFC233` |
| Violet account: fill, text, dot | `#E9E3FA` `#4A3298` `#7C5FD3` | `#372E60` `#D3C8FF` `#A48BF0` | As in Dark |
| Blue account: fill, text, dot | `#D5E7FC` `#0E4A8C` `#2379D6` | `#1C3C62` `#BBDAFF` `#5BA4F5` | As in Dark |
| Green account: fill, text, dot | `#CDEBE2` `#0A5646` `#16917A` | `#15423A` `#A9E9D8` `#3CC0A2` | As in Dark |

Text contrast must be at least 4.5 to 1 in every theme, on every background it appears on, including selection. The account colors above are the first three. More are needed for more accounts, and amber is never one of them. An alias uses its account's color.

**Themes.** There are three, the same as on fabrikant.ai: Light, Dark and Winamp 98 Tribute. The person chooses one, and the windows then stay so, whatever the Mac or the iPhone is set to. Before the first choice, InWatch takes Light or Dark, whichever the device is at that moment, and keeps it. `Theme.swift` has the colors.

- Light and Dark are the warm paper and warm black of the site, with subjects in a serif font.
- Winamp 98 Tribute is blue steel with silver buttons that have edges, ▶ for unread, and green displays for the subject and the state of the mail. The bars in a display move only while a message is read aloud.
- The rules on this page hold in every theme. Account colors and amber mean the same everywhere, so buttons stay neutral. Green letters are only ever inside a display, and turn amber there when something needs the person.
- `ThemeTests` checks the contrast of every theme, and that sample messages can be read in it. An account's dot needs 3 to 1, or 2.8 to 1 on a chosen row, because the address is always beside it.
- The Winamp theme is drawn in code. It contains no original skin, logo or artwork, and InWatch has nothing to do with Winamp or its owner. All fonts belong to the system.

**Messages follow the window.** Mail is written for white paper, so `Shades.swift` gives each message, answer and event note new colors in a dark window:

- White areas get the color of the reading pane, in Light too. White cards on a colored background stay white there.
- In a dark window, other light areas become dark, and dark text becomes light. Dark areas and small colored ones, such as buttons, stay.
- In both modes, a text with less than 4.5 to 1 against what is behind it gets lighter or darker until it has that much. White words on a bright button stay white, and the button gets deeper.
- A picture keeps its colors. Behind it stands the color it was drawn for, so a black logo with clear parts can be seen.
- Words on top of a picture keep the colors that the sender chose, with a soft edge around them, because nobody knows what the picture shows there.
- What is sent, copied or printed has the original colors.
- Text that the sender hid stays hidden.

**Type:** the system font. Message text is 14.5 pt, controls and lists 13 pt, second-level details 12 pt, and nothing is below 11 pt.

## Mail

### Sidebar
- **All accounts:** All Inboxes, Flagged, Snoozed, Drafts, Sent, Outbox, All Mail. Sent holds the sent mail of every account. Then each account with its own folders.
- Unread counts come from one source, and All Inboxes equals the sum of the accounts (SYNC-7). A folder that is still syncing is marked as partial.
- The Outbox count is amber when a message needs the person, and counts only those messages.
- **Status, at the bottom:** one line for receiving and one for sending (SEND-6). It opens Accounts and sync.

### List
- Each row has the sender, time, subject, one line of preview and the receiving address with its account dot. Unread rows have a dot and bold text. Attachment and flag icons sit beside the time.
- Compact view leaves out the preview.
- **Focused** is the provider's own result: Focused Inbox for Microsoft, Primary for Gmail. **Other** holds the rest, with the provider's category on the row. InWatch does no sorting of its own.
- A message InWatch could not download appears as a placeholder that says so (SYNC-3).

### Reading pane
- **Mark as Unread** is a button with its name on it. On the Mac the message stays open and unread until the person comes back to it, and the button takes it back. On the iPhone it says “Unread” and returns to the list.
- Actions: Reply, Reply all, Forward, Archive, Delete, Snooze, Flag, Move, Categories, New rule from this message, and Open in Gmail or Outlook web.
- Earlier messages in a conversation are single lines that open when clicked. The newest is open.
- The reply bar names the address the reply will come from, which is the one that received the message.
- **Invitations** show the time in the person's zones, the meeting link, Accept, Tentative and Decline, and that day across all calendars with any conflicts.
- **Proposed new times** show the original time, the proposed time and what came of it, above the message. Neither Google nor Microsoft reports whether a proposal was accepted, so InWatch reads it from the calendar: accepted when the meeting is at the proposed time, not accepted when the time passed and it had not moved. Without the meeting on a calendar, it says that the status is unknown.

### Read aloud
- A speaker button beside the date of every open message. While a message is read, a bar above the conversation has back 10 seconds, play or pause, skip 10 seconds, the position, speed from 0.5× to 3×, voice, and close.
- The spoken word is marked, and its sentence more lightly. The page scrolls along unless the person has scrolled away.
- See [Reading messages aloud](read-aloud.md).

### Undo
- Archive, delete, move and snooze act at once. A bar at the bottom of the list offers Undo for 8 seconds. It never covers the reply box.
- After Send, the bar counts down 10 seconds with Undo. Undo reopens the reply with its text. The message then shows as sent only once it is found in the Sent folder.

## Writing

- **From is the first row,** filled with the account's color and showing the full address. New mail uses the default address and says so.
- Changing From changes the signature to that address's signature, without touching the text already written.
- Attachments sit under the subject, so they are visible without scrolling.
- Drafts save on this Mac as the person types, and the window says so.
- **Send later** offers this afternoon, tomorrow morning, Monday morning, or a chosen time, and names the time zone. Times that have passed are not offered. It says that InWatch must be open then, and that a missed message goes out at the next start.

### Offering times

*Not reviewed yet.* **Availability**, beside Attach, opens the week over the message.

- Drag on the calendar to offer a time, in steps of 15 minutes. A click offers half an hour. Drag an edge to change a time, or its middle to move it. Click it again to remove it. The plus button adds one without a mouse.
- Times that touch become one. The past cannot be offered.
- Events of all shown calendars are visible. An offered time that overlaps one is allowed, with a warning that names the event and its account.
- The message gets only the chosen times, never what other events are called. They are ordinary text, listed by day, and name their time zone. A second zone can be added in brackets, with the weekday where it differs.
- Opening it again changes the times already in the message. If the person has edited that text, it is left alone and new times are added separately.
- When events may be missing or out of date, it says so, because a busy time must not look free.
- Offered times stay in black or white, because colors mean accounts.

## Outbox

Every message that is not confirmed as sent is listed here. Each shows its state, the reason, a timed history and the next step.

| Core state | Label | Main action | Other actions |
|---|---|---|---|
| Queued, in undo period | Sending | Undo send | Send now |
| Queued, for later | The planned time | Change time | Send now |
| Queued or submitting, with a sending problem | Not sent | Fix the problem, such as Sign in and send | Take back |
| Queued or submitting for over 30 seconds | Waiting | Take back | None |
| Submitting, being taken back | Checking | None, until the server shows it was not sent | None |
| Failed | Not sent | Correct and send | None |
| Uncertain | Unclear | Check Sent again | Send again anyway, Mark as sent |
| Accepted | Sent, checking | None | None |

- Every unsent message can also be opened, moved to Drafts, copied or deleted, offline too (SEND-7). While a message might already be on its way, moving and deleting first show "Checking".
- An unclear message is never sent again unless the person chooses it (SEND-3).
- The reason uses the core's own notice text, so the screen and the log agree.

## Calendar

- Opens on the work week. Day, Work week, Week and Month are in the toolbar.
- **All accounts share one grid.** Checkboxes in the sidebar hide a calendar without affecting sync.
- **Time zones:** up to three columns, with the main zone nearest the grid. Choosing another zone as the main one moves days and event times to it. "Follow this Mac when I travel" is on by default. When an hour falls on the next day in another zone, its column says so.
- **Conflicts** sit side by side at their real times. The details pane names the other event, its account and its time.
- **The same meeting in two accounts** shows twice, side by side. See Open points.

| Event | Look |
|---|---|
| Accepted | Filled with the account color |
| Not answered yet | Dashed outline in the account color. Also listed under "Waiting for your reply" (CAL-5). |
| Not saved to the server | Dashed amber outline, with "Not saved to Google" or "Not saved to Microsoft" (CAL-2) |

- **Details** show the event in every visible zone, a Join button, the answer, Edit, and Open in Google Calendar or Outlook web.
- **An event that failed to save** says it is only on this Mac, gives the reason, and offers Try now. Nothing the person entered is lost.
- **Changing a meeting with guests** always asks first (CAL-4). On a Google calendar the choices are Save and send update, Save without telling them, or Keep editing. On a Microsoft calendar they are only Save and send update or Keep editing, with a line saying why: [Microsoft tells guests about changes](https://learn.microsoft.com/en-us/answers/questions/827143/update-calendar-event-without-sending-notification) and has no quiet option. The core marks such calendars with `always_tells`. The wording is "accepted by" the provider, never "delivered".

### On the iPhone

The days lie as in Outlook for iOS (decided 26 December 2026). Colors, icons and type are InWatch's own.

- **Held upright:** Agenda, Day, 3-Day and Month, chosen with the View button. **Held sideways:** also Week and Work Week. Each way of holding the phone keeps its own view, so turning it shows the week and turning it back shows what was there. An open event stays open.
- Agenda, Day and 3-Day have the week of the chosen day at the top. Pulled down, it becomes five weeks that scroll. The chosen day is filled, and today is tinted.
- **Day, 3-Day, Week, Work Week:** swipe sideways for other days. Events have a strong edge in the color of their account. Days that are over are shaded, and a line shows the time it is now. What lasts all day is above the hours, across its days, two lines high upright and one sideways, with an arrow for the rest.
- Tap a free time to start an event there. Hold an event to move it to another time or day.
- **Month** fills the screen, with the names of events in each day and "+2" for what does not fit. Swipe for the next month. A tap opens the day.
- **Agenda** lists every day, with the time and length of each event, who is there, and where.
- On a weekend, Work Week shows the week to come. Every other view shows today.

Where this comes from:

- **Upright:** [Microsoft's support pages](https://support.microsoft.com/en-us/outlook/outlook-for-ios-and-android-quick-start) and screenshots of the app from February 2026.
- **Sideways:** Microsoft says that turning the phone offers [seven days](https://support.microsoft.com/en-us/outlook/outlook-for-ios-and-android-quick-start) and [the work week](https://mc.merill.net/message/MC1272552). The look follows [a screenshot of an iPhone held sideways from 2019](https://oneminuteofficemagic.com/2019/06/06/seeing-a-weekly-calendar-view-in-the-outlook-mobile-app/) (the names of the days in one line without the strip, today filled, what lasts all day across its days) and Microsoft's own picture of Work Week on an iPad from April 2026 (the menu, dashed half hours). No newer picture of a phone held sideways was found.
- **InWatch's own choice:** Month held sideways, a tap on a day of the month opening that day, months being swiped sideways, and Today and New Event moving to the top when the phone is sideways. Outlook also lets people choose the days of the work week. Here they are Monday to Friday.

## Search

- Searches all accounts, newest first. Quotation marks mean an exact phrase.
- Filters: account, from, to, date, has attachment, folder. Active filters are filled and can be removed.
- Matches are highlighted. A match inside an attachment names the file and, where known, the page.
- When something is not indexed yet, a notice says which account, what is missing and up to which date, and offers to search at the provider.

## Accounts and sync

- For each account: receiving, sending and calendar, each with its last success or its problem and one button that fixes it.
- Older mail shows a count, a progress bar and an estimate, and says that new mail is not waiting for it.
- Messages set aside are listed with the reason, Try now, and a link to the provider.

## Adding an account

*Not reviewed yet.* One small window, one question at a time.

1. **Choose:** Google, Microsoft 365, or another provider (iCloud, Fastmail, any standard server).
2. **Sign in:** Google and Microsoft open in the default browser. InWatch lists what it asks for, and offers to open the page again or copy its link. Other providers ask for the address and password here, with server settings on request.
3. **Name and color:** both are filled in and can be changed. One checkbox makes this the address for new messages. It is ticked for the first account and unticked for later ones.

| What can go wrong | What the window says and offers |
|---|---|
| The person unticks a permission at Google | Which parts are allowed and which are not, what that means, **Ask Google again**, or continue without it |
| The Microsoft organization has not approved InWatch | A link for the administrator to approve it once for everyone, and **Try signing in again**. Microsoft may stop on its own page without telling InWatch, so the sign-in step also has "Microsoft says I need approval". |
| iCloud | It needs an [app-specific password](https://support.apple.com/en-us/102654), so the window says so and links to Apple Account |
| The browser is closed or the sign-in expires | The step stays open with **Open the page again** |

An approval by the administrator is not reported to InWatch, so never show "waiting for approval" as if it were being checked.

## First sync

*Not reviewed yet.* Mail opens at once and works while older mail arrives.

- The reading pane says "You can use InWatch now", with two bars: senders and subjects, then full messages. Each has a count and an estimate from the measured speed.
- The panel gives way when a message is opened, and returns when nothing is selected, until the first sync is done.
- The list ends with the date it reaches back to so far.
- Counts that are not complete yet have a plus sign, such as "6+". VoiceOver reads "at least 6".
- With a second account, new mail from both appears as usual. Only the account still filling in shows progress.

## Settings

*Not reviewed yet.* One window: general pages first, then one page for each account. Changes apply at once, without a Save button.

| Page | Settings |
|---|---|
| General | Default mail app, open at login, theme, Dock count. The iPhone has the theme under Accounts and Sync. |
| Writing | Address for new messages, undo-send time (off, 5, 10, 20 or 30 seconds, 10 to start with), what the Reply button does, warning about a missing attachment |
| Notifications | For each account: focused mail, all mail or none. Meeting reminders. Whether message text is shown. |
| Calendar | Calendar for new events, up to three time zones, follow this Mac when traveling, working hours, first day of the week |
| Each account | Name, color, a signature for each address and whether replies get it, sync status, remove account |

- A message that could not be sent always shows a notification, whatever the account's setting.
- Removing an account asks first. It deletes the account's mail from this Mac, not from the provider. If unsent messages, drafts or calendar changes exist only on this Mac, it lists them and offers to keep a copy.

## Rules

- "New rule" on a message opens the window already filled in from that message.
- It says where the rule runs: at the provider, or in InWatch only while it is open.
- Before the first rule goes to Microsoft, it asks, because some Outlook for Windows rules may be lost. "Only in InWatch" is always possible, and the list of rules offers it again.
- It shows how many existing messages match, and they can be viewed before the rule is applied to them.

## Keyboard

These follow [Outlook for Mac](https://support.microsoft.com/en-us/accessibility/outlook/mac/keyboard-shortcuts-in-outlook-for-mac).

| Action | Keys |
|---|---|
| Mail, Calendar | ⌘1, ⌘2 |
| New message or event | ⌘N |
| Send | ⌘Return |
| Reply, Reply all, Forward | ⌘R, ⇧⌘R, ⌘J |
| Archive | ⌃E |
| Delete | Delete |
| Snooze | ⌃S |
| Move to folder | ⇧⌘M |
| Mark read, unread | ⌘T, ⇧⌘T |
| Next, previous message | ⌃], ⌃[ |
| Search | ⌥⌘F |
| Find in message | ⌘F |
| Send and receive now | ⌃⌘K |
| Undo | ⌘Z |
| Read aloud, or stop | ⌥⌘R |
| Reading: back 10 seconds, pause, skip 10 seconds | ⌥⌘J, ⌥⌘K, ⌥⌘L |
| Calendar: today | ⌘T |
| Calendar: next, previous | ⌥⌘→, ⌥⌘← |
| Calendar: day, work week, week, month | ⌥⌘1, ⌥⌘2, ⌥⌘3, ⌥⌘4 |
| Print | ⌘P |

Outlook lists no shortcut for snooze or for switching calendar views. InWatch has its own for both. Help lists every shortcut.

## Accessibility

- Everything works from the keyboard, with a visible focus ring.
- VoiceOver reads a message row as sender, subject, time, receiving address, then unread, flagged or attachment.
- Progress and undo messages are announced without moving focus.
- With Reduce Motion on, nothing slides.

## Checks

| ID | Check |
|---|---|
| UI-1 | The window works at 1,080 × 560 pt, and an open reply box can be reached and sent |
| UI-2 | Every text and background pair has contrast of at least 4.5 to 1, light and dark |
| UI-3 | Every message row and open message shows its receiving address, including mail to an alias |
| UI-4 | Each core sending state shows the label and actions in the Outbox table |
| UI-5 | Undo after archive, delete, move, snooze and send restores the earlier state exactly |
| UI-6 | With the network off, every screen opens and says what is out of date |
| UI-7 | Every action in the Keyboard table works, and every screen can be used without a mouse |
| UI-8 | The performance targets in the implementation plan hold in the finished screens |
| UI-9 | Each failure in the Adding an account table can be caused on purpose, and the window shows that row's message and way out |
| UI-10 | During a first sync, new mail, opening an old message, writing and sending all work |

## Open points

- **Duplicate meetings.** The requirement is to do what Outlook does. Showing both copies is an assumption that still has to be compared with Outlook for Mac.
- **Not designed yet:** calendar Day, Week and Month views, formatted signatures with images, printing, choosing when a snoozed message comes back, the list of rules in Settings, what a notification looks like, and the menu bar. They are built, and wait for a review.
- **Shortcuts for snooze and the calendar views** are InWatch's own choice and have not been reviewed.
