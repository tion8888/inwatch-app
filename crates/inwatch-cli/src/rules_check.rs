//! Tries rules on real accounts. For each account it makes three rules that fit only its own test
//! messages, sends the account three messages, and then removes the rules and puts the messages in the
//! trash. It neither shows nor touches any other rule or message.
//! It keeps its own database, and prints no addresses.
use crate::{
    keychain,
    mac::{Res, app, open_at, secret},
    microsoft_check,
};
use inwatch_core::{
    auth::{SignIn, Tokens},
    google::{Gmail, SCOPE_CHANGE, SCOPE_RULES},
    rule_trial::{self, Account, Outcome, OwnOnly, Patience},
};
use std::time::Duration;

const DB: &str = "rules-check.db";
const WAIT: Duration = Duration::from_secs(30);

pub async fn login() -> Res<()> {
    // Opened first: whatever is wrong here should show before anyone signs in.
    let (app, st) = (app(None)?, open_at(DB)?);
    let flow = SignIn::start(app.clone(), &[SCOPE_CHANGE, SCOPE_RULES]).await?;
    println!("Opening Google sign-in in your browser. InWatch asks to change mail and mail settings, as the app will.");
    std::process::Command::new("open").arg(&flow.url).status()?;
    let refresh = flow.finish(Duration::from_secs(600)).await?;
    let address = Gmail::new(Tokens::new(app, refresh.clone(), WAIT)).address().await?;
    keychain::save(&format!("google-rules:{address}"), refresh.as_bytes())?;
    println!("Signed in. This is account {} of the rules check.", st.add_account("google", &address)?);
    Ok(())
}

/// The Microsoft accounts are those that signed in for the Microsoft check. `only` is "google" or "microsoft".
pub async fn run(only: Option<&str>) -> Res<()> {
    let st = open_at(DB)?;
    for address in microsoft_check::addresses()? {
        st.add_account("microsoft", &address)?;
    }
    let mut accounts = st.accounts()?;
    accounts.retain(|a| only.is_none_or(|o| a.1 == o));
    if accounts.is_empty() {
        return Err("no account yet. Run login-rules or login-microsoft first.".into());
    }
    let mut bad = false;
    for (id, provider, address) in accounts {
        println!("Account {id}, {provider}");
        let st = st.clone();
        let one = async {
            if provider == "google" {
                let refresh = String::from_utf8(secret(&format!("google-rules:{address}"))?)?;
                let tokens = || -> Res<Tokens> { Ok(Tokens::new(app(None)?, refresh.clone(), WAIT)) };
                let mail = Gmail::new(tokens()?);
                same(&mail.address().await?, &address)?;
                let (rules, look) = (mail.rules(tokens()?), mail.rules(tokens()?));
                let (sender, changer) = (mail.sender(tokens()?), mail.changer(tokens()?));
                let a = Account { store: st, id, address, mail, sender, changer, look: OwnOnly::new(look) };
                rule_trial::run(a, OwnOnly::new(rules), Patience::default()).await
            } else {
                let mail = microsoft_check::saved(&address)?;
                same(&mail.graph().address().await?, &address)?;
                let tokens = || microsoft_check::saved_tokens(&address);
                let (rules, look) = (mail.rules(tokens()?), mail.rules(tokens()?));
                let (sender, changer) = (mail.sender(tokens()?), mail.changer(tokens()?));
                let a = Account { store: st, id, address, mail, sender, changer, look: OwnOnly::new(look) };
                rule_trial::run(a, OwnOnly::new(rules), Patience::default()).await
            }
        };
        let r = tokio::select! {
            r = one => r,
            _ = tokio::signal::ctrl_c() => {
                return Err("stopped before the end, so TEST RULES MAY BE LEFT. Run this command again to remove them".into());
            }
        };
        match r {
            Ok(o) => {
                show(&o);
                bad |= !o.is_good();
            }
            Err(e) => {
                bad = true;
                println!("  not finished: {e}");
            }
        }
    }
    if bad { Err("something did not go as expected".into()) } else { Ok(()) }
}

fn same(real: &str, saved: &str) -> Res<()> {
    if real.eq_ignore_ascii_case(saved) { Ok(()) } else { Err("the sign-in belongs to another account".into()) }
}

fn show(o: &Outcome) {
    for (ok, what) in &o.checks {
        println!("  {} {what}", if *ok { "ok    " } else { "FAILED" });
    }
    if let Some(why) = &o.stopped {
        println!("  stopped early: {why}");
    }
    match o.left_over {
        Some(0) => println!("  all test rules are removed again"),
        Some(n) => println!("  {n} TEST RULES ARE LEFT. Run this command again to remove them"),
        None => println!("  the service could not be asked, so TEST RULES MAY BE LEFT. Run this command again"),
    }
    match o.others_same {
        Some(true) => println!("  the {} other rules are exactly as before", o.others),
        Some(false) => println!("  THE OTHER RULES ARE NOT AS BEFORE. There were {}", o.others),
        None => println!("  the other rules could not be compared"),
    }
}
