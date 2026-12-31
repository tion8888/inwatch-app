//! The only connection between the core and an app: small pages of results and notices of change,
//! never whole mailboxes. Everything here is a thin layer. Rules about mail belong in the core.
mod calendar;
mod find;
mod servers;
mod session;

pub use calendar::*;
pub use find::*;
pub use servers::*;

use inwatch_core::{
    auth::{App, SignIn},
    availability,
    calendar::google::{SCOPE_CALENDARS, SCOPE_EVENTS},
    changes::Changed,
    compose::{self, File, Reply},
    google::{SCOPE_CHANGE, SCOPE_RULES},
    keep,
    leaving::{self, Refused},
    outbox::{self, SendError, State},
    speech,
    store::{self, Key, Store, StoreError, now_ms},
    view,
};
use session::Session;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, Weak, atomic::AtomicU64},
    time::{Duration, Instant},
};
uniffi::setup_scaffolding!();

#[derive(Debug, uniffi::Error)]
pub enum CoreError {
    /// Something the person can correct. The reason is written for them.
    Correct {
        reason: String,
    },
    Failed {
        reason: String,
    },
    /// Guests are involved. Ask the person whether to tell them, then try again with their choice.
    AskAboutGuests,
    WrongKey,
    TooNew,
}
impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CoreError::Correct { reason } | CoreError::Failed { reason } => f.write_str(reason),
            CoreError::AskAboutGuests => inwatch_core::calendar::SaveError::AskAboutGuests.fmt(f),
            CoreError::WrongKey => StoreError::WrongKey.fmt(f),
            CoreError::TooNew => StoreError::TooNew.fmt(f),
        }
    }
}
impl std::error::Error for CoreError {}
impl From<StoreError> for CoreError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::WrongKey => CoreError::WrongKey,
            StoreError::TooNew => CoreError::TooNew,
            e => failed(e),
        }
    }
}
impl From<SendError> for CoreError {
    fn from(e: SendError) -> Self {
        match e {
            SendError::Correct(reason) => CoreError::Correct { reason },
            SendError::Store(e) => e.into(),
        }
    }
}
fn failed(e: impl std::fmt::Display) -> CoreError {
    CoreError::Failed { reason: e.to_string() }
}
type Res<T> = Result<T, CoreError>;

#[derive(uniffi::Enum, Debug, PartialEq, Eq)]
pub enum TextPlace {
    Here,
    /// Older than what stays on this device. `body` downloads it.
    AtService,
    /// It is being downloaded, or waits its turn.
    Coming,
    /// It comes as soon as the account can be reached.
    NoConnection {
        reason: String,
    },
    /// InWatch tries again by itself, later.
    Failed {
        reason: String,
    },
}
/// Bytes.
#[derive(uniffi::Record)]
pub struct Space {
    pub used: u64,
    /// With room inside the files that is free for new mail.
    pub on_disk: u64,
}

/// Told from a background thread, at most a few times a second, that something in the database changed.
#[uniffi::export(callback_interface)]
pub trait Listener: Send + Sync {
    fn changed(&self);
}

/// Microsoft replaces the lasting sign-in now and then. The new one then has to take the place of the old
/// one in the system's secure storage, or the account has to sign in again after 90 days.
#[uniffi::export(callback_interface)]
pub trait SecretKeeper: Send + Sync {
    /// Called from a background thread.
    fn keep(&self, account: i64, secret: String);
}

#[derive(uniffi::Record)]
pub struct Account {
    pub id: i64,
    pub provider: String,
    pub address: String,
    /// False until the app has supplied a sign-in.
    pub connected: bool,
    /// Milliseconds since 1970, as are all times.
    pub received_at: Option<i64>,
    pub receive_problem: Option<String>,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    pub sending_checked_at: Option<i64>,
    pub send_problem: Option<String>,
    pub messages: i64,
    pub headers_left: i64,
    pub content_left: i64,
    pub set_aside: i64,
    /// False while counts are still partial.
    pub complete: bool,
    pub changes_waiting: i64,
    pub changes_since: Option<i64>,
    pub changes_problem: Option<String>,
}

#[derive(uniffi::Record)]
pub struct SetAside {
    pub message: i64,
    pub account: i64,
    pub remote_id: String,
    pub subject: String,
    pub date: i64,
    pub reason: String,
}

#[derive(uniffi::Record)]
pub struct Place {
    pub account: i64,
    pub label: String,
    pub name: String,
    pub own: bool,
    pub unread: i64,
}

#[derive(Clone, Copy, uniffi::Enum)]
pub enum Focus {
    All,
    Focused,
    Other,
}

#[derive(uniffi::Record)]
pub struct Query {
    pub account: Option<i64>,
    pub label: Option<String>,
    pub focus: Focus,
    pub unread_only: bool,
}

#[derive(Clone, uniffi::Record)]
pub struct Address {
    pub name: String,
    pub address: String,
}
impl From<compose::Address> for Address {
    fn from(a: compose::Address) -> Self {
        Address { name: a.name, address: a.address }
    }
}
impl From<Address> for compose::Address {
    fn from(a: Address) -> Self {
        compose::Address { name: a.name, address: a.address }
    }
}
fn all<A: Into<B>, B>(l: Vec<A>) -> Vec<B> {
    l.into_iter().map(Into::into).collect()
}

#[derive(uniffi::Record)]
pub struct Row {
    pub message: i64,
    pub account: i64,
    pub date: i64,
    pub from: Address,
    pub own: bool,
    pub to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub address: String,
    pub unread: bool,
    pub flagged: bool,
    pub files: bool,
    pub category: Option<String>,
    pub count: i64,
}

#[derive(uniffi::Record)]
pub struct Attachment {
    pub id: i64,
    pub name: String,
    pub mime: String,
    pub content_id: Option<String>,
    pub size: i64,
    pub ready: bool,
    pub error: Option<String>,
}

#[derive(uniffi::Record)]
pub struct Message {
    pub id: i64,
    pub account: i64,
    pub remote_id: String,
    pub thread: String,
    pub date: i64,
    pub from: Address,
    pub to: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    pub address: String,
    pub unread: bool,
    pub flagged: bool,
    pub ready: bool,
    pub error: Option<String>,
    pub labels: Vec<String>,
    pub attachments: Vec<Attachment>,
}

#[derive(uniffi::Record)]
pub struct Body {
    pub text: Option<String>,
    pub html: Option<String>,
    pub remote_pictures: bool,
}

#[derive(Clone, uniffi::Record)]
pub struct Change {
    pub message: i64,
    pub label: String,
    pub on: bool,
}

#[derive(uniffi::Record)]
pub struct Sender {
    pub account: i64,
    pub address: String,
    pub name: String,
    pub signature: String,
    pub main: bool,
}

#[derive(uniffi::Record)]
pub struct Draft {
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    /// These three belong to replies. Pass them back unchanged.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub thread: Option<String>,
}
impl From<compose::Draft> for Draft {
    fn from(d: compose::Draft) -> Self {
        let compose::Draft { from, to, cc, bcc, subject, text, html, in_reply_to, references, thread } = d;
        Draft { from: from.into(), to: all(to), cc: all(cc), bcc: all(bcc), subject, text, html, in_reply_to, references, thread }
    }
}
impl From<Draft> for compose::Draft {
    fn from(d: Draft) -> Self {
        let Draft { from, to, cc, bcc, subject, text, html, in_reply_to, references, thread } = d;
        compose::Draft { from: from.into(), to: all(to), cc: all(cc), bcc: all(bcc), subject, text, html, in_reply_to, references, thread }
    }
}

#[derive(uniffi::Record)]
pub struct DraftFile {
    pub id: i64,
    pub name: String,
    pub mime: String,
    pub content_id: Option<String>,
    pub size: i64,
}

#[derive(uniffi::Enum)]
pub enum Sending {
    Draft,
    Queued,
    Submitting,
    Accepted,
    Confirmed,
    Failed,
    Uncertain,
}

#[derive(uniffi::Record)]
pub struct Outgoing {
    pub id: i64,
    pub account: i64,
    pub state: Sending,
    pub draft: Draft,
    pub send_at: Option<i64>,
    pub accepted_at: Option<i64>,
    pub taking_back: bool,
    pub reason: Option<String>,
    pub next_step: Option<String>,
}
impl From<outbox::Outgoing> for Outgoing {
    fn from(o: outbox::Outgoing) -> Self {
        let (reason, next_step) = o.notice.map(|n| (n.reason, n.next_step.to_string())).unzip();
        Outgoing {
            id: o.id,
            account: o.account,
            state: match o.state {
                State::Draft => Sending::Draft,
                State::Queued => Sending::Queued,
                State::Submitting => Sending::Submitting,
                State::Accepted => Sending::Accepted,
                State::Confirmed => Sending::Confirmed,
                State::Failed => Sending::Failed,
                State::Uncertain => Sending::Uncertain,
            },
            draft: o.draft.into(),
            send_at: o.send_at,
            accepted_at: o.accepted_at,
            taking_back: o.taking_back,
            reason,
            next_step,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum TakenBack {
    Done,
    Checking,
    AlreadySent,
}
impl From<outbox::TakenBack> for TakenBack {
    fn from(t: outbox::TakenBack) -> Self {
        match t {
            outbox::TakenBack::Done => TakenBack::Done,
            outbox::TakenBack::Checking => TakenBack::Checking,
            outbox::TakenBack::AlreadySent => TakenBack::AlreadySent,
        }
    }
}

#[derive(Clone, Copy, uniffi::Enum)]
pub enum Answer {
    Sender,
    All,
    Forward,
}

#[derive(uniffi::Record)]
pub struct SignedIn {
    pub address: String,
    /// Keep this in the system's secure storage and nowhere else.
    pub secret: String,
}

/// A sign-in waiting for the person to finish in their browser.
#[derive(uniffi::Object)]
pub struct BrowserSignIn {
    url: String,
    app: App,
    microsoft: bool,
    server: Option<String>,
    flow: Mutex<Option<SignIn>>,
    runtime: tokio::runtime::Handle,
}
#[uniffi::export]
impl BrowserSignIn {
    pub fn url(&self) -> String {
        self.url.clone()
    }
}
#[uniffi::export(async_runtime = "tokio")]
impl BrowserSignIn {
    pub async fn finish(&self) -> Res<SignedIn> {
        self.end(None).await
    }
    /// For a sign-in that began on a phone: `address` is where the browser came back to.
    pub async fn finish_with(&self, address: String) -> Res<SignedIn> {
        self.end(Some(address)).await
    }
}
impl BrowserSignIn {
    async fn end(&self, address: Option<String>) -> Res<SignedIn> {
        let flow = self.flow.lock().unwrap().take().ok_or_else(|| failed("this sign-in is already over"))?;
        let (app, server, microsoft) = (self.app.clone(), self.server.clone(), self.microsoft);
        let work = async move {
            let secret = match address {
                Some(a) => flow.finish_with(&a).await?,
                None => flow.finish(Duration::from_secs(600)).await?,
            };
            let address = if microsoft {
                session::microsoft_address(&app, &secret, server.as_deref()).await?
            } else {
                session::gmail(&app, &secret, server.as_deref()).address().await?
            };
            Ok::<_, inwatch_core::provider::Error>(SignedIn { address, secret })
        };
        self.runtime.spawn(work).await.map_err(failed)?.map_err(failed)
    }
}

#[derive(uniffi::Object)]
pub struct Core {
    store: Arc<Store>,
    /// A test server on this computer, in place of the real services.
    server: HashMap<String, String>,
    sessions: Mutex<HashMap<i64, Arc<dyn Session>>>,
    /// Accounts that were removed. Their sign-ins must not be saved again.
    removed: Arc<Mutex<std::collections::HashSet<i64>>>,
    keeper: Arc<Mutex<Option<Arc<dyn SecretKeeper>>>>,
    /// Messages the app asked for lately.
    wanted: Mutex<HashMap<i64, Instant>>,
    /// Search, rules and snooze, for all accounts.
    _find: find::Workers,
    /// Leaves old mail at the service, if the person wants that.
    _keep: keep::Keeper,
    /// The number of the newest search. Older ones give up.
    searches: AtomicU64,
    // Dropped last: the sessions run on it.
    runtime: tokio::runtime::Runtime,
}

fn app_of(registration: &str) -> Res<App> {
    // An iPhone registration is only an ID, and a test server has a whole file.
    if let id = registration.trim()
        && id.ends_with(".apps.googleusercontent.com")
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b))
    {
        return Ok(App::google_phone(id));
    }
    App::from_google_json(registration)
        .ok_or_else(|| CoreError::Correct { reason: "That file is not a Google registration for a desktop app.".into() })
}

impl Core {
    fn waiting(&self, flow: SignIn, app: App, microsoft: bool, server: Option<String>) -> Arc<BrowserSignIn> {
        let (url, runtime) = (flow.url.clone(), self.runtime.handle().clone());
        Arc::new(BrowserSignIn { url, app, microsoft, server, flow: Mutex::new(Some(flow)), runtime })
    }
}

fn microsoft_app(client_id: &str, server: Option<&str>) -> Res<App> {
    let id = client_id.trim();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(CoreError::Correct { reason: "That is not the client ID of a Microsoft registration.".into() });
    }
    Ok(session::microsoft_app(id, server))
}

/// What Google is asked for: mail, its rules, and calendars. Whoever signed in before rules were on this
/// list stays signed in, and the rules run in InWatch.
const ASKED: [&str; 4] = [SCOPE_CHANGE, SCOPE_RULES, SCOPE_EVENTS, SCOPE_CALENDARS];

/// A link for an administrator who has to approve InWatch before their organization can use it.
#[uniffi::export]
pub fn microsoft_approval_link(client_id: String) -> Res<String> {
    Ok(microsoft_app(&client_id, None)?.microsoft_approval_link())
}

#[uniffi::export]
impl Core {
    /// `test_servers` maps addresses to servers on this computer, and "calendar:" with an address to one
    /// for its calendars. It is empty in normal use.
    #[uniffi::constructor]
    pub fn open(path: String, key: Vec<u8>, test_servers: HashMap<String, String>, listener: Box<dyn Listener>) -> Res<Arc<Self>> {
        if test_servers.values().any(|s| !s.starts_with("http://127.0.0.1:")) {
            return Err(failed("a test server must be on this computer"));
        }
        let key: [u8; 32] = key.try_into().map_err(|_| CoreError::WrongKey)?;
        let store = Arc::new(Store::open(Path::new(&path), &Key(key))?);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().map_err(failed)?;
        watch(Arc::downgrade(&store), listener);
        let _find = {
            let _inside = runtime.enter();
            find::Workers::start(&store)
        };
        let _keep = {
            let _inside = runtime.enter();
            keep::Keeper::start(store.clone(), Duration::from_secs(600))
        };
        let core = Arc::new(Core {
            store,
            server: test_servers,
            sessions: Mutex::default(),
            removed: Arc::default(),
            keeper: Arc::default(),
            wanted: Mutex::default(),
            _find,
            _keep,
            searches: AtomicU64::new(0),
            runtime,
        });
        core.finish_removals();
        Ok(core)
    }

    // ---- Accounts ----

    pub fn sign_in_with_google(&self, registration: String, test_server: Option<String>) -> Res<Arc<BrowserSignIn>> {
        let app = app_of(&registration)?;
        let flow = self.runtime.block_on(SignIn::start(app.clone(), &ASKED)).map_err(failed)?;
        Ok(self.waiting(flow, app, false, test_server))
    }
    /// Works for every Microsoft 365 organization. Its registration is only a client ID.
    pub fn sign_in_with_microsoft(&self, client_id: String, test_server: Option<String>) -> Res<Arc<BrowserSignIn>> {
        let app = microsoft_app(&client_id, test_server.as_deref())?;
        let flow = self.runtime.block_on(SignIn::microsoft(app.clone())).map_err(failed)?;
        Ok(self.waiting(flow, app, true, test_server))
    }
    /// Google's sign-in on a phone. Show its page in the system's sign-in window, and give the address it comes
    /// back to to `finish_with`. The registration is one for iPhone apps, which is only a client ID.
    pub fn sign_in_with_google_on_phone(&self, registration: String, test_server: Option<String>) -> Res<Arc<BrowserSignIn>> {
        let app = app_of(&registration)?;
        let flow = SignIn::on_phone(app.clone(), &ASKED).map_err(failed)?;
        Ok(self.waiting(flow, app, false, test_server))
    }
    /// The same for Microsoft. `bundle` is the identifier of the app, which its registration has to list.
    pub fn sign_in_with_microsoft_on_phone(
        &self,
        client_id: String,
        bundle: String,
        test_server: Option<String>,
    ) -> Res<Arc<BrowserSignIn>> {
        let app = microsoft_app(&client_id, test_server.as_deref())?;
        let flow = SignIn::microsoft_on_phone(app.clone(), &bundle).map_err(failed)?;
        Ok(self.waiting(flow, app, true, test_server))
    }
    /// Call this before `connect`.
    pub fn keep_secrets(&self, keeper: Box<dyn SecretKeeper>) {
        *self.keeper.lock().unwrap() = Some(keeper.into());
    }
    pub fn add_account(&self, provider: String, address: String) -> Res<i64> {
        Ok(self.store.add_account(&provider, &address)?)
    }
    /// Starts receiving and sending. For a "google" account, `registration` is
    /// Google's file, and for a "microsoft" one the client ID. For an "imap" account it is what
    /// [`server_registration`] gave, and `secret` is the password. Calling it again replaces the sign-in.
    pub fn connect(&self, account: i64, registration: String, secret: String) -> Res<()> {
        let (_, provider, address) =
            self.store.accounts()?.into_iter().find(|a| a.0 == account).ok_or_else(|| failed("there is no such account"))?;
        let server = self.server.get(&address).map(String::as_str);
        let calendars = self.server.get(&format!("calendar:{address}")).map(String::as_str);
        if provider == "imap" {
            let settings = servers::read_registration(&registration)?;
            if settings.address != address {
                return Err(failed("these settings belong to another account"));
            }
            let _inside = self.runtime.enter();
            let old = self.sessions.lock().unwrap().remove(&account);
            drop(old);
            let s = session::imap(&self.store, account, settings, &secret);
            self.sessions.lock().unwrap().insert(account, s);
            return Ok(());
        }
        let app = match provider.as_str() {
            "google" => app_of(&registration)?,
            "microsoft" => microsoft_app(&registration, server)?,
            _ => return Err(failed(format!("InWatch cannot connect to {provider} yet"))),
        };
        let _inside = self.runtime.enter();
        let old = self.sessions.lock().unwrap().remove(&account);
        drop(old);
        let s = if provider == "microsoft" {
            let keeper = self.keeper.clone();
            let removed = self.removed.clone();
            let keep = move |new: &str| {
                // Held until it is saved, so that a removal cannot come in between.
                let removed = removed.lock().unwrap();
                let k = keeper.lock().unwrap().clone().filter(|_| !removed.contains(&account));
                if let Some(k) = k {
                    k.keep(account, new.into());
                }
            };
            session::microsoft(&self.store, account, &app, &secret, server, calendars, Arc::new(keep))
        } else {
            session::google(&self.store, account, &app, &secret, server, calendars)
        };
        self.sessions.lock().unwrap().insert(account, s);
        Ok(())
    }
    pub fn disconnect(&self, account: i64) {
        self.sessions.lock().unwrap().remove(&account);
    }
    /// What exists only on this computer and would be lost with the account.
    pub fn only_here(&self, account: i64) -> Res<Vec<OnlyHere>> {
        Ok(self.store.only_here(account)?.into_iter().map(OnlyHere::from).collect())
    }
    /// A draft or unsent message as a file that every mail app can open.
    pub fn copy_of_outgoing(&self, id: i64) -> Res<Option<Vec<u8>>> {
        Ok(self.store.copy_of_outgoing(id)?)
    }
    /// Removes the account and its mail from this computer, and changes nothing at the service. `seen` are the
    /// keys of what the person was shown. If anything else is here by now, nothing is removed, and the
    /// account has to be connected again. The mail itself goes afterwards, in the background.
    /// The caller then forgets the sign-in.
    pub fn remove_account(self: Arc<Self>, account: i64, seen: Vec<String>) -> Res<()> {
        let s = self.sessions.lock().unwrap().remove(&account);
        if let Some(s) = s {
            let still = Arc::downgrade(&s);
            drop(s);
            // A download that someone asked for keeps it going for a while.
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while still.upgrade().is_some() {
                if std::time::Instant::now() > end {
                    return Err(failed("InWatch is still downloading something for this account. Try again in a moment."));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        match self.store.begin_leaving(account, &seen)? {
            Ok(()) => {}
            Err(Refused::Sending) => {
                let reason = "A message is being sent right now. Try again when it has left the Outbox.".into();
                return Err(CoreError::Correct { reason });
            }
            Err(Refused::More(_)) => {
                let reason = "Something changed meanwhile. Look at the list again.".into();
                return Err(CoreError::Correct { reason });
            }
        }
        self.removed.lock().unwrap().insert(account);
        self.finish_removals();
        Ok(())
    }
    pub fn accounts(&self) -> Res<Vec<Account>> {
        let connected: Vec<i64> = self.sessions.lock().unwrap().keys().copied().collect();
        let mut out = vec![];
        for (id, provider, address) in self.store.accounts()? {
            let (s, send, w) = (self.store.status(id)?, self.store.send_status(id)?, self.store.waiting_changes(id)?);
            let complete = s.complete();
            let (last_error, last_error_at) = s.last_error.unzip();
            out.push(Account {
                id,
                provider,
                address,
                connected: connected.contains(&id),
                received_at: s.last_ok,
                receive_problem: s.problem,
                last_error,
                last_error_at,
                sending_checked_at: send.last_ok,
                send_problem: send.problem,
                messages: s.messages,
                headers_left: s.headers_left,
                content_left: s.content_left,
                set_aside: s.set_aside,
                complete,
                changes_waiting: w.count,
                changes_since: w.since,
                changes_problem: w.problem,
            });
        }
        Ok(out)
    }
    pub fn set_aside(&self) -> Res<Vec<SetAside>> {
        let l = self.store.set_aside(100)?.into_iter();
        Ok(l.map(|a| SetAside {
            message: a.message,
            account: a.account,
            remote_id: a.remote_id,
            subject: a.subject,
            date: a.date,
            reason: a.reason,
        })
        .collect())
    }
    /// Checks for mail and tries waiting messages again, for example after the computer wakes.
    pub fn check_now(&self) {
        for s in self.sessions.lock().unwrap().values() {
            s.check_now();
            s.try_sending_now();
        }
    }

    // ---- Reading ----

    pub fn places(&self) -> Res<Vec<Place>> {
        let l = self.store.places()?.into_iter();
        Ok(l.map(|p| Place { account: p.account, label: p.label, name: p.name, own: p.own, unread: p.unread }).collect())
    }
    /// The list's order as packed little-endian numbers, three for each conversation: message, date and
    /// conversation. A record for each would be slow at 300,000. `limit` 0 means all.
    pub fn conversations(&self, query: Query, limit: u32) -> Res<Vec<u8>> {
        let focus = match query.focus {
            Focus::All => view::Focus::All,
            Focus::Focused => view::Focus::Focused,
            Focus::Other => view::Focus::Other,
        };
        let q = view::Query { account: query.account, label: query.label, focus, unread_only: query.unread_only };
        let l = self.store.conversations(&q, (limit > 0).then_some(limit as usize))?;
        Ok(l.iter().flat_map(|e| [e.message, e.date, e.conversation]).flat_map(i64::to_le_bytes).collect())
    }
    /// Stays the same as long as no list has other conversations or another order. Read it before the list. While
    /// it is the same, the list need not be read again, but its rows may show something new.
    pub fn list_version(&self) -> Res<i64> {
        Ok(self.store.list_version()?)
    }
    pub fn rows(&self, messages: Vec<i64>, label: Option<String>) -> Res<Vec<Row>> {
        let l = self.store.rows(&messages, label.as_deref())?.into_iter();
        Ok(l.map(|r| Row {
            message: r.message,
            account: r.account,
            date: r.date,
            from: r.from.into(),
            own: r.own,
            to: all(r.to),
            subject: r.subject,
            snippet: r.snippet,
            address: r.address,
            unread: r.unread,
            flagged: r.flagged,
            files: r.files,
            category: r.category.map(Into::into),
            count: r.count,
        })
        .collect())
    }
    pub fn conversation(&self, message: i64) -> Res<Vec<Message>> {
        let l = self.store.conversation(message)?.into_iter();
        Ok(l.map(|m| Message {
            id: m.id,
            account: m.account,
            remote_id: m.remote_id,
            thread: m.thread,
            date: m.date,
            from: m.from.into(),
            to: all(m.to),
            subject: m.subject,
            snippet: m.snippet,
            address: m.address,
            unread: m.unread,
            flagged: m.flagged,
            ready: m.ready,
            error: m.error,
            labels: m.labels,
            attachments: m.attachments.into_iter().map(attachment).collect(),
        })
        .collect())
    }
    /// The cleaned text of a message, or nothing while it is on its way. It then goes to the front of the queue.
    pub fn body(&self, message: i64) -> Res<Option<Body>> {
        let b = self.store.body(message)?;
        // The app asks again whenever something changed. Wanting it is itself a change, so not every time.
        let again = {
            let mut l = self.wanted.lock().unwrap();
            l.retain(|_, t| t.elapsed() < Duration::from_secs(60));
            let again = !l.contains_key(&message);
            l.entry(message).or_insert_with(Instant::now);
            again
        };
        if again && b.is_some() && self.store.keep_days()?.is_some() {
            // Only to note when it was opened. Showing it does not wait for that.
            let st = self.store.clone();
            self.runtime.spawn_blocking(move || st.want(message));
        } else if again && b.is_none() {
            self.store.want(message)?;
            self.sessions.lock().unwrap().values().for_each(|s| s.look());
        }
        Ok(b.map(|b| Body { text: b.text, html: b.html, remote_pictures: b.remote_pictures }))
    }
    /// Downloads a text that failed once more, now. `body` alone asks only once a minute.
    pub fn try_again(&self, message: i64) -> Res<()> {
        self.wanted.lock().unwrap().remove(&message);
        self.body(message).map(|_| ())
    }
    /// Where the text of a message is, for one that `body` had nothing for. Ask again when something changed.
    pub fn text_place(&self, message: i64) -> Res<TextPlace> {
        let Some(p) = self.store.text_place(message)? else { return Ok(TextPlace::Failed { reason: "The message is gone.".into() }) };
        Ok(match p {
            keep::Place::Here => TextPlace::Here,
            keep::Place::AtService => TextPlace::AtService,
            keep::Place::Failed(reason) => TextPlace::Failed { reason },
            keep::Place::Coming => {
                let Some(account) = self.store.account_of(message)? else { return Ok(TextPlace::Coming) };
                if !self.sessions.lock().unwrap().contains_key(&account) {
                    return Ok(TextPlace::NoConnection { reason: "InWatch is not signed in to this account.".into() });
                }
                self.store.status(account)?.problem.map_or(TextPlace::Coming, |reason| TextPlace::NoConnection { reason })
            }
        })
    }

    // ---- Old mail on this device ----

    /// How many days of mail stay on this device in full. Nothing means all of it, which is how it begins.
    pub fn keep_days(&self) -> Res<Option<u32>> {
        Ok(self.store.keep_days()?)
    }
    /// Older messages keep their header and first words here, and their text and attachments stay at the
    /// service until the person opens them. Works in the background, in both directions.
    pub fn set_keep_days(&self, days: Option<u32>) -> Res<()> {
        Ok(self.store.set_keep_days(days)?)
    }
    /// How much room mail and calendars take on this device.
    pub fn space(&self) -> Res<Space> {
        let s = self.store.space()?;
        Ok(Space { used: s.used, on_disk: s.on_disk })
    }

    pub fn attachment_data(&self, attachment: i64) -> Res<Option<Vec<u8>>> {
        Ok(self.store.attachment_data(attachment)?)
    }

    // ---- Changing mail ----

    /// The messages an action applies to: those of the conversation that are in the list it was chosen from.
    pub fn conversation_in(&self, message: i64, label: Option<String>) -> Res<Vec<i64>> {
        Ok(self.store.conversation_in(message, label.as_deref())?)
    }
    /// Shows at once and reaches the server when it can. Returns what to give `undo`.
    pub fn change(&self, messages: Vec<i64>, add: Vec<String>, remove: Vec<String>) -> Res<Vec<Change>> {
        let add: Vec<&str> = add.iter().map(String::as_str).collect();
        let remove: Vec<&str> = remove.iter().map(String::as_str).collect();
        let l = self.store.change(&messages, &add, &remove)?.into_iter();
        Ok(l.map(|c| Change { message: c.message, label: c.label, on: c.on }).collect())
    }
    pub fn undo(&self, changes: Vec<Change>) -> Res<()> {
        let l: Vec<Changed> = changes.into_iter().map(|c| Changed { message: c.message, label: c.label, on: c.on }).collect();
        Ok(self.store.undo(&l)?)
    }

    // ---- Writing ----

    pub fn senders(&self) -> Res<Vec<Sender>> {
        let mut out = vec![];
        for (account, ..) in self.store.accounts()? {
            out.extend(self.store.senders(account)?.into_iter().map(|i| Sender {
                account,
                address: i.address,
                name: i.name,
                signature: i.signature,
                main: i.default,
            }));
        }
        Ok(out)
    }
    pub fn set_signature(&self, account: i64, address: String, html: Option<String>) -> Res<()> {
        Ok(self.store.set_signature(account, &address, html.as_deref())?)
    }
    pub fn setting(&self, name: String) -> Res<Option<String>> {
        Ok(self.store.setting(&name)?)
    }
    pub fn set_setting(&self, name: String, value: String) -> Res<()> {
        Ok(self.store.set_setting(&name, &value)?)
    }
    pub fn people(&self, start: String) -> Res<Vec<Address>> {
        Ok(all(self.store.people(&start, 8)?))
    }

    pub fn new_draft(&self, account: i64, draft: Draft) -> Res<i64> {
        Ok(self.store.new_draft(account, &draft.into())?)
    }
    /// Starts an answer to a message, without quoting it. Nothing while its header is still on the way.
    pub fn answer(&self, message: i64, how: Answer) -> Res<Option<i64>> {
        Ok(match how {
            Answer::Sender => self.store.reply_to(message, Reply::Sender)?,
            Answer::All => self.store.reply_to(message, Reply::All)?,
            Answer::Forward => self.store.forward(message)?,
        })
    }
    /// Returns false, changing nothing, if the message is no longer a draft.
    pub fn save_draft(&self, id: i64, draft: Draft) -> Res<bool> {
        Ok(self.store.save_draft(id, &draft.into())?)
    }
    /// Moves a draft to another account, for a new From address. Attachments move along.
    pub fn move_draft(&self, id: i64, account: i64) -> Res<bool> {
        Ok(self.store.move_draft(id, account)?)
    }
    pub fn add_file(&self, draft: i64, name: String, mime: String, content_id: Option<String>, data: Vec<u8>) -> Res<Option<i64>> {
        Ok(self.store.add_file(draft, &File { name, mime, content_id, data })?)
    }
    pub fn remove_file(&self, file: i64) -> Res<bool> {
        Ok(self.store.remove_file(file)?)
    }
    pub fn draft_files(&self, draft: i64) -> Res<Vec<DraftFile>> {
        let l = self.store.file_list(draft)?.into_iter();
        Ok(l.map(|f| DraftFile { id: f.id, name: f.name, mime: f.mime, content_id: f.content_id, size: f.size }).collect())
    }
    pub fn draft_file_data(&self, file: i64) -> Res<Option<Vec<u8>>> {
        Ok(self.store.file_data(file)?)
    }

    // ---- Sending ----

    pub fn send(&self, id: i64, at: i64) -> Res<()> {
        Ok(self.store.send(id, at)?)
    }
    pub fn outgoing(&self, id: i64) -> Res<Option<Outgoing>> {
        Ok(self.store.outgoing(id)?.map(Into::into))
    }
    /// Everything not yet confirmed as sent, drafts included.
    pub fn outbox(&self) -> Res<Vec<Outgoing>> {
        let mut out = vec![];
        for (account, ..) in self.store.accounts()? {
            out.extend(self.store.outbox(account, now_ms())?.into_iter().map(Into::into));
        }
        Ok(out)
    }
    /// Sends at another time, or right away, without opening the message.
    pub fn reschedule(&self, id: i64, at: i64) -> Res<bool> {
        Ok(self.store.reschedule(id, at)?)
    }
    pub fn take_back(&self, id: i64) -> Res<TakenBack> {
        Ok(self.store.take_back(id)?.into())
    }
    pub fn discard(&self, id: i64) -> Res<TakenBack> {
        Ok(self.store.discard(id)?.into())
    }
    pub fn copy_to_draft(&self, id: i64) -> Res<Option<i64>> {
        Ok(self.store.copy_to_draft(id)?)
    }
    pub fn send_again(&self, id: i64) -> Res<bool> {
        Ok(self.store.send_again(id)?)
    }
    pub fn mark_sent(&self, id: i64) -> Res<bool> {
        Ok(self.store.mark_sent(id)?)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Core {
    /// Downloads an attachment completely, or says why it could not.
    pub async fn download(&self, account: i64, attachment: i64) -> Res<()> {
        let s = self.sessions.lock().unwrap().get(&account).cloned().ok_or_else(|| failed("This account is not signed in."))?;
        self.runtime.spawn(async move { s.download(attachment).await }).await.map_err(failed)?.map_err(failed)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Core {
    /// Copies a message's attachments into a draft, downloading them first if needed. For a reply, only
    /// the pictures inside the text. Files that are already there are left alone.
    pub async fn copy_attachments(&self, message: i64, draft: i64, only_inline: bool) -> Res<()> {
        let Some(account) = self.store.conversation(message)?.into_iter().find(|m| m.id == message).map(|m| m.account) else {
            return Err(failed("The message is no longer there."));
        };
        let mut there = self.store.file_list(draft)?;
        'next: for a in self.store.attachments(message)? {
            let content_id = a.content_id.filter(|_| a.mime.starts_with("image/"));
            if only_inline && content_id.is_none() {
                continue;
            }
            if !a.ready {
                self.download(account, a.id).await?;
            }
            let data = self.store.attachment_data(a.id)?.ok_or_else(|| failed("The attachment could not be read."))?;
            // Two files can have the same name, so only the contents tell. Each file there counts for one.
            for i in 0..there.len() {
                let f = &there[i];
                if f.content_id == content_id
                    && f.name == a.name
                    && f.size == data.len() as i64
                    && self.store.file_data(f.id)?.as_ref() == Some(&data)
                {
                    there.remove(i);
                    continue 'next;
                }
            }
            if self.store.add_file(draft, &File { name: a.name, mime: a.mime, content_id, data })?.is_none() {
                // Nothing is missing in a draft that was thrown away.
                return if self.store.outgoing(draft)?.is_none() { Ok(()) } else { Err(failed("The message is no longer a draft.")) };
            }
        }
        Ok(())
    }
}

fn attachment(a: store::AttachmentInfo) -> Attachment {
    Attachment { id: a.id, name: a.name, mime: a.mime, content_id: a.content_id, size: a.size, ready: a.ready, error: a.error }
}

/// Reads what a person typed or pasted into an address field.
#[uniffi::export]
pub fn read_addresses(text: String) -> Vec<Address> {
    all(compose::addresses(&text))
}

/// Asks the database a few times a second whether anything was committed. It costs almost nothing and
/// cannot miss a change, whichever part of the core made it.
fn watch(store: Weak<Store>, listener: Box<dyn Listener>) {
    let work = move || {
        let mut last = None;
        while let Some(s) = store.upgrade() {
            let now = s.version().ok();
            drop(s);
            if now.is_some() && now != last {
                last = now;
                listener.changed();
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    std::thread::Builder::new().name("inwatch-watch".into()).spawn(work).expect("a thread");
}

impl Core {
    /// Deletes what is left of removed accounts, also after a crash.
    fn finish_removals(&self) {
        let st = Arc::downgrade(&self.store);
        let work = move || {
            let next = || st.upgrade().and_then(|s| s.leaving().ok()).and_then(|l| l.first().copied());
            while let Some(a) = next() {
                loop {
                    let Some(s) = st.upgrade() else { return };
                    match s.leave_some(a) {
                        Ok(true) => {}
                        Ok(false) => break,
                        // It goes on at the next start.
                        Err(_) => return,
                    }
                    drop(s);
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let _ = std::thread::Builder::new().name("inwatch-remove".into()).spawn(work);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, uniffi::Enum)]
pub enum OnlyHereKind {
    Draft,
    Unsent,
    MailChange,
    CalendarChange,
    Rule,
    Snooze,
    Signature,
}
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct OnlyHere {
    pub kind: OnlyHereKind,
    /// Different after every edit.
    pub key: String,
    /// For drafts and unsent messages.
    pub outgoing: Option<i64>,
    pub title: String,
}
impl From<leaving::OnlyHere> for OnlyHere {
    fn from(o: leaving::OnlyHere) -> Self {
        let kind = match o.kind {
            leaving::Kind::Draft => OnlyHereKind::Draft,
            leaving::Kind::Unsent => OnlyHereKind::Unsent,
            leaving::Kind::MailChange => OnlyHereKind::MailChange,
            leaving::Kind::CalendarChange => OnlyHereKind::CalendarChange,
            leaving::Kind::Rule => OnlyHereKind::Rule,
            leaving::Kind::Snooze => OnlyHereKind::Snooze,
            leaving::Kind::Signature => OnlyHereKind::Signature,
        };
        OnlyHere { kind, key: o.key, outgoing: o.outgoing, title: o.title }
    }
}

/// One word of a message read aloud. Positions count UTF-16 units of the text that was given.
#[derive(uniffi::Record)]
pub struct SpokenWord {
    pub start: u32,
    pub end: u32,
    /// For voices that read figures by themselves. Empty if nothing is said.
    pub text: String,
    /// In plain English words.
    pub spelled: String,
}
#[derive(uniffi::Record)]
pub struct SpokenPhrase {
    pub words: Vec<SpokenWord>,
    pub ends_paragraph: bool,
}
/// Splits a message's text into what is read aloud, one phrase at a time.
#[uniffi::export]
pub fn spoken_phrases(text: String) -> Vec<SpokenPhrase> {
    let word = |w: speech::Word| SpokenWord { start: w.start, end: w.end, text: w.text, spelled: w.spelled };
    speech::phrases(&text)
        .into_iter()
        .map(|p| SpokenPhrase { words: p.words.into_iter().map(word).collect(), ends_paragraph: p.ends_paragraph })
        .collect()
}

// ---- Offering times in a message ----

#[derive(Clone, Copy, uniffi::Record)]
pub struct Block {
    pub start: i64,
    pub end: i64,
}
impl From<Block> for availability::Block {
    fn from(b: Block) -> Self {
        availability::Block { start: b.start, end: b.end }
    }
}
impl From<availability::Block> for Block {
    fn from(b: availability::Block) -> Self {
        Block { start: b.start, end: b.end }
    }
}

#[derive(uniffi::Record)]
pub struct OfferZone {
    pub id: String,
    pub name: String,
}

#[derive(uniffi::Record)]
pub struct Offer {
    pub html: String,
    pub text: String,
}

/// An event, as far as someone choosing a time needs it.
#[derive(uniffi::Record)]
pub struct Booked {
    pub account: i64,
    pub title: String,
    pub time: Block,
    pub all_day: bool,
    /// Whether the person is busy with it. Free and declined events are not.
    pub takes_time: bool,
    pub tentative: bool,
    /// Declined or called off, but still on the calendar.
    pub off: bool,
}

#[derive(uniffi::Record)]
pub struct Agenda {
    pub events: Vec<Booked>,
    /// Accounts without any calendar here, whose events are therefore missing.
    pub missing: Vec<i64>,
    /// Accounts whose calendar cannot be read right now, so what is here may be old.
    pub stale: Vec<i64>,
    /// False while some of these dates are still on their way.
    pub complete: bool,
}

#[uniffi::export]
impl Core {
    /// Everything on the shown calendars that touches this time, in all accounts. `zone` is a name such as
    /// "Europe/London" and decides when whole days begin.
    pub fn agenda(&self, time: Block, zone: String) -> Res<Agenda> {
        let tz = jiff::tz::TimeZone::get(&zone).map_err(failed)?;
        let day = |ms: i64| Ok::<_, CoreError>(tz.to_datetime(jiff::Timestamp::from_millisecond(ms).map_err(failed)?).date());
        let complete = self.store.want_dates(time.start, time.end)?;
        let items = self.store.agenda(day(time.start)?, day(time.end)?.tomorrow().map_err(failed)?, &zone)?;
        let events = items.into_iter().filter(|i| i.starts < time.end && i.ends > time.start).map(|i| Booked {
            account: i.account,
            time: Block { start: i.starts, end: i.ends },
            all_day: i.days.is_some(),
            takes_time: i.takes_time(),
            tentative: i.fields.busy == inwatch_core::calendar::Busy::Tentative
                || i.my_answer == Some(inwatch_core::calendar::Answer::Tentative),
            off: i.called_off || i.my_answer == Some(inwatch_core::calendar::Answer::Declined),
            title: i.fields.title,
        });
        let events = events.collect();
        let calendars = self.store.calendars()?;
        let (mut missing, mut stale) = (vec![], vec![]);
        for (a, ..) in self.store.accounts()? {
            if !calendars.iter().any(|c| c.account == a) {
                missing.push(a);
            } else if self.store.calendar_status(a)?.problem.is_some() {
                stale.push(a);
            }
        }
        Ok(Agenda { events, missing, stale, complete })
    }
}

/// In order, joined where they touch, and without those that are over.
#[uniffi::export]
pub fn tidy_times(times: Vec<Block>, now: i64) -> Vec<Block> {
    all(availability::tidy(&all(times), now))
}
#[uniffi::export]
pub fn write_times(times: Vec<Block>, zones: Vec<OfferZone>, clock24: bool, day_first: bool, now: i64) -> Res<Offer> {
    let zones: Vec<_> = zones.into_iter().map(|z| availability::Zone { id: z.id, name: z.name }).collect();
    let w = availability::write(&all(times), &zones, availability::Style { clock24, day_first }, now)
        .map_err(|p| CoreError::Correct { reason: p.to_string() })?;
    Ok(Offer { html: w.html, text: w.text })
}
