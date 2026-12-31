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

An app for other people needs no demo. `INWATCH_NO_DEMO=1 ./mac/build.sh` leaves it out. That app refuses to open when demo mode is asked for, instead of showing real mail. `check.sh` and `demo.sh` cannot use that app, so check an ordinary build of the same code first.

## Use it with Gmail

1. In [Google Cloud](https://console.cloud.google.com), make a project and turn on the **Gmail API** and the **Google Calendar API** in its library.
2. Set up its consent screen. Under Data Access, add what InWatch asks for:
   - `https://www.googleapis.com/auth/gmail.modify`: read, change and send mail
   - `https://www.googleapis.com/auth/gmail.settings.basic`: Gmail's filters, for rules
   - `https://www.googleapis.com/auth/calendar.events`: read and change events
   - `https://www.googleapis.com/auth/calendar.calendarlist.readonly`: see which calendars there are
3. While the project is in testing, add your address as a test user. Google then [ends each sign-in after 7 days](https://developers.google.com/identity/protocols/oauth2#expiration).
4. Make an OAuth client of the type "Desktop app", and download its file. It needs no redirect address.
5. Open InWatch and choose **Add Account**. It asks for that file once and keeps it in the Keychain.
6. Google opens in the browser and asks for permission.

## Use it with Microsoft 365

It works with accounts of an organization, not with personal ones such as Outlook.com.

1. In [Microsoft Entra](https://entra.microsoft.com), make an app registration. Under supported account types, choose accounts in **any** organization (multitenant). InWatch signs in through Microsoft's address for all organizations, which refuses an app for a single one.
2. Under Authentication, add the platform **Mobile and desktop applications** with the redirect `http://localhost`. Microsoft ignores the port, which InWatch chooses each time. It needs no client secret.
3. Under API permissions, add these **delegated** permissions of Microsoft Graph: `openid`, `offline_access`, `User.Read`, `Mail.ReadWrite`, `Mail.Send`, `Calendars.ReadWrite` and `MailboxSettings.ReadWrite`.
4. Open InWatch, choose **Add Account** and enter the "Application (client) ID". An organization may want its administrator to approve the app first. InWatch then offers a link for that.

### Build the registrations into the app

Then nobody has to enter them. Before building, put them into `~/.config/inwatch`, or into the folder that `INWATCH_REGISTRATIONS` names:

- `google.json`: the file from Google Cloud
- `microsoft.txt`: the client ID from Microsoft Entra

**Never commit them.** Google's [terms](https://developers.google.com/terms) forbid its client credentials in open source projects. A CI job can write the two files from its secrets. Anyone who has the finished app can read them in it, as with every desktop app. A registration that was entered in the app is used before a built-in one.

Mail is kept in `~/Library/Application Support/app.inwatch.mac`, encrypted. The key is in the Keychain, for this Mac only. Where the Mac has a Secure Enclave, that locks the key as well, so a copy of the folder and the Keychain cannot be read on another Mac. On a Mac without one, the Keychain alone protects the key.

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
