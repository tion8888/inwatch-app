//! Secrets in the Mac's Keychain. This tool never makes macOS ask for permission: it either has
//! access or stops with an explanation. macOS recognizes a program by its signature, and an unsigned
//! one counts as a new program after every build. So only a copy built with `scripts/build-cli.sh` may
//! use the Keychain.
use crate::mac::Res;
use security_framework::{
    base::Error,
    os::macos::{
        code_signing::{Flags, SecCode, SecRequirement},
        keychain::{KeychainUserInteractionLock, SecKeychain},
    },
    passwords::{get_generic_password, set_generic_password},
};

/// Where secrets are looked for, in this order. Items of the second belong to whichever copy saved them.
/// Where that was an unsigned one, nobody else can read or replace them, so new ones go to the first.
const SERVICES: [&str; 2] = ["InWatch command line", "InWatch"];
const NOT_FOUND: i32 = -25300;

/// No questions from macOS for as long as the result lives.
pub fn quiet() -> Res<KeychainUserInteractionLock> {
    Ok(SecKeychain::disable_user_interaction()?)
}
fn signed() -> Res<()> {
    let ours: SecRequirement = "identifier \"app.inwatch.cli\" and anchor apple generic".parse()?;
    let r = SecCode::for_self(Flags::NONE).and_then(|c| c.check_validity(Flags::NONE, &ours));
    r.map_err(|_| "this copy of inwatch-cli is not signed, so it does not use the Keychain. Build it with scripts/build-cli.sh.".into())
}
/// The names of sign-ins contain an address, which is not printed.
fn kind(name: &str) -> &str {
    name.split(':').next().unwrap_or_default()
}

/// `None` if nothing is saved under this name.
pub fn find(name: &str) -> Res<Option<Vec<u8>>> {
    signed()?;
    find_in(SERVICES, name)
}
fn find_in(services: [&str; 2], name: &str) -> Res<Option<Vec<u8>>> {
    for s in services {
        match get_generic_password(s, name) {
            Ok(v) => return Ok(Some(v)),
            Err(e) if e.code() == NOT_FOUND => {}
            Err(e) => return Err(refused(name, e).into()),
        }
    }
    Ok(None)
}
fn refused(name: &str, e: Error) -> String {
    format!("another copy of inwatch-cli saved the \"{}\", and this one may not read it ({e}). Sign in again.", kind(name))
}
pub fn read(name: &str) -> Res<Vec<u8>> {
    find(name)?.ok_or_else(|| format!("no \"{}\" is saved yet. Sign in first.", kind(name)).into())
}
pub fn save(name: &str, secret: &[u8]) -> Res<()> {
    signed()?;
    save_in(SERVICES, name, secret)
}
fn save_in([first, second]: [&str; 2], name: &str, secret: &[u8]) -> Res<()> {
    let theirs = get_generic_password(first, name).is_err() && get_generic_password(second, name).is_ok();
    let to = if theirs { second } else { first };
    set_generic_password(to, name, secret).map_err(|e| format!("the \"{}\" could not be saved in the Keychain: {e}", kind(name)).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `security` creates an item that only it may read, as a copy with another signature would.
    #[test]
    fn an_item_of_another_program_is_an_error_and_never_a_question() {
        let names = ["new", "old"].map(|n| format!("InWatch test {n} {}", std::process::id()));
        let [new, old] = &names;
        let (services, name) = ([new.as_str(), old.as_str()], "test:someone@example.com");
        let security = |args: &[&str]| std::process::Command::new("security").args(args).output().unwrap().status.success();
        if !security(&["add-generic-password", "-s", old, "-a", name, "-w", "old"]) {
            return; // No usable Keychain here, for example on a build server.
        }
        let _quiet = quiet().unwrap();
        let refused = find_in(services, name).map_err(|e| e.to_string());
        let saved = save_in(services, name, b"1").and_then(|()| save_in(services, name, b"2")).map_err(|e| e.to_string());
        let now = find_in(services, name).map_err(|e| e.to_string());
        let _ = security_framework::passwords::delete_generic_password(new, name);
        security(&["delete-generic-password", "-s", old]);
        assert!(refused.is_err_and(|e| e.contains("Sign in again") && !e.contains("someone@")));
        assert_eq!((saved, now), (Ok(()), Ok(Some(b"2".to_vec()))));
        assert!(signed().is_err(), "a test program is not signed");
    }
}
