# Milestone 5 results: the calendar core

Run on 23 December 2026 on Linux, against fake Google and Microsoft calendar servers. The code is in [`calendar`](../crates/inwatch-core/src/calendar/mod.rs), and the tests are in [`calendar.rs`](../crates/inwatch-core/tests/calendar.rs).

**Status:** the shared core passes CAL-1 to CAL-5 on the fake servers, and reading matched three real accounts without a difference. Since 24 December, [saving to real Google and Microsoft 365 calendars](#saving-to-real-calendars) passes too. The calendar screens belong to the Mac app.

## Calendar requirements

The requirements are described in the [list of what InWatch promises](reliability.md).

| ID | Test | Result |
|---|---|---|
| CAL-1 | 100 events changed or removed elsewhere on each service | All appeared after the next check. The real app checks every 20 seconds. The tests check every 50 ms, so the 60-second limit itself was not timed. |
| CAL-2 | New events refused with 400, 403, 413, 429, 500 and 503 on both services, and a withdrawn Google sign-in | Each event stayed visible and marked, with everything entered. Refusals showed a reason. All were saved once the fault was gone. |
| CAL-3 | Answers and requests lost while creating, changing and removing a meeting. Separately, 80 events while half of all saves go wrong. | Each change reached the service once, with no missing or second event. The second test ran 100 times in a row. |
| CAL-4 | Creating, changing and removing a meeting with guests, once for each choice | InWatch refused to go on without a choice, and every request to Google carried it |
| CAL-5 | Unanswered invitations on both services | They stay on the calendar with their meeting link until answered. Calendars never read mail, so moving the invitation email cannot affect them. |

## Repeating events and clock changes

| Compared | Result |
|---|---|
| 810 rules in several time zones, against python-dateutil | Every time the same |
| Five series over two years, as Google's rules and as times listed by the fake Microsoft server, which works them out in its own way | Every time the same, and each stayed at 1:00 across the clock changes |
| Changing or removing one time, this and later ones, or all, on both services | Right at once, while saving and afterwards |
| 38 rounds of random changes by the person and by others, with one save in five going wrong | Each time, this computer and a fresh copy ended up the same |

A week with more than 700 events, from a calendar of 12,300 entries, took 142 ms to read in a test build.

## Comparison with real calendars

On 2026-12-23, `inwatch-cli check-calendars` read two real Google accounts and one real Microsoft 365 account and compared the copy with what each service shows when it works out every repeating event itself. It covered one year back and two years ahead, in several calendars with many repeating events.

**There were no differences, and every entry could be read.** The comparison covers times, titles, places, guests, answers, free or busy, called off events and meeting links. It uses code of its own, not the code that sync uses. For Microsoft, InWatch's own reading of 13 repeat rules also gave exactly the 39 times that Microsoft listed.

This was one look at one moment. The Microsoft account was small, with about 55 entries. Notes, reminders and staying in step over days were not compared.

## Saving to real calendars

**It passes on both.** On 2026-12-24, `inwatch-cli check-calendar-saving` (version 6564fcb) added temporary events to a real Google and a real Microsoft 365 calendar and went through 21 steps of creating, changing and removing them. After every step, InWatch showed exactly what the service had.

| | Google | Microsoft 365 |
|---|---|---|
| Steps saved and matching | 21 of 21 | 21 of 21 |
| Time until the service had it | 0.3 to 1.1 s | 0.3 to 0.7 s, and 7.6 s for "this and later times" |
| Test events left over | 0 | 0 |

It took four runs. The first three stopped at "this and later times" at Microsoft, and every run removed its events. **They found four mistakes, all fixed:**

- **"This and later times" was never saved at Microsoft** when single times of the series had been changed before. Microsoft returns changed times [only with the properties that were asked for](https://learn.microsoft.com/en-us/graph/api/event-get), and InWatch had asked for their IDs alone.
- **InWatch could not tell which time of its series a moved time was.** Microsoft gives the first start only when asked for it by name, and [its lists of changes take no such wishes](https://learn.microsoft.com/en-us/graph/api/event-delta). InWatch now asks for it separately. Known calendars are listed once more, to correct what is stored.
- **A new place for a whole series also applies to times that were changed on their own.** Both services do this. InWatch showed it only after the next sync, and now shows it at once.
- **If such a time has a place of its own,** Google replaces it and Microsoft keeps it. InWatch now shows each as it is.

The fake servers now behave the same way, and the tests fail without the fixes.

The 7.6 seconds come from InWatch looking again for a time that was already removed. Nothing is wrong with the result, and the change shows on the screen at once.

## How it works

1. A change is written to disk before the screen shows it. It then waits in a queue until the service confirms it.
2. Before changing an event, InWatch reads it again and writes only what the person changed. This also settles a lost answer: if the service already has the change, nothing is left to write.
3. If someone else changed another part of the event, both changes are kept. If they changed the same part, the person chooses.
4. "This and later" first creates the later series and then ends the first one, so nothing can go missing in between.
5. An expired position leads to a complete new listing. What is on this computer stays visible meanwhile.

**Random and repeated runs found four real mistakes, now fixed.** An edit made at the very moment a new event was being saved could get lost, and so could an edit after a lost answer. Times could disappear after a Microsoft series was cut short. A new event that someone else removed right away could stay on the screen for up to a day.

## Stricter fake servers

The fake servers were compared with the published documentation and with reports from other developers, and made stricter. That found two more mistakes, both fixed:

- **Moved and removed times could come back.** Any new repeat rule at Microsoft, even one that only ends a series sooner, [resets every time that was changed or removed on its own](https://learn.microsoft.com/en-us/answers/questions/1193379/deleted-calendar-event-instance-become-active-when). InWatch now reads those times first, writes down that they must return, and restores them after the change. The same happens for the later half of a split series, at both services. Guests of a meeting may get a message for each restored time.
- **"Remove this and later" could do nothing** if the series already ended on that day.
- **A new repeating event at Microsoft could vanish from InWatch** until the next complete listing, up to a day later. It happened when a check for changes listed it before the answer to saving it arrived. The event was always safe at Microsoft.

Rules that are now part of the fake servers:

| Service | Rule | What InWatch does |
| --- | --- | --- |
| Microsoft | One time of a series [cannot move to the day of the time before or after it](https://learn.microsoft.com/en-us/graph/api/event-update) | Says so, and keeps the change until the person corrects or discards it |
| Microsoft | An answer [is refused if the organizer wants none](https://learn.microsoft.com/en-us/answers/questions/1657238/graph-api-organizer-unchecked-request-responses-de) | Notes the answer without sending it |
| Microsoft | The times of a series may not overlap | Shows Microsoft's reason |
| Google | Can [say yes and keep the old repeat rule](https://discuss.google.dev/t/google-calendar-api-sometimes-silently-fails-to-update-recurrence-rules/269516) after a series was split elsewhere | Notices it and says so |
| Google | [Zones, end dates and reminders](https://developers.google.com/workspace/calendar/v3/reference/events) have to follow its reference | Already did |

Moving a whole series to another time still resets its single changes, as Outlook does. After "this and later times", the saving test found every single change in place at both services.

That saving test keeps trying when the connection breaks, for up to 15 minutes while it removes its events. It counts a calendar as clean only after two looks in a row, and says so plainly if events are left or if it could not ask. In a test where 15 of 100 requests and 15 of 100 saves went wrong, it finished every step and left nothing behind.

## What people should know

- **Microsoft always tells guests about changes to a meeting.** Its interface has no way to save quietly, so InWatch does not offer that for Microsoft calendars.
- **Google needs two more permissions** for calendars. Accounts signed in before this have to sign in again. Until then their mail works, and the calendar says what is missing.
- Microsoft lists repeating events only inside a window. InWatch keeps about 13 months back and 26 months ahead, and fetches more when someone goes further.

## Not checked yet

- Changes to meetings with guests were tested only on the fake servers.
- Repeat rules that Microsoft cannot store are refused with a reason. Moving an event to another calendar is not included.

## Run it again

```
cargo test -p inwatch-core --test calendar
SEEDS=7-83 cargo test -p inwatch-core --test calendar random
```

On a Mac, `inwatch-cli check-calendars` repeats the comparison with real calendars. It only reads, and prints only counts. `inwatch-cli check-calendar-saving` repeats the saving test, which adds temporary events and removes them.

To look at invented calendars in the app, run `cargo run -p fake-calendar -- google 8123`.
