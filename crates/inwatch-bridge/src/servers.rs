//! Accounts at services without a sign-in page of their own, such as iCloud and Fastmail. The person gives
//! an address and a password, InWatch finds the servers, tries them, and then connects:
//!
//! 1. `find_servers(address)`. For [`Way::Google`] and [`Way::Microsoft`], use those sign-ins instead.
//! 2. Show the names of the servers, and let the person correct them.
//! 3. `try_servers(servers, password)`. Go on when receiving and sending both work.
//! 4. `add_account("imap", address)`, and keep `server_registration(servers)` and the password in the
//!    Keychain. Use the servers that step 3 returned, because it may have corrected them.
//! 5. `connect(account, registration, password)`, now and at every start.
use crate::{Core, CoreError, Res, failed};
use inwatch_core::{
    discover::{self, Internet},
    imap::{Host, Security, Settings},
    provider,
};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Protection {
    /// Encrypted from the first byte. The usual ports are 993 and 465.
    Tls,
    /// Begins in the open and switches to encryption before the password. The usual ports are 143 and 587.
    StartTls,
    /// Only for test servers on this computer. InWatch refuses it for any other.
    None,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MailServer {
    pub host: String,
    pub port: u16,
    pub protection: Protection,
    /// The name to sign in with.
    pub user: String,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Servers {
    pub address: String,
    pub receiving: MailServer,
    pub sending: MailServer,
    /// An address that begins with https. Nothing if the account has no calendars.
    pub calendars: Option<String>,
    pub calendar_user: String,
    /// Other addresses that this account may send from. The service cannot be asked for them.
    pub aliases: Vec<String>,
}

/// How the servers of an address were found.
#[allow(clippy::large_enum_variant)] // It is made once, and Swift cannot use a box.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Way {
    Google,
    Microsoft,
    Servers {
        servers: Servers,
        /// "iCloud" or "Fastmail", if it is one of these.
        service: Option<String>,
        /// What to tell the person about the password, and the page where they get one.
        password_help: Option<String>,
        password_page: Option<String>,
        /// The person has to agree to these servers first, because the answer could be wrong or forged.
        confirm: bool,
    },
    /// Ask the person for the servers.
    Unknown,
}

/// What worked with these servers. A missing problem means that it works.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Tried {
    pub servers: Servers,
    pub receiving_problem: Option<String>,
    pub sending_problem: Option<String>,
    pub calendar_problem: Option<String>,
    /// The number of calendars found.
    pub calendars: Option<u32>,
    /// The name or the password is wrong, so the person should look at these first.
    pub wrong_password: bool,
}

fn host(h: Host) -> MailServer {
    let protection = match h.security {
        Security::Tls => Protection::Tls,
        Security::StartTls => Protection::StartTls,
        Security::None => Protection::None,
    };
    MailServer { host: h.name, port: h.port, protection, user: h.user }
}
fn server(h: &MailServer) -> Host {
    let security = match h.protection {
        Protection::Tls => Security::Tls,
        Protection::StartTls => Security::StartTls,
        Protection::None => Security::None,
    };
    Host { name: h.host.trim().into(), port: h.port, security, user: h.user.trim().into() }
}
fn servers(s: Settings) -> Servers {
    Servers {
        address: s.address,
        receiving: host(s.imap),
        sending: host(s.smtp),
        calendars: s.caldav,
        calendar_user: s.caldav_user,
        aliases: s.aliases,
    }
}
fn settings(s: &Servers) -> Settings {
    Settings {
        address: s.address.trim().into(),
        imap: server(&s.receiving),
        smtp: server(&s.sending),
        caldav: s.calendars.as_ref().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()),
        caldav_user: s.calendar_user.trim().into(),
        aliases: s.aliases.clone(),
    }
}
pub(crate) fn read_registration(text: &str) -> Res<Settings> {
    serde_json::from_str(text)
        .map_err(|_| CoreError::Correct { reason: "These server settings cannot be read. Set up the account again.".into() })
}

/// The servers as one text for `connect`. It holds no password, but names the account.
#[uniffi::export]
pub fn server_registration(servers: Servers) -> Res<String> {
    serde_json::to_string(&settings(&servers)).map_err(failed)
}

/// The other way round, for signing in again with the servers an account already has.
#[uniffi::export]
pub fn registered_servers(registration: String) -> Res<Servers> {
    Ok(servers(read_registration(&registration)?))
}

fn problem<T>(r: &provider::Result<T>) -> Option<String> {
    match r {
        Ok(_) => None,
        Err(provider::Error::SignIn(why)) => Some(format!("The name or the password was not accepted. The service says: {why}")),
        Err(e) => Some(e.to_string()),
    }
}

#[uniffi::export]
impl Core {
    /// Finds the servers of an address. This can take some seconds. Only the domain is sent anywhere.
    /// `login` is the account's main address, where it differs, as with a domain of one's own at iCloud.
    pub fn find_servers(&self, address: String, login: Option<String>) -> Res<Way> {
        let found = self.runtime.block_on(async {
            let w = Internet::new()?;
            Ok::<_, provider::Error>(discover::discover(&w, &address, login.as_deref()).await)
        });
        Ok(match found.map_err(failed)? {
            discover::Way::Google => Way::Google,
            discover::Way::Microsoft => Way::Microsoft,
            discover::Way::Unknown => Way::Unknown,
            discover::Way::Servers(s) => Way::Servers {
                service: s.service.map(|x| x.name().into()),
                password_help: s.service.map(|x| x.password_help().into()),
                password_page: s.service.map(|x| x.password_page().into()),
                confirm: s.from != discover::Source::Known,
                servers: servers(s.settings),
            },
        })
    }
    /// Signs in to each server once. It changes nothing and sends no mail. This can take a minute at worst.
    pub fn try_servers(&self, servers: Servers, password: String) -> Tried {
        let c = self.runtime.block_on(discover::check(settings(&servers), &password, Duration::from_secs(15)));
        let wrong = |e: Option<&provider::Error>| matches!(e, Some(provider::Error::SignIn(_)));
        Tried {
            receiving_problem: problem(&c.receiving),
            sending_problem: problem(&c.sending),
            calendar_problem: c.calendars.as_ref().and_then(problem),
            calendars: c.calendars.as_ref().and_then(|r| r.as_ref().ok()).map(|n| *n as u32),
            wrong_password: wrong(c.receiving.as_ref().err()) || wrong(c.sending.as_ref().err()),
            servers: self::servers(c.settings),
        }
    }
}
