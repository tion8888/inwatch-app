# InWatch for iPhone

The same core as the Mac app (`crates/`), and the same Swift code for everything that is not a screen: `Mail`, `Writing`, `Searching`,
`Planner` and others are read from `mac/Sources/InWatch`, listed in the project under "Shared with the Mac". Where the two differ, those
files say `#if os(macOS)`. A new file that both need has to be added to that group.

## Build it

You need a Mac with Xcode 26.6 or newer, [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/), which gets the tools for the natural voice. Rust also needs to build for the phone and the simulator:

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
```

- `./build.sh core`, then open `InWatch.xcodeproj`. Or `./build.sh` for the simulator and `./build.sh device` for a phone.
- For a phone, set `INWATCH_TEAM` to the ID of your team at Apple: `INWATCH_TEAM=ABCDE12345 ./build.sh device`. Without it, the app is
  built but not signed, and no phone opens it. In Xcode, choose the team under Signing & Capabilities, but do not commit it.
- A bundle ID belongs to one team, so with another team `app.inwatch.ios` has to become one of your own, in the target's settings. The
  sign-ins below have to use the same one.
- `./test.sh` taps through the app in the simulator with invented mail, and closes and reopens it with accounts. It uses the simulator
  "iPhone 18 Pro". For another, give its name: `./test.sh "iPhone 17 Pro"`. `xcrun simctl list devices available` lists yours.
- The calendar is laid out as in Outlook for iOS: docs/ui-spec.md, "On the iPhone".

## Sign-in

Make the registrations as for the [Mac](../mac/README.md#use-it-with-gmail). The phone differs in this, where `app.inwatch.ios` stands for the bundle ID you use:

- **Google:** a client of the type "iOS" for the bundle ID `app.inwatch.ios`, in the same project. Its ID goes into `~/.config/inwatch/google-ios.txt`.
- **Microsoft:** the redirect `msauth.app.inwatch.ios://auth`, added to the registration that the Mac app uses. The client ID goes into
  `microsoft.txt` beside it.

Never commit them.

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
