//! Compares InWatch's calendars with real Google and Microsoft calendars. That never changes anything.
//! The separate saving test adds temporary events of its own, far ahead and without guests, and removes
//! them again. It cannot touch any other event.
//! It keeps its own database. It prints counts, kinds of differences and fingerprints, and nothing about
//! the events, people or calendars.
use crate::{
    keychain,
    mac::{Res, app, open_at},
};
use inwatch_core::{
    auth::{App, SignIn, Tokens},
    calendar::{
        CalendarProvider,
        check::{Listed, ReadOnly, Report, differences},
        google::{GoogleCalendar, SCOPE_CALENDARS, SCOPE_EVENTS, SCOPE_READ_ONLY},
        microsoft::MicrosoftCalendar,
        sync::{CalendarEngine, Config},
        trial::{self, OwnOnly, Patience},
    },
    graph::Graph,
    store::Store,
};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

const DB: &str = "calendar-check.db";
const SAVING_DB: &str = "calendar-saving.db";
const WAIT: Duration = Duration::from_secs(30);

fn google(app: App, refresh: String) -> ReadOnly<GoogleCalendar> {
    ReadOnly(GoogleCalendar::new(Tokens::new(app, refresh, WAIT)))
}
fn saved(name: &str) -> Res<String> {
    Ok(String::from_utf8(keychain::read(name)?)?)
}
pub fn microsoft(address: &str) -> Res<MicrosoftCalendar> {
    let app = App::microsoft(&saved("microsoft-app")?);
    Ok(MicrosoftCalendar::new(graph(app, address, saved(&format!("microsoft-calendar:{address}"))?)))
}
fn graph(app: App, address: &str, refresh: String) -> Graph {
    let name = format!("microsoft-calendar:{address}");
    // Microsoft hands out a new lasting sign-in each time, and the old one ends after 90 days.
    let keep = move |new: &str| {
        if let Err(e) = keychain::save(&name, new.as_bytes()) {
            eprintln!("The renewed sign-in could not be saved: {e}");
        }
    };
    Graph::new(Tokens::new(app, refresh, WAIT).keeping(keep))
}

pub async fn login_google() -> Res<()> {
    println!("InWatch asks to see your calendars, not to change them.");
    // Google itself then refuses every change.
    sign_in("google-calendar", DB, &[SCOPE_READ_ONLY]).await
}
pub async fn login_saving() -> Res<()> {
    println!("InWatch asks to change events. The test adds a few of its own, without guests, and removes them again.");
    sign_in("google-calendar-saving", SAVING_DB, &[SCOPE_EVENTS, SCOPE_CALENDARS]).await
}
async fn sign_in(name: &str, db: &str, scopes: &[&str]) -> Res<()> {
    // Opened first: whatever is wrong here should show before anyone signs in.
    let (app, st) = (app(None)?, open_at(db)?);
    let flow = SignIn::start(app.clone(), scopes).await?;
    println!("Opening Google sign-in in your browser.");
    std::process::Command::new("open").arg(&flow.url).status()?;
    let refresh = flow.finish(Duration::from_secs(600)).await?;
    let l = google(app, refresh.clone()).calendars().await?;
    let address = l.into_iter().find(|c| c.main).ok_or("this account has no calendar of its own")?.remote_id;
    keychain::save(&format!("{name}:{address}"), refresh.as_bytes())?;
    println!("Signed in. This is account {} of this check.", st.add_account("google", &address)?);
    Ok(())
}

pub async fn login_microsoft(client_id: Option<&str>) -> Res<()> {
    let app = App::microsoft(client_id.ok_or("give the client ID of the Microsoft registration")?);
    let st = open_at(DB)?;
    let flow = SignIn::microsoft(app.clone()).await?;
    println!("Opening Microsoft sign-in in your browser. InWatch asks for everything the app will need, but this check only reads.");
    println!("If Microsoft says that an administrator has to approve InWatch, this link is for them:\n{}", app.microsoft_approval_link());
    std::process::Command::new("open").arg(&flow.url).status()?;
    let refresh = flow.finish(Duration::from_secs(600)).await?;
    let address = graph(app.clone(), "new", refresh.clone()).address().await?;
    keychain::save("microsoft-app", app.client_id.as_bytes())?;
    keychain::save(&format!("microsoft-calendar:{address}"), refresh.as_bytes())?;
    println!("Signed in. This is account {} of the calendar check.", st.add_account("microsoft", &address)?);
    Ok(())
}

pub async fn run() -> Res<()> {
    let st = open_at(DB)?;
    let accounts = st.accounts()?;
    if accounts.is_empty() {
        return Err("no account yet. Run login-calendar-google or login-calendar-microsoft first.".into());
    }
    let mut failed = false;
    for (id, provider, address) in accounts {
        println!("Account {id}, {provider}");
        let r = async {
            if provider == "google" {
                one(&st, id, google(app(None)?, saved(&format!("google-calendar:{address}"))?)).await
            } else {
                one(&st, id, ReadOnly(microsoft(&address)?)).await
            }
        };
        // One account must not keep the others from being checked.
        if let Err(e) = r.await {
            failed = true;
            println!("  not finished: {e}");
        }
    }
    if failed { Err("not every account could be compared".into()) } else { Ok(()) }
}

/// Saves temporary events. The Microsoft account is the one that signed in for the comparison.
pub async fn saving() -> Res<()> {
    let st = open_at(SAVING_DB)?;
    for (_, provider, address) in open_at(DB)?.accounts()? {
        if provider == "microsoft" {
            st.add_account(&provider, &address)?;
        }
    }
    let accounts = st.accounts()?;
    if accounts.is_empty() {
        return Err("no account yet. Run login-calendar-saving or login-calendar-microsoft first.".into());
    }
    let mut bad = false;
    for (id, provider, address) in accounts {
        println!("Account {id}, {provider}");
        let r = async {
            if provider == "google" {
                let refresh = saved(&format!("google-calendar-saving:{address}"))?;
                save_one(&st, id, GoogleCalendar::new(Tokens::new(app(None)?, refresh, WAIT))).await
            } else {
                save_one(&st, id, microsoft(&address)?).await
            }
        };
        let r = tokio::select! {
            r = r => r,
            _ = tokio::signal::ctrl_c() => {
                return Err("stopped before the end, so TEST EVENTS MAY BE LEFT. Run this command again to remove them".into());
            }
        };
        match r {
            Ok(fine) => bad |= !fine,
            Err(e) => {
                bad = true;
                println!("  not finished: {e}");
            }
        }
    }
    if bad { Err("the test did not finish cleanly".into()) } else { Ok(()) }
}

async fn save_one<P: Listed>(st: &Arc<Store>, id: i64, p: P) -> Res<bool> {
    let sync = CalendarEngine::start(st.clone(), id, OwnOnly::new(p).await?, Config::default());
    read(st, id).await?;
    let r = trial::run(st, &sync, id, Patience::default()).await?;
    for s in &r.steps {
        println!("  {}: saved in {:.1} s, {} surprises", s.what, s.saved.as_secs_f32(), s.surprises.len());
        for l in &s.surprises {
            println!("      {l}");
        }
        for l in &s.hitches {
            println!("      on the way: {l}");
        }
    }
    if let Some(why) = &r.stopped {
        println!("  stopped early at {why}");
    }
    match r.left_over {
        Some(0) => println!("  all test events are removed again"),
        Some(n) => println!("  {n} TEST EVENTS ARE LEFT in the calendar"),
        None => println!("  the service could not be asked, so TEST EVENTS MAY BE LEFT in the calendar"),
    }
    if let (Some((a, b)), false) = (r.days, r.left_over == Some(0)) {
        println!("  Run this command again to remove them. They are named \"InWatch test\" and lie between {a} and {b}.");
    }
    Ok(r.stopped.is_none() && r.left_over == Some(0))
}

/// Waits for the first complete copy.
async fn read(st: &Store, id: i64) -> Res<()> {
    let begin = Instant::now();
    loop {
        let s = st.calendar_status(id)?;
        if !s.incomplete && s.problem.is_none() && s.last_ok.is_some() {
            return Ok(());
        }
        if begin.elapsed() > Duration::from_secs(600) {
            return Err(s.problem.unwrap_or("still reading after 10 minutes".into()).into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

pub async fn one<P: Listed>(st: &Arc<Store>, id: i64, p: P) -> Res<()> {
    let begin = Instant::now();
    let sync = CalendarEngine::start(st.clone(), id, p, Config::default());
    read(st, id).await?;
    let s = st.calendar_status(id)?;
    println!("  read in {} s: {} entries kept, {} could not be read", begin.elapsed().as_secs(), s.events, s.set_aside);
    // Calendars change while this runs, so only differences that are still there on a second look count.
    let mut r = look(st, id, sync.provider()).await?;
    if !r.differences.is_empty() {
        sync.check_now();
        tokio::time::sleep(Duration::from_secs(30)).await;
        let again = look(st, id, sync.provider()).await?;
        r.differences.retain(|d| again.differences.contains(d));
    }
    println!(
        "  compared {} entries in {} calendars, {} of them repeating, and {} times from {} rules",
        r.shown, r.calendars, r.repeating, r.rule_times, r.rules
    );
    println!("  {} differences", r.differences.len());
    let mut kinds: BTreeMap<(usize, &str, bool, bool), Vec<u32>> = BTreeMap::new();
    for d in &r.differences {
        kinds.entry((d.calendar, &d.what, d.repeats, d.whole_day)).or_default().push(d.mark);
    }
    for ((calendar, what, repeats, day), marks) in kinds {
        let some: Vec<String> = marks.iter().take(3).map(|m| format!("{m:08x}")).collect();
        println!(
            "  calendar {calendar}: {what}, {} times ({}{}), such as {}",
            marks.len(),
            if repeats { "repeating" } else { "single" },
            if day { ", whole days" } else { "" },
            some.join(" ")
        );
    }
    Ok(())
}

async fn look<P: Listed>(st: &Store, id: i64, p: &P) -> Res<Report> {
    let today = TimeZone::system().to_datetime(Timestamp::now()).date();
    differences(st, id, p, today - 365.days(), today + 730.days()).await
}
