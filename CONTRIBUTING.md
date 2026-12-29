# Contributing to InWatch

Bug reports, ideas and changes are welcome. For anything large, open an issue first, so that we can agree on it before you spend time.

## Reporting a bug

Say what you did, what you expected and what happened, with the version of macOS or iOS and the kind of account. **Leave out real mail, addresses, passwords and sign-in tokens**, also in pictures. If you can, show the problem in demo mode (`./mac/demo.sh`), where all mail is made up.

## Building and testing

The core and its tests run on macOS, Linux and Windows. They use fake servers and need no account:

```bash
cargo test --release
```

The apps need a Mac. See the guides for [Mac](mac/README.md) and [iPhone](ios/README.md).

| You changed | Run |
|---|---|
| `crates` | `cargo test --release` |
| Sending or syncing | also `cargo test --release -p inwatch-core --test send -- --ignored` |
| `mac` | `./mac/build.sh test`, then `./mac/build.sh` and `./mac/check.sh`. The last one takes over the screen for about 4 minutes. |
| `ios` | `./ios/test.sh` |
| IMAP or CalDAV | also [`scripts/real-servers.sh`](scripts/real-servers.sh), on Linux |
| `Cargo.lock` or the version of FluidAudio | `./scripts/licenses.sh`, which updates the notices in the apps |

## Rules of the code

- **What decides whether mail is right belongs in the core**, with a test that makes the server or the app fail at the wrong moment.
- **The apps read only from the local database.** The network never holds up reading, writing or sending.
- **A migration of the database is never changed once it is merged.** Add a new one at the end of the list in `store.rs`.
- **The Mac app must run on macOS 26, and the iPhone app on iOS 26.**
- **Never commit** a Google or Microsoft registration, a signing team, or anything from a real mailbox. Use addresses such as `me@example.com`.
- **A new library** needs a license that fits Apache 2.0. The GPL does not. FluidAudio also offers data for a voice called LuxTTS that comes from a GPL program: keep that out of the apps.

## License of your changes

What you contribute is under the [Apache License 2.0](LICENSE), like the rest of InWatch.
