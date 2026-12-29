//! Trial of the core on real accounts. Syncing never sends or changes anything. The separate sending
//! check writes a few messages from each account to itself, the calendar saving test adds temporary
//! events and removes them again, and the rules check does the same with rules.
//! Its output holds counts and fingerprints only: no addresses, subjects or message IDs.
#[cfg(target_os = "macos")]
mod calendar_check;
#[cfg(target_os = "macos")]
mod icloud_check;
#[cfg(target_os = "macos")]
mod keychain;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod microsoft_check;
#[cfg(target_os = "macos")]
mod rules_check;
#[cfg(target_os = "macos")]
mod send_check;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    mac::main()
}
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This trial tool stores its keys in the macOS Keychain, so it runs only on a Mac.");
}
