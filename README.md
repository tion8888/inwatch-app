<img src="mac/Support/icon.svg" width="96" alt="">

# InWatch

An email and calendar app for Mac and iPhone, with a layout like Outlook's. It is made for large mailboxes, with the goal that syncing never gets stuck and no message is lost or sent twice. When a mail service does not say whether it took a message, InWatch looks for it there. If that does not settle it, the message is marked as uncertain and you decide, because sending it again by itself could send it twice.

It works with Google and Microsoft 365. Other IMAP, SMTP and CalDAV services, such as iCloud and Fastmail, pass the tests with real server programs, but no real iCloud or Fastmail account has been tried yet.

<p>
<img src="ios/pictures/inbox.jpg" width="19%" alt="All inboxes on the iPhone">
<img src="ios/pictures/message.jpg" width="19%" alt="A conversation">
<img src="ios/pictures/aloud.jpg" width="19%" alt="Reading a message aloud, with the spoken word marked">
<img src="ios/pictures/three-days.jpg" width="19%" alt="Three days of the calendar">
<img src="ios/pictures/times.jpg" width="19%" alt="Choosing free times to offer in a message">
</p>

*All mail in the pictures is made up.*

**This is an early version.** There is no download yet. You have to build it, and you need your own registration at Google or Microsoft to sign in to those.

## What it does

- One inbox for all accounts, which always shows the address a message was sent to
- Conversations, rules, snooze, send later, undo send, signatures and aliases
- One calendar for all accounts, with up to three time zones, invitations and meeting links
- Free times from your calendar, offered inside a message
- Search in all mail and in attachments, which says what it cannot search yet
- Every message read aloud by a natural voice on the device
- Three themes: Light, Dark and Winamp 98 Tribute

Mail goes only between your device and your mail service, and is kept in an encrypted database. There is no InWatch server and no tracking, and no AI that writes or sorts your mail.

## Try it without an account

On a Mac with macOS 26 or newer, [Rust](https://rustup.rs) and Xcode 26.6 or newer:

```bash
./mac/demo.sh
```

This builds the app and opens it with made-up mail from small servers on your own computer.

## Use it with your mail

- **iCloud, Fastmail and others:** build the app with `./mac/build.sh`, add the account, and use an app password from your service.
- **Google and Microsoft 365:** make your own registration there first. The Mac guide says how, for [Google](mac/README.md#use-it-with-gmail) and [Microsoft](mac/README.md#use-it-with-microsoft-365). InWatch cannot bring one, because Google's terms forbid that for open source projects.
- **iPhone:** see the [iPhone guide](ios/README.md).

## Where things are

| Folder | What is in it |
|---|---|
| [`crates/inwatch-core`](crates/inwatch-core/src) | Everything that decides whether mail is right: syncing, sending, storage, search, rules and calendars. In Rust, and not tied to Apple. |
| [`crates/inwatch-bridge`](crates/inwatch-bridge/src) | The connection between the core and the apps |
| [`crates/inwatch-cli`](crates/inwatch-cli/src) | Compares a real account with InWatch's copy of it |
| [`crates/fake-gmail`](crates/fake-gmail/src), [`crates/fake-calendar`](crates/fake-calendar/src) | Mail and calendar servers for tests, which can also fail on purpose |
| [`mac`](mac/README.md), [`ios`](ios/README.md) | The apps, in Swift |
| [`apple`](docs/read-aloud.md) | Reading aloud |
| [`docs`](docs) | The plan, the design of the screens, and what each step was measured to do. Commits named there are from before the code was published. |
| [`experiments`](experiments/m0) | The first trials, kept for the record |

[What InWatch promises](docs/reliability.md) lists the failures it is built to avoid, and how each is tested.

## Help out

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems [privately](SECURITY.md), please.

## License

InWatch is under the [Apache License 2.0](LICENSE). What it contains by others is listed in [NOTICE](NOTICE).

InWatch is not connected with or endorsed by Microsoft, Google, Apple, Fastmail or the owners of Winamp. Their names belong to them and are used here only to say what InWatch works with or looks like.
