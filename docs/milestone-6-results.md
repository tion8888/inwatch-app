# Milestone 6 results

Run on 23 December 2026 on Linux, against the fake Gmail and Microsoft servers on the same computer. This is the shared Rust part: search, filters, rules, snooze and flags. The Mac app's screens for them are separate work.

**Status:** built, and passes every test on both fake servers. Nothing has been tried on a real account. See [the list below](#to-check-with-a-real-account).

## Search

The code is in [`search.rs`](../crates/inwatch-core/src/search.rs) and [`files.rs`](../crates/inwatch-core/src/files.rs).

At 300,000 generated messages, every answer matched a known answer set:

| Measure | Target | Result |
|---|---|---|
| First results | under 200 ms, 95% of the time | 15 ms or less. The slowest first search took 48 ms. |
| Preparing a message for search | none set | 1.1 ms |
| Database | none set | 605 MB of mail, 1,593 MB with the indexes |

- **Finds** whole words, beginnings, and parts of words from three letters, in the subject, text, people, attachment names and attachment contents.
- **Reads** PDF, Word, Excel, PowerPoint, text and web page attachments. Scanned pages are pictures, so their text is not found.
- **Every hit is checked** against the real text before it is shown, so an index can never cause a wrong result.
- **Spam, trash and drafts** are left out unless that folder is searched.
- **Attachments come last.** They are downloaded in the background only for this, after all messages of that account have their text. This uses bandwidth, but the files themselves are not kept.
- **A damaged file cannot hold up the rest.** Reading has a time limit. A file that ends the program gets one more try and is then left alone.
- **What is missing is said:** the app can show how much is not searchable yet, and ask Google or Microsoft to search the rest.

## Rules

The deciding part, [`rules.rs`](../crates/inwatch-core/src/rules.rs), uses no network and no database, so that it can later be proven correct.

- **A rule runs at Google or Microsoft whenever they can express it.** Otherwise it runs in InWatch, and says so. It also runs in InWatch until the service confirms it.
- **InWatch acts once per message**, only on mail that arrived in the inbox after the rule was made. It never repeats something you have undone.
- **At Microsoft, InWatch asks before the first rule goes there.** This also holds for rules made before an update.
- **Rules made elsewhere appear too.** Those with parts that InWatch does not know can be deleted but not edited.
- **A lost answer never makes a second copy** of a rule.

| | Gmail | Microsoft |
|---|---|---|
| Names, turning off, "stop here" | InWatch keeps these. A rule that is off is removed at Gmail. | Yes |
| Flag a message | Yes | Runs in InWatch |
| Labels or folders | One of your own labels per rule | Moves to a folder |
| Matching words | Whole words | Any part of a word |

## Snooze and flags

- **Snoozing** takes a message out of the inbox. At the chosen time it returns to the top, unread. Moving it back earlier ends the snooze.
- **Snoozes survive** restarts, a rebuilt database, and a computer that was asleep at the time.
- **They are kept on this computer only**, as already decided. While InWatch is not running, nothing comes back.
- **Flags** are stars at Gmail and flags at Microsoft, and search can filter by them.

## Bugs the tests found

- **Attachments were downloaded for search while messages still lacked their text.** They now wait.
- **Bulk mail with the same second in its date** could make search slow. The index now spreads it out, and results still use the exact date.
- **A missing permission for rules looked like an expired sign-in.** It is now shown as a problem with rules only, and mail goes on.
- **Gmail refuses a second filter that is the same.** InWatch now takes back the existing one.

Two older Microsoft tests, about the first sync, also failed on the code from before this work when the computer was busy. One checked for new mail 20 times a second and could use up Microsoft's request limit by itself. It now checks once a second. The other now has 40 seconds instead of 20.

## To check with a real account

Creating or changing rules on a real account needs the owner's approval first. The trial tool then does it with rules that fit only its own test messages, and removes both again. The same steps pass on the fake servers.

```
inwatch-cli login-rules
inwatch-cli check-rules
```

The first try with a real Microsoft account found that **InWatch did not recognize Microsoft's permission for rules**, because Microsoft names it in full. Every rule there ran in InWatch. The fake server now does the same as Microsoft.

After that fix, all 12 checks passed on a real Microsoft account (December 26, 2026): rules were made, changed and read back correctly, each did the right thing with its test message, and InWatch removed them again. That mailbox had no other rules, so it says nothing about the warning below. All 12 also passed on a real Gmail account (December 28, 2026), and its own filter was left as it was. Its filters with `OR` and with several words in quotes did what they should.

**A warning about Microsoft:** Outlook for Windows keeps a copy of its rules in the mailbox. Microsoft [says](https://learn.microsoft.com/en-us/powershell/module/exchangepowershell/new-inboxrule) that changing rules with its other tools removes those that are switched off there or act on sent mail. Whether that also happens through Graph, which InWatch uses, is not documented. So InWatch asks before it changes anything there for the first time, once for each account and device, and says this. Until the answer is yes, rules run in InWatch only, and rules made elsewhere are shown but cannot be changed.

1. **Google asks for one more permission at the next sign-in** (`gmail.settings.basic`). Until then, rules run in InWatch. A test user can give it although the app registration does not list it. It must be listed before the app leaves Testing.
2. Microsoft's own search, for mail that is not on this computer yet
3. How long real attachments take, and how many cannot be read

## Not included

- Screens in the Mac app
- Text in scanned pages and pictures
- Rules that forward, reply or erase for good
