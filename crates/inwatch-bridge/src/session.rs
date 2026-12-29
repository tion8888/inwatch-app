//! One signed-in account at work. Adding a mail service here means writing one more function like [`google`].
use inwatch_core::{
    auth::{App, Tokens},
    calendar::{
        CalendarProvider,
        caldav::CaldavCalendar,
        google::GoogleCalendar,
        microsoft::MicrosoftCalendar,
        sync::{self as calendars, CalendarEngine},
    },
    changes::{self, Changer},
    google::Gmail,
    graph::Graph,
    imap::{Imap, Settings},
    microsoft::Outlook,
    outbox::{self, Outbox},
    provider::{ChangeProvider, MailProvider, RuleProvider, SendProvider},
    rule_work::{self, RuleSync},
    search::Search,
    store::Store,
    sync::{self, Engine},
};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

type Wait<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

type Asked<'a> = Pin<Box<dyn Future<Output = Result<Option<Vec<i64>>, String>> + Send + 'a>>;

/// What the window can ask of an account, whichever service it is with.
pub trait Session: Send + Sync {
    fn check_now(&self);
    /// The person waits for the text of a message.
    fn look(&self);
    fn try_sending_now(&self);
    fn download(&self, attachment: i64) -> Wait<'_>;
    /// What the service finds, newest first. Nothing if it cannot search.
    fn search(&self, q: Search, most: usize) -> Asked<'_>;
}

struct Parts<R, S, C> {
    sync: Engine<R>,
    outbox: Outbox<S>,
    _changer: Changer,
    /// Nothing where the account has no calendars.
    calendars: Option<CalendarEngine<C>>,
    /// Nothing where the service has no rules. They all run in InWatch then.
    _rules: Option<RuleSync>,
}
impl<R: MailProvider, S: SendProvider, C: CalendarProvider> Session for Parts<R, S, C> {
    fn check_now(&self) {
        self.sync.check_now();
        if let Some(c) = &self.calendars {
            c.check_now();
        }
    }
    fn look(&self) {
        self.sync.look();
    }
    fn try_sending_now(&self) {
        let _ = self.outbox.try_now();
    }
    fn download(&self, attachment: i64) -> Wait<'_> {
        Box::pin(self.sync.download_attachment(attachment))
    }
    fn search(&self, q: Search, most: usize) -> Asked<'_> {
        Box::pin(async move { self.sync.search_server(&q, most).await })
    }
}

/// Starts everything one account needs. Call it inside the Tokio runtime.
fn start(
    st: &Arc<Store>,
    account: i64,
    read: impl MailProvider,
    send: impl SendProvider,
    change: impl ChangeProvider,
    calendar: impl CalendarProvider,
    rules: impl RuleProvider,
) -> Arc<dyn Session> {
    Arc::new(Parts {
        sync: Engine::start(st.clone(), account, read, sync::Config::default()),
        outbox: Outbox::start(st.clone(), account, send, outbox::Config::default()),
        _changer: Changer::start(st.clone(), account, change, changes::Config::default()),
        calendars: Some(CalendarEngine::start(st.clone(), account, calendar, calendars::Config::default())),
        _rules: Some(RuleSync::start(st.clone(), account, rules, rule_work::Config::default())),
    })
}

const DEADLINE: Duration = Duration::from_secs(30);

pub fn gmail(app: &App, refresh: &str, server: Option<&str>) -> Gmail {
    let t = Tokens::new(app.clone(), refresh.into(), DEADLINE);
    match server {
        // The test server has no speed limit, unless the test says that it does.
        Some(s) => {
            let limit = std::env::var("INWATCH_DEMO_PER_MINUTE").ok().and_then(|n| n.parse().ok());
            Gmail::at(s, t, DEADLINE, limit.unwrap_or(1_000_000_000))
        }
        None => Gmail::new(t),
    }
}
pub fn google(st: &Arc<Store>, account: i64, app: &App, refresh: &str, server: Option<&str>, calendars: Option<&str>) -> Arc<dyn Session> {
    let t = || Tokens::new(app.clone(), refresh.into(), DEADLINE);
    let g = gmail(app, refresh, server);
    let (send, change, rules) = (g.sender(t()), g.changer(t()), g.rules(t()));
    let calendar = match calendars.or(server) {
        Some(s) => GoogleCalendar::at(s, t(), DEADLINE, 1_000_000_000),
        None => GoogleCalendar::new(t()),
    };
    start(st, account, g, send, change, calendar, rules)
}

/// Told when the service replaces an account's lasting sign-in.
pub type Keep = Arc<dyn Fn(&str) + Send + Sync>;

/// InWatch's registration at Microsoft. A test server takes the place of Microsoft's sign-in too.
pub fn microsoft_app(client_id: &str, server: Option<&str>) -> App {
    let mut app = App::microsoft(client_id);
    if let Some(s) = server {
        (app.auth_url, app.token_url) = (format!("{s}/auth"), format!("{s}/token"));
    }
    app
}
fn graph(t: Tokens, server: Option<&str>) -> Graph {
    match server {
        Some(s) => Graph::at(s, t, DEADLINE, 1_000_000_000),
        None => Graph::new(t),
    }
}
pub async fn microsoft_address(app: &App, refresh: &str, server: Option<&str>) -> inwatch_core::provider::Result<String> {
    graph(Tokens::new(app.clone(), refresh.into(), DEADLINE), server).address().await
}
pub fn microsoft(
    st: &Arc<Store>,
    account: i64,
    app: &App,
    refresh: &str,
    server: Option<&str>,
    calendars: Option<&str>,
    keep: Keep,
) -> Arc<dyn Session> {
    let t = || {
        let keep = keep.clone();
        Tokens::new(app.clone(), refresh.into(), DEADLINE).keeping(move |new| keep(new))
    };
    let o = Outlook::with(graph(t(), server));
    let (send, change, rules) = (o.sender(t()), o.changer(t()), o.rules(t()));
    let calendar = match calendars {
        Some(s) => graph(t(), Some(s)),
        None => o.graph().beside(t()), // Both together may make only so many requests.
    };
    start(st, account, o, send, change, MicrosoftCalendar::new(calendar), rules)
}

/// An account at any service that speaks IMAP, SMTP and perhaps CalDAV.
pub fn imap(st: &Arc<Store>, account: i64, settings: Settings, password: &str) -> Arc<dyn Session> {
    let calendar = CaldavCalendar::new(&settings, password);
    let i = Imap::new(settings, password.into());
    Arc::new(Parts {
        outbox: Outbox::start(st.clone(), account, i.sender(), outbox::Config::default()),
        _changer: Changer::start(st.clone(), account, i.changer(), changes::Config::default()),
        sync: Engine::start(st.clone(), account, i, sync::Config::default()),
        calendars: calendar.map(|c| CalendarEngine::start(st.clone(), account, c, calendars::Config::default())),
        _rules: None,
    })
}
