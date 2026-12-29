# InWatch for Mac

The Mac app, written in Swift on top of the Rust core. It runs on macOS 26 and newer. Building it needs Rust and Xcode 26.6 or newer.

```bash
./mac/build.sh        # builds mac/build/InWatch.app
./mac/build.sh test   # runs the app's own tests
./mac/check.sh        # opens the built app again and again and clicks through every screen, on made-up mail
./mac/install.sh      # builds it, runs that check and puts a copy into ~/Applications, for real accounts
```

Set `INWATCH_SIGN` to the name of a signing identity. Without it, the first Apple Development identity is used.

## Try it without an account

Demo mode uses a fake mail server and made-up mail. It touches no Keychain and no real account.

```bash
./mac/demo.sh
```

It takes two numbers: how many messages each account has, and how many seconds pass between new ones. Quit the app to end it.

An app for other people needs no demo. `INWATCH_NO_DEMO=1 ./mac/build.sh` leaves it out. `check.sh` cannot use that app, so check an ordinary build of the same code first.

## Use it with Gmail

1. In Google Cloud, make an OAuth client of the type "Desktop app", and download its file.
2. Open InWatch and choose **Add Account**. It asks for that file once and keeps it in the Keychain.
3. Google opens in the browser and asks for permission.

For Microsoft 365, it asks for the "Application (client) ID" of an app registration in Microsoft Entra instead.

### Build the registrations into the app

Then nobody has to enter them. Before building, put them into `~/.config/inwatch`, or into the folder that `INWATCH_REGISTRATIONS` names:

- `google.json`: the file from Google Cloud
- `microsoft.txt`: the client ID from Microsoft Entra

**Never commit them.** Google's [terms](https://developers.google.com/terms) forbid its client credentials in open source projects. A CI job can write the two files from its secrets. Anyone who has the finished app can read them in it, as with every desktop app. A registration that was entered in the app is used before a built-in one.

Mail is kept in `~/Library/Application Support/app.inwatch.mac`, encrypted. The key is locked by the Mac's Secure Enclave, so a copy of the folder cannot be read on another Mac.

## Where things are

| File | What it does |
|---|---|
| `Mail.swift` | The app's state. Everything on screen reads from here. |
| `MainWindow.swift`, `MessageTable.swift`, `Reading.swift` | Folders, message list and reading |
| `Writing.swift`, `Composer.swift`, `Outbox.swift` | Writing, sending and what happened to each message |
| `WebView.swift`, `Pages.swift` | Shows mail with its scripts off, and remote pictures blocked until asked for |
| `Theme.swift` | The colors and shapes of each theme, for both apps |
| `Shades.swift` | Gives messages light or dark colors like the window, and keeps their text readable |
| `Vault.swift`, `Keys.swift` | Encryption key and sign-ins |
| `Notifier.swift`, `FindBar.swift`, `Settings.swift`, `Accounts.swift` | What their names say |
| `Searching.swift`, `Snoozing.swift`, `Rules.swift` | Search with its filters, choosing when a message comes back, and writing and listing rules |
| `Removing.swift` | Removing an account: what would be lost, saving a copy of it, and the removal |
| `Printing.swift`, `Formatting.swift`, `ZonePicker.swift` | Printing a conversation, formatted text and signatures, and finding a time zone |
| `Planner.swift`, `CalendarScreen.swift`, `EventEditor.swift` | The calendar: what it shows and changes, its views, and writing an event |
| `DemoControl.swift` | Lets a script press keys and click in demo mode. It does nothing otherwise. |

The app talks to the core only through [`inwatch-bridge`](../crates/inwatch-bridge/src/lib.rs). `build.sh` generates the Swift side of it.
