# InWatch for iPhone

The same core as the Mac app (`crates/`), and the same Swift code for everything that is not a screen: `Mail`, `Writing`, `Searching`,
`Planner` and others are read from `mac/Sources/InWatch`, listed in the project under "Shared with the Mac". Where the two differ, those
files say `#if os(macOS)`. A new file that both need has to be added to that group.

- `./build.sh core`, then open `InWatch.xcodeproj`. Or `./build.sh` for the simulator and `./build.sh device` for a phone.
- `./test.sh` taps through the app in the simulator with invented mail, and closes and reopens it with accounts.
- The calendar is laid out as in Outlook for iOS: docs/ui-spec.md, "On the iPhone".
- Sign-in: Google wants a client ID of the type "iOS" for the bundle ID `app.inwatch.ios`, in `~/.config/inwatch/google-ios.txt`.
  Microsoft wants the redirect `msauth.app.inwatch.ios://auth` added to the registration that the Mac app uses, in `microsoft.txt` beside it.

## What a phone changes

- iOS stops the app a few seconds after the person leaves it. `Away` saves, lets a message in its undo time go out, and closes the
  connections. iOS then wakes the app now and then to look for new mail. How often is up to iOS, so new mail is not announced at once.
- A long first download goes on while InWatch is not on screen when the person asks for it (`BGContinuedProcessingTask`, shown by iOS with a
  way to stop it), and while the phone is charging (`BGProcessingTask`). Both can only be tried on a real phone. iOS asks whether to
  go on, or ends it, when nothing new came for about 30 seconds, which Google's pauses can cause. The Sync Log says how long it was. See
  `Downloads`.
- `SyncLog` keeps the last 256 KB of what syncing did, under Accounts and Sync. It leaves the phone only when the person shares it.
- Sign-ins and the key of the database are in the Keychain, for this device only. The mail is not part of a backup.
- The phone keeps the text and attachments of the last 90 days, unless the person chooses otherwise. See docs/old-mail-on-a-phone.md.
- A message to be sent later goes out from the phone. While InWatch is closed, that waits until iOS lets it work, or until it is opened.
- Swiping a row acts on it without opening it, so it is not marked as read.

## Not there yet

Changing how long an event is by dragging (Edit does it).
