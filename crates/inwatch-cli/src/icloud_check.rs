//! Checks a real iCloud account. `run` never changes anything. `send` writes at most ten messages from the
//! account to itself, and moves and marks only those: see [`trial`].
//! It keeps its own database. It prints no addresses and nothing about any message or event.
use crate::{
    calendar_check, keychain,
    mac::{Res, check, open_with, secret, show},
};
use inwatch_core::{
    calendar::{caldav::CaldavCalendar, check::ReadOnly},
    discover::{self, Internet, Service, Way},
    imap::{
        Imap, Settings,
        trial::{self, Patience, Verdict},
    },
    provider::Error,
    store::Store,
    sync::{Config, Engine},
};
use std::{
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

fn open() -> Res<Arc<Store>> {
    open_with("icloud-check.db", "icloud-check-key")
}

/// Asks in a window, so that a password never appears in a terminal or in this tool's output.
fn ask(question: &str, hidden: bool) -> Res<String> {
    let show = format!(
        "display dialog (item 1 of argv) default answer \"\" with title \"InWatch\" buttons {{\"Cancel\", \"Continue\"}} default button 2{}",
        if hidden { " with hidden answer" } else { "" }
    );
    let script = ["on run argv", "activate", &show, "return text returned of result", "end run"];
    let mut c = Command::new("osascript");
    for line in script {
        c.args(["-e", line]);
    }
    let o = c.arg(question).output()?;
    let answer = String::from_utf8(o.stdout)?.trim().to_string();
    if !o.status.success() || answer.is_empty() {
        return Err("nothing was entered, so nothing was saved".into());
    }
    Ok(answer)
}

pub async fn login() -> Res<()> {
    // Opened first: whatever is wrong here should show before anyone types a password.
    let st = open()?;
    let address = ask("Your iCloud address, ending in icloud.com, me.com or mac.com:", false)?;
    let Way::Servers(s) = discover::discover(&Internet::new()?, &address, None).await else {
        return Err("that is not an iCloud address".into());
    };
    if s.service != Some(Service::ICloud) {
        return Err("that is not an iCloud address".into());
    }
    Command::new("open").arg(Service::ICloud.password_page()).status()?;
    let mut question = format!("{}\n\nPaste that password here. It is kept only in this Mac's Keychain.", Service::ICloud.password_help());
    let (settings, password) = loop {
        let password = ask(&question, true)?;
        println!("Trying to sign in.");
        let c = discover::check(s.settings.clone(), &password, Duration::from_secs(30)).await;
        // The service's own words can hold the address.
        let say = |what: &str, problem: Option<&Error>| match problem {
            None => println!("  ok     {what}"),
            Some(e) => println!("  FAILED {what}: {}", e.to_string().replace(address.as_str(), "(address)")),
        };
        say("receiving", c.receiving.as_ref().err());
        say("sending", c.sending.as_ref().err());
        say("calendars", c.calendars.as_ref().and_then(|r| r.as_ref().err()));
        if c.settings.imap.user != s.settings.imap.user {
            println!("  Receiving wants the other form of the name.");
        }
        match (&c.receiving, &c.sending) {
            (Ok(()), Ok(())) => break (c.settings, password),
            (Err(Error::SignIn(_)), _) | (_, Err(Error::SignIn(_))) => {
                question = "iCloud did not accept that password. It has to be an app-specific one, not the one for your Apple Account.\n\nPaste it here:".into();
            }
            _ => return Err("not everything works, so nothing was saved".into()),
        }
    };
    let both = serde_json::to_vec(&(&settings, &password))?;
    keychain::save(&format!("icloud:{address}"), &both)?;
    println!("Signed in. This is account {} of the iCloud check.", st.add_account("imap", &address)?);
    Ok(())
}

fn accounts(st: &Store) -> Res<Vec<(i64, Settings, String)>> {
    let mut l = vec![];
    for (id, _, address) in st.accounts()? {
        let (settings, password) = serde_json::from_slice(&secret(&format!("icloud:{address}"))?)?;
        l.push((id, settings, password));
    }
    if l.is_empty() { Err("no iCloud account yet. Run login-icloud first.".into()) } else { Ok(l) }
}

/// Downloads every header and the newest messages, compares the copy with iCloud, and does the same for calendars.
pub async fn run() -> Res<()> {
    let st = open()?;
    for (id, settings, password) in accounts(&st)? {
        let sync = Engine::start(st.clone(), id, Imap::new(settings.clone(), password.clone()), Config::default());
        let begin = Instant::now();
        let mut shown = Instant::now();
        while !(st.status(id)?.complete() && st.last_scan(id)?.is_some()) {
            tokio::select! {
                r = tokio::signal::ctrl_c() => return Ok(r?),
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            if shown.elapsed() > Duration::from_secs(30) {
                shown = Instant::now();
                show(&st, id)?;
            }
        }
        println!("Every header arrived after {} s.", begin.elapsed().as_secs());
        show(&st, id)?;
        check(&st, id, sync.provider()).await?;
        println!("Calendars");
        let calendars = CaldavCalendar::new(&settings, &password).ok_or("this account has no calendar server")?;
        calendar_check::one(&st, id, ReadOnly(calendars)).await?;
    }
    Ok(())
}

/// Sends the test messages and checks what became of them. Run the reading check first.
pub async fn send() -> Res<()> {
    let st = open()?;
    let mut fine = true;
    for (id, settings, password) in accounts(&st)? {
        if !st.status(id)?.complete() {
            return Err("the copy is not complete yet. Run check-icloud first.".into());
        }
        println!("account {id} of the iCloud check");
        let sync = Engine::start(st.clone(), id, Imap::new(settings.clone(), password), Config::default());
        let mut say = |v: Verdict, what: &str| {
            let v = match v {
                Verdict::Fine => "ok    ",
                Verdict::Bad => "FAILED",
                Verdict::Note => "note  ",
            };
            println!("  {v} {}", what.replace(&settings.address, "(address)"));
        };
        fine &= trial::run(&st, id, &sync, Patience::default(), &mut say).await?;
    }
    if fine { Ok(()) } else { Err("something did not go as expected".into()) }
}
