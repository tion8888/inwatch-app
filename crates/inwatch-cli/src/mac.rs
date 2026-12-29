use crate::keychain;
use inwatch_core::{
    auth::{App, SignIn, Tokens},
    check::differences,
    google::{Gmail, SCOPE_READ_ONLY},
    provider::MailProvider,
    store::{Key, Store},
    sync::{Config, Engine},
};
use std::{
    error::Error,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HELP: &str = "inwatch-cli: trial of InWatch's mail sync. Only the commands that say so ever write anything

  login <file>   sign in to a Google account in your browser. The file is the app registration
                 downloaded from Google. It is needed only the first time.
  run            sync every signed-in account until you press Control-C, and check every 6 hours
  status         show where each account stands
  check          compare the local copy with Google once
  login-send     sign in once more, with permission to send, for the check below
  check-send     send about five test messages from each of those accounts to itself,
                 or only the one with a dropped connection: check-send lost
  login-microsoft <client ID>
                 sign in to a Microsoft 365 account, for the check below
  check-microsoft
                 download that account's mail and compare the copy with Microsoft. It only reads
  probe-microsoft
                 try several ways of asking Microsoft for lists, and show which ones it accepts. It only reads
  check-microsoft-send
                 then send six test messages from that account to itself, and move and flag one of them
  login-icloud   sign in to an iCloud account, for the check below. It asks in a window of its own
  check-icloud   download that account's mail and calendars and compare the copies with iCloud. It only reads
  check-icloud-send
                 then send at most ten test messages from that account to itself, and move and mark only those
  login-calendar-google
                 sign in to a Google account once more, with permission to see its calendars
  login-calendar-microsoft <client ID>
                 sign in to a Microsoft 365 account, for the check below
  check-calendars
                 read those calendars and compare the copy with what each service shows. It only reads
  login-calendar-saving
                 sign in to a Google account once more, with permission to change events, for the test below
  check-calendar-saving
                 add a few temporary events far ahead, without guests, to that account and to the Microsoft
                 one, change them and remove them again. It cannot touch any other event
  login-rules    sign in to a Google account once more, with permission to change mail settings, for the test below
  check-rules    make three rules for test messages only, send three of those from the account to itself, and
                 remove all of them again. For every account, or only: check-rules google, check-rules microsoft";
pub type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

pub fn main() -> ExitCode {
    let command = std::env::args().nth(1).unwrap_or_default();
    let rt = tokio::runtime::Runtime::new().expect("a runtime");
    let r = rt.block_on(async {
        let _quiet = keychain::quiet()?;
        match command.as_str() {
            "login" => login(std::env::args().nth(2).as_deref()).await,
            "run" => run().await,
            "status" => status(),
            "check" => check_all().await,
            "login-send" => crate::send_check::login().await,
            "check-send" => crate::send_check::run(std::env::args().nth(2).as_deref() == Some("lost")).await,
            "login-microsoft" => crate::microsoft_check::login(std::env::args().nth(2).as_deref()).await,
            "probe-microsoft" => crate::microsoft_check::probe().await,
            "check-microsoft-send" => crate::microsoft_check::send().await,
            "check-microsoft" => crate::microsoft_check::run().await,
            "login-icloud" => crate::icloud_check::login().await,
            "check-icloud" => crate::icloud_check::run().await,
            "check-icloud-send" => crate::icloud_check::send().await,
            "login-calendar-google" => crate::calendar_check::login_google().await,
            "login-calendar-microsoft" => crate::calendar_check::login_microsoft(std::env::args().nth(2).as_deref()).await,
            "login-calendar-saving" => crate::calendar_check::login_saving().await,
            "check-calendar-saving" => crate::calendar_check::saving().await,
            "login-rules" => crate::rules_check::login().await,
            "check-rules" => crate::rules_check::run(std::env::args().nth(2).as_deref()).await,
            "check-calendars" => crate::calendar_check::run().await,
            _ => {
                println!("{HELP}");
                Ok(())
            }
        }
    });
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The app registration. After the first sign-in it lives in the Keychain, so the file can go.
pub fn app(file: Option<&str>) -> Res<App> {
    let bad = "that file is not a Google registration for a desktop app";
    if let Some(p) = file {
        let json = std::fs::read_to_string(p).map_err(|e| format!("cannot read the app registration: {e}"))?;
        let app = App::from_google_json(&json).ok_or(bad)?;
        keychain::save("google-app", json.as_bytes())?;
        return Ok(app);
    }
    let json = keychain::find("google-app")?.ok_or("no app registration yet. Give its file: login <file>")?;
    Ok(App::from_google_json(&String::from_utf8(json)?).ok_or(bad)?)
}

fn open() -> Res<Arc<Store>> {
    open_at("mail.db")
}
pub fn open_at(name: &str) -> Res<Arc<Store>> {
    open_with(name, "database-key")
}
/// `key` is the name of the database's key in the Keychain.
pub fn open_with(name: &str, key: &str) -> Res<Arc<Store>> {
    let dir = PathBuf::from(std::env::var("HOME")?).join("Library/Application Support/InWatch");
    std::fs::create_dir_all(&dir)?;
    let db = dir.join(name);
    let secret = match keychain::find(key)? {
        Some(k) => k,
        // Only a missing key may be replaced, and only while there is no database it could belong to.
        None if !db.exists() => {
            let mut k = [0; 32];
            getrandom::fill(&mut k).map_err(|e| e.to_string())?;
            keychain::save(key, &k)?;
            k.to_vec()
        }
        None => return Err("the database key is missing from the Keychain".into()),
    };
    let key = secret.try_into().map_err(|_| "the database key in the Keychain is damaged")?;
    Ok(Arc::new(Store::open(&db, &Key(key))?))
}

pub fn secret(name: &str) -> Res<Vec<u8>> {
    keychain::read(name)
}

fn gmail(address: &str) -> Res<Gmail> {
    let t = secret(&format!("google:{address}"))?;
    Ok(Gmail::new(Tokens::new(app(None)?, String::from_utf8(t)?, Duration::from_secs(30))))
}

async fn login(file: Option<&str>) -> Res<()> {
    let app = app(file)?;
    let flow = SignIn::start(app.clone(), &[SCOPE_READ_ONLY]).await?;
    println!("Opening Google sign-in in your browser. InWatch asks for read-only access to mail.");
    std::process::Command::new("open").arg(&flow.url).status()?;
    let refresh = flow.finish(Duration::from_secs(600)).await?;
    let address = Gmail::new(Tokens::new(app, refresh.clone(), Duration::from_secs(30))).address().await?;
    keychain::save(&format!("google:{address}"), refresh.as_bytes())?;
    let id = open()?.add_account("google", &address)?;
    println!("Signed in. This is account {id}.");
    Ok(())
}

fn time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn status() -> Res<()> {
    let st = open()?;
    for (id, ..) in st.accounts()? {
        show(&st, id)?;
    }
    Ok(())
}
pub fn show(st: &Store, id: i64) -> Res<()> {
    let x = st.status(id)?;
    let ago = x.last_ok.map_or("never".into(), |t| format!("{} s ago", (time() as i64 - t / 1000).max(0)));
    println!(
        "{} account {id}: checked {ago}, {} messages, {} headers left, {} still to download in full, {} set aside{}{}",
        time(),
        x.messages,
        x.headers_left,
        x.content_left,
        x.set_aside,
        match st.scan(id)? {
            Some(s) => format!(
                ", comparing {}{}",
                if s.label.is_some() { "labels" } else { "messages" },
                if s.token.is_some() { " (part way)" } else { "" }
            ),
            None => String::new(),
        },
        x.problem.map_or(String::new(), |p| format!(". Problem: {p}"))
    );
    if let Some((e, at)) = x.last_error {
        println!("  last error, {} s ago: {e}", (time() as i64 - at / 1000).max(0));
    }
    Ok(())
}

async fn run() -> Res<()> {
    let st = open()?;
    let mut accounts = vec![];
    for (id, _, address) in st.accounts()? {
        accounts.push((id, Engine::start(st.clone(), id, gmail(&address)?, Config::default())));
    }
    if accounts.is_empty() {
        return Err("no account yet. Run login first.".into());
    }
    let mut minutes = 0u64;
    loop {
        tokio::select! {
            r = tokio::signal::ctrl_c() => return Ok(r?),
            () = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
        minutes += 1;
        for (id, sync) in &accounts {
            if minutes.is_multiple_of(10) {
                show(&st, *id)?;
            }
            if minutes.is_multiple_of(360) && st.status(*id)?.complete() {
                // A failed check says nothing about the copy, so keep going.
                if let Err(e) = check(&st, *id, sync.provider()).await {
                    println!("{} account {id}: check not finished: {e}", time());
                }
            }
        }
    }
}

async fn check_all() -> Res<()> {
    let st = open()?;
    for (id, _, address) in st.accounts()? {
        check(&st, id, &gmail(&address)?).await?;
    }
    Ok(())
}

/// Compares with the server. Mail changes all the time, so only differences that are still
/// there on a second look are reported.
pub async fn check(st: &Store, id: i64, g: &impl MailProvider) -> Res<()> {
    let (facts, mut left) = differences(st, id, g).await?;
    if !left.is_empty() {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let again = differences(st, id, g).await?.1;
        left.retain(|d| again.contains(d));
    }
    println!("{} account {id}: compared {facts} facts with the server, {} differences", time(), left.len());
    for (label, message) in left.iter().take(20) {
        let mut h = DefaultHasher::new();
        message.hash(&mut h);
        let kind = if label.is_empty() { "message" } else { "label" };
        println!("  {kind} differs, fingerprint {:08x}", h.finish() as u32);
    }
    Ok(())
}
