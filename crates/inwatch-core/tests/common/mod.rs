//! Helpers shared by the tests.
#![allow(dead_code)]
use fake_gmail::Server;
use inwatch_core::{
    auth::{App, Tokens},
    google::{Gmail, GmailChanger, GmailRules, GmailSender},
    graph::Graph,
    imap::{Host, Imap, ImapChanger, ImapSender, Security, Settings},
    microsoft::{Outlook, OutlookChanger, OutlookRules, OutlookSender},
    provider::*,
    rules::{Remote, Rule},
    search::Search,
    store::{Key, Store},
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

pub const KEY: [u8; 32] = [7; 32];
/// GitHub's Windows machines are small. What must happen stays the same there, but gets more time.
pub const SLOW: u32 = if cfg!(windows) { 4 } else { 1 };
pub const DEADLINE: Duration = Duration::from_millis(400 * SLOW as u64);

/// Many servers and databases are open at once. macOS allows a program 256 files unless it asks for more.
fn allow_many_files() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, getrlimit, setrlimit};
        // More than this is refused on a Mac, even where the limit is called unlimited.
        const WANTED: u64 = 10_240;
        let mut l = getrlimit(Resource::Nofile);
        if l.current.is_some_and(|n| n < WANTED) {
            l.current = Some(l.maximum.map_or(WANTED, |m| m.min(WANTED)));
            // Where it is refused, a test that needs more says so itself.
            let _ = setrlimit(Resource::Nofile, l);
        }
    }
}

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(name: &str) -> Self {
        allow_many_files();
        let p = std::env::temp_dir().join(format!("inwatch-sync-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    pub fn db(&self) -> PathBuf {
        self.0.join("mail.db")
    }
    pub fn store(&self) -> Arc<Store> {
        Arc::new(Store::open(&self.db(), &Key(KEY)).unwrap())
    }
    /// Direct write access, to damage the local copy on purpose.
    pub fn damage(&self, sql: &str) {
        let db = rusqlite::Connection::open(self.db()).unwrap();
        db.busy_timeout(Duration::from_secs(10)).unwrap();
        db.execute_batch(&format!("PRAGMA key = \"x'{}'\"; PRAGMA foreign_keys=ON; {sql}", "07".repeat(32))).unwrap();
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn app(url: &str) -> App {
    App {
        client_id: "app".into(),
        client_secret: Some("public".into()),
        auth_url: format!("{url}/auth"),
        token_url: format!("{url}/token"),
    }
}
pub fn gmail(url: &str) -> Gmail {
    Gmail::at(url, Tokens::new(app(url), "refresh-1".into(), DEADLINE), DEADLINE, 1_000_000_000)
}

/// Every mail service has to pass the same tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gmail,
    Microsoft,
    /// Any other service. This one behaves like iCloud; `imap.rs` tests the other sorts.
    Imap,
}
impl Kind {
    pub fn of(s: &Server) -> Self {
        let m = s.lock();
        if m.imap.is_some() {
            Kind::Imap
        } else if m.microsoft {
            Kind::Microsoft
        } else {
            Kind::Gmail
        }
    }
    pub async fn start(self, messages: u64) -> Server {
        allow_many_files();
        match self {
            Kind::Gmail => fake_gmail::start(messages).await,
            Kind::Microsoft => fake_gmail::start_graph(messages).await,
            Kind::Imap => fake_gmail::imap::start(messages, fake_gmail::imap::Offers::ICLOUD).await,
        }
    }
    pub fn dir(self, name: &str) -> Dir {
        Dir::new(&format!("{name}-{self:?}"))
    }
    /// Reads mail. `per_minute` is the service's limit in its own units.
    pub fn reader(self, url: &str, per_minute: u32) -> Mail {
        self.reader_with(url, per_minute, DEADLINE)
    }
    pub fn reader_with(self, url: &str, per_minute: u32, deadline: Duration) -> Mail {
        let t = Tokens::new(app(url), "refresh-1".into(), deadline);
        match self {
            Kind::Gmail => Mail::Gmail(Gmail::at(url, t, deadline, per_minute)),
            Kind::Microsoft => Mail::Microsoft(Outlook::with(Graph::at(url, t, deadline, per_minute))),
            Kind::Imap => Mail::Imap(Imap::with(settings(url), "refresh-1".into(), deadline)),
        }
    }
    /// One of the labels that the person made, `Label_<n>` on the server.
    pub fn tag(self, n: u64) -> String {
        match self {
            Kind::Gmail => format!("Label_{n}"),
            Kind::Microsoft => format!("category:Project {n}"),
            Kind::Imap => format!("category:Label_{n}"),
        }
    }
    /// As accounts are stored.
    pub fn provider(self) -> &'static str {
        match self {
            Kind::Gmail => "google",
            Kind::Microsoft => "microsoft",
            Kind::Imap => "imap",
        }
    }
    /// The service's real limit.
    pub fn quota(self) -> u32 {
        if self == Kind::Gmail { 6000 } else { 1000 }
    }
    /// What the program that a test kills needs to know.
    pub fn worker(self, test: &str, s: &Server, d: &Dir) -> Worker {
        let c = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("INWATCH_WORKER", format!("{self:?} {} {}", s.url, d.db().display()))
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        Worker(c)
    }
    /// The same, read by that program: the service, its address and the database.
    pub fn from_worker() -> Option<(Self, String, PathBuf)> {
        let v = std::env::var("INWATCH_WORKER").ok()?;
        let mut v = v.splitn(3, ' ');
        let k = match v.next()? {
            "Gmail" => Kind::Gmail,
            "Microsoft" => Kind::Microsoft,
            _ => Kind::Imap,
        };
        Some((k, v.next()?.into(), v.next()?.into()))
    }
}
/// How to reach the fake mail service at `imap://127.0.0.1:<port>/<port for sending>`.
pub fn settings(url: &str) -> Settings {
    let (imap, smtp) = url.trim_start_matches("imap://127.0.0.1:").split_once('/').unwrap();
    let at = |p: &str| Host { name: "127.0.0.1".into(), port: p.parse().unwrap(), security: Security::None, user: "me@example.com".into() };
    let aliases = vec!["support@example.com".into()];
    Settings { address: "me@example.com".into(), imap: at(imap), smtp: at(smtp), aliases, ..Settings::default() }
}
pub fn mail(s: &Server) -> Mail {
    Kind::of(s).reader(&s.url, 1_000_000_000)
}

#[allow(clippy::large_enum_variant)]
pub enum Mail {
    Gmail(Gmail),
    Microsoft(Outlook),
    Imap(Imap),
}
#[allow(clippy::large_enum_variant)]
pub enum MailChanger {
    Gmail(GmailChanger),
    Microsoft(OutlookChanger),
    Imap(ImapChanger),
}
#[allow(clippy::large_enum_variant)]
pub enum MailRules {
    Gmail(GmailRules),
    Microsoft(OutlookRules),
}
pub enum Sender {
    Gmail(GmailSender),
    Microsoft(OutlookSender),
    Imap(ImapSender),
}
impl Mail {
    pub fn changer(&self, tokens: Tokens) -> MailChanger {
        match self {
            Mail::Gmail(g) => MailChanger::Gmail(g.changer(tokens)),
            Mail::Microsoft(o) => MailChanger::Microsoft(o.changer(tokens)),
            Mail::Imap(i) => MailChanger::Imap(i.changer()),
        }
    }
    pub fn rules(&self, tokens: Tokens) -> MailRules {
        match self {
            Mail::Gmail(g) => MailRules::Gmail(g.rules(tokens)),
            Mail::Microsoft(o) => MailRules::Microsoft(o.rules(tokens)),
            Mail::Imap(_) => panic!("rules for these accounts run in InWatch"),
        }
    }
    pub fn sender(&self, url: &str, refresh: &str) -> Sender {
        let t = Tokens::new(app(url), refresh.into(), DEADLINE);
        match self {
            Mail::Gmail(g) => Sender::Gmail(g.sender(t)),
            Mail::Microsoft(o) => Sender::Microsoft(o.sender(t).with_aliases(true)),
            Mail::Imap(_) => Sender::Imap(Imap::with(settings(url), refresh.into(), DEADLINE).sender()),
        }
    }
}
macro_rules! each {
    ($me:ident, $kind:ident, $p:ident => $e:expr) => {
        match $me {
            $kind::Gmail($p) => $e,
            $kind::Microsoft($p) => $e,
            $kind::Imap($p) => $e,
        }
    };
}
impl MailProvider for Mail {
    fn resting(&self) -> Option<bool> {
        each!(self, Mail, p => p.resting())
    }
    async fn position(&self) -> Result<Position> {
        each!(self, Mail, p => p.position().await)
    }
    async fn labels(&self) -> Result<Vec<Label>> {
        each!(self, Mail, p => p.labels().await)
    }
    async fn list(&self, label: Option<&str>, page: Option<&str>) -> Result<Page> {
        each!(self, Mail, p => p.list(label, page).await)
    }
    async fn changes(&self, since: &Position) -> Result<Changes> {
        each!(self, Mail, p => p.changes(since).await)
    }
    async fn header(&self, id: &str, pr: Priority) -> Result<Header> {
        each!(self, Mail, p => p.header(id, pr).await)
    }
    async fn content(&self, id: &str, pr: Priority) -> Result<Content> {
        each!(self, Mail, p => p.content(id, pr).await)
    }
    async fn attachment(&self, message: &str, id: &str, pr: Priority) -> Result<Vec<u8>> {
        each!(self, Mail, p => p.attachment(message, id, pr).await)
    }
    async fn search(&self, q: &Search, most: usize) -> Result<Option<Vec<String>>> {
        each!(self, Mail, p => p.search(q, most).await)
    }
    fn not_needed(&self, ids: &[String]) {
        each!(self, Mail, p => p.not_needed(ids))
    }
    fn exact_sizes(&self) -> bool {
        each!(self, Mail, p => p.exact_sizes())
    }
    fn waiting_for_quota(&self) -> bool {
        each!(self, Mail, p => p.waiting_for_quota())
    }
}
impl ChangeProvider for MailChanger {
    const MOST: usize = GmailChanger::MOST;
    async fn change(&self, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
        each!(self, MailChanger, p => p.change(ids, add, remove).await)
    }
    fn moved<E>(&self, tell: impl FnOnce(&[(String, String)]) -> std::result::Result<(), E>) -> std::result::Result<(), E> {
        each!(self, MailChanger, p => p.moved(tell))
    }
}
macro_rules! ruling {
    ($me:ident, $p:ident => $e:expr) => {
        match $me {
            MailRules::Gmail($p) => $e,
            MailRules::Microsoft($p) => $e,
        }
    };
}
impl RuleProvider for MailRules {
    async fn rules(&self) -> Result<Vec<Remote>> {
        ruling!(self, p => p.rules().await)
    }
    async fn create_rule(&self, r: &Rule, instead_of: Option<&str>) -> Result<String> {
        ruling!(self, p => p.create_rule(r, instead_of).await)
    }
    async fn delete_rule(&self, id: &str) -> Result<()> {
        ruling!(self, p => p.delete_rule(id).await)
    }
}
impl SendProvider for Sender {
    async fn identities(&self) -> Result<Vec<Identity>> {
        each!(self, Sender, p => p.identities().await)
    }
    async fn save_draft(&self, raw: &[u8], thread: Option<&str>) -> Result<String> {
        each!(self, Sender, p => p.save_draft(raw, thread).await)
    }
    async fn send_draft(&self, draft: &str) -> Result<String> {
        each!(self, Sender, p => p.send_draft(draft).await)
    }
    async fn draft_exists(&self, draft: &str) -> Result<bool> {
        each!(self, Sender, p => p.draft_exists(draft).await)
    }
    async fn delete_draft(&self, draft: &str) -> Result<()> {
        each!(self, Sender, p => p.delete_draft(draft).await)
    }
    async fn find_drafts(&self, message_id: &str) -> Result<Vec<String>> {
        each!(self, Sender, p => p.find_drafts(message_id).await)
    }
    async fn clear_drafts(&self, message_id: &str) -> Result<()> {
        each!(self, Sender, p => p.clear_drafts(message_id).await)
    }
    async fn find_sent(&self, message_id: &str, draft: Option<&str>) -> Result<Option<String>> {
        each!(self, Sender, p => p.find_sent(message_id, draft).await)
    }
    async fn is_sent(&self, id: &str) -> Result<bool> {
        each!(self, Sender, p => p.is_sent(id).await)
    }
    async fn file_sent(&self, draft: &str) -> Result<()> {
        each!(self, Sender, p => p.file_sent(draft).await)
    }
}

/// Runs each test once for every service.
#[macro_export]
macro_rules! for_every_service {
    // Only those with rules of their own.
    (with_rules: $($test:ident),* $(,)?) => {
        mod gmail_rules {
            $(#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
            async fn $test() { super::$test($crate::common::Kind::Gmail).await })*
        }
        mod microsoft_rules {
            $(#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
            async fn $test() { super::$test($crate::common::Kind::Microsoft).await })*
        }
    };
    ($($(#[$m:meta])* $test:ident),* $(,)?) => {
        mod gmail {
            $($(#[$m])* #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
            async fn $test() { super::$test($crate::common::Kind::Gmail).await })*
        }
        mod microsoft {
            $($(#[$m])* #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
            async fn $test() { super::$test($crate::common::Kind::Microsoft).await })*
        }
        mod imap {
            $($(#[$m])* #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
            async fn $test() { super::$test($crate::common::Kind::Imap).await })*
        }
    };
}
/// A sign-in that may read, send and change, as the app uses.
pub fn full(url: &str) -> Tokens {
    Tokens::new(app(url), "refresh-3".into(), DEADLINE)
}
pub async fn until(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < limit * SLOW, "still waiting: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
/// Stops with the test, even one that fails. A leftover would keep the whole test run waiting.
pub struct Worker(pub std::process::Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub const SOON: Duration = Duration::from_secs(20);
