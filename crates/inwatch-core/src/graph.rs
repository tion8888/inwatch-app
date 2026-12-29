//! The connection to Microsoft Graph, shared by mail and calendar.
//!
//! Microsoft limits each mailbox as a whole, so everything that talks to one mailbox must share one
//! limit. Start with [`Graph::new`] and make the others with [`Graph::beside`].
use crate::{
    auth::{Tokens, http_client, upload_client},
    google::connection,
    limit::{Limiter, Refusal},
    provider::{Error, Priority, Result},
};
pub use reqwest::Method;
use serde_json::Value;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

const LIVE: &str = "https://graph.microsoft.com";
/// Microsoft allows 10,000 requests in 10 minutes for one mailbox.
const PER_MINUTE: u32 = 1000;

/// What one mailbox may use at a time.
struct Limits {
    rate: Limiter,
    busy: Mutex<usize>,
    freed: Notify,
    waiting: AtomicUsize,
}

/// One of the four requests that may run at once.
struct Slot<'a>(&'a Limits);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap() -= 1;
        self.0.freed.notify_waiters();
    }
}

impl Limits {
    /// Microsoft allows four requests at once. One is always kept free for sending and one more for
    /// new mail, so requests that hang cannot hold those up.
    async fn slot(&self, p: Priority) -> Slot<'_> {
        let most = match p {
            Priority::Send => 4,
            Priority::Urgent => 3,
            Priority::Recent | Priority::Background => 2,
        };
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let _w = Waiting(&self.waiting);
        loop {
            let mut freed = std::pin::pin!(self.freed.notified());
            freed.as_mut().enable(); // From here on, no slot can become free unnoticed.
            {
                let mut n = self.busy.lock().unwrap();
                if *n < most {
                    *n += 1;
                    return Slot(self);
                }
            }
            freed.await;
        }
    }
}

/// Requests to one mailbox. Failures come back as [`Error`]: 410 and unusable sync tokens as
/// `PositionRejected`, a conflicting change as `Server(409)` or `Server(412)`.
pub struct Graph {
    http: reqwest::Client,
    server: String,
    tokens: Tokens,
    limits: Arc<Limits>,
    pub(crate) deadline: Duration,
    refusal: Mutex<Option<String>>,
}

/// A request being put together.
pub struct Call<'a> {
    graph: &'a Graph,
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(&'static str, String)>,
    prefer: String,
    body: Option<Vec<u8>>,
    priority: Priority,
    deadline: Duration,
}

impl Graph {
    pub fn new(tokens: Tokens) -> Self {
        Self::at(LIVE, tokens, Duration::from_secs(30), PER_MINUTE)
    }
    /// For tests against a local server.
    pub fn at(server: &str, tokens: Tokens, deadline: Duration, per_minute: u32) -> Self {
        let limits = Limits { rate: Limiter::new(per_minute), busy: Mutex::new(0), freed: Notify::new(), waiting: AtomicUsize::new(0) };
        Graph { http: http_client(deadline), server: server.into(), tokens, limits: Arc::new(limits), deadline, refusal: Mutex::default() }
    }
    /// Another connection to the same mailbox, with its own sign-in check. They share only the limits.
    pub fn beside(&self, tokens: Tokens) -> Self {
        let Graph { server, limits, deadline, .. } = self;
        Graph {
            http: upload_client(*deadline),
            server: server.clone(),
            tokens,
            limits: limits.clone(),
            deadline: *deadline,
            refusal: Mutex::default(),
        }
    }

    /// `path` comes after `/v1.0/`, such as `me/messages`, or is a complete link from an earlier answer.
    pub fn call(&self, method: Method, path: &str, priority: Priority) -> Call<'_> {
        Call {
            graph: self,
            method,
            path: path.into(),
            query: vec![],
            headers: vec![],
            // Ordinary IDs change when an item moves to another folder.
            prefer: "IdType=\"ImmutableId\"".into(),
            body: None,
            priority,
            deadline: self.deadline,
        }
    }
    pub fn get(&self, path: &str, priority: Priority) -> Call<'_> {
        self.call(Method::GET, path, priority)
    }
    /// True while a request waits its turn.
    pub fn is_waiting(&self) -> bool {
        self.limits.rate.is_waiting() || self.limits.waiting.load(Ordering::Relaxed) > 0
    }

    pub fn is_resting(&self) -> bool {
        self.limits.rate.is_resting()
    }

    /// Why Microsoft last turned a request down, in its own words. For finding faults, not for the person.
    pub fn last_refusal(&self) -> Option<String> {
        self.refusal.lock().unwrap().clone()
    }

    /// The address of the signed-in account.
    pub async fn address(&self) -> Result<String> {
        let v = self.get("me", Priority::Urgent).query("$select", "mail,userPrincipalName").json().await?;
        let a = v["mail"].as_str().filter(|a| !a.is_empty()).or(v["userPrincipalName"].as_str());
        a.map(str::to_string).ok_or(Error::BadAnswer("no address".into()))
    }

    /// Sends one piece of a large file to the address Microsoft gave for it. That address is itself the
    /// permission, so the sign-in is not included.
    pub(crate) async fn upload(&self, to: &str, piece: &[u8], start: usize, total: usize) -> Result<()> {
        if !to.starts_with("https://") && !self.is_ours(to) {
            return Err(Error::BadAnswer("an unsafe upload address".into()));
        }
        let _slot = self.limits.slot(Priority::Send).await;
        if !self.limits.rate.acquire(1, Priority::Send).await {
            return Err(Error::RateLimited);
        }
        let range = format!("bytes {start}-{}/{total}", start + piece.len() - 1);
        let r = self.http.put(to).header("content-range", range).header("content-type", "application/octet-stream");
        let r = r.body(piece.to_vec()).timeout(self.deadline + slow(piece.len())).send().await.map_err(connection)?;
        self.judge(r, Priority::Send).await.map(drop)
    }
    fn is_ours(&self, url: &str) -> bool {
        url.strip_prefix(&self.server).is_some_and(|r| r.starts_with('/'))
    }

    /// Turns a failed answer into an error.
    async fn judge(&self, r: reqwest::Response, p: Priority) -> Result<reqwest::Response> {
        if r.status().is_success() {
            self.limits.rate.accepted();
            return Ok(r);
        }
        let status = r.status().as_u16();
        let wait = r.headers().get("retry-after").and_then(|h| h.to_str().ok()?.parse().ok()).map(Duration::from_secs);
        let body: Value = r.json().await.unwrap_or_default();
        let e = &body["error"];
        let code = e["code"].as_str().unwrap_or("no reason given");
        let why = format!("{status} {code}: {}", e["message"].as_str().unwrap_or(""));
        *self.refusal.lock().unwrap() = Some(why.chars().take(400).collect());
        let is = |l: &[&str]| l.iter().any(|c| c.eq_ignore_ascii_case(code));
        if status == 429 || (status == 503 && wait.is_some()) {
            self.limits.rate.refused(wait.map_or(Refusal::Unknown, Refusal::For));
        }
        Err(match status {
            429 => Error::RateLimited,
            401 => Error::SignIn("the service rejected the sign-in".into()),
            410 => Error::PositionRejected,
            400..500 if is(&["syncStateNotFound", "syncStateInvalid", "resyncRequired", "ErrorInvalidSyncStateData"]) => {
                Error::PositionRejected
            }
            // It comes with status 500, and asking again never helps.
            _ if is(&["ErrorExceededFindCountLimit"]) => Error::TooMany,
            _ if is(&["MailboxNotEnabledForRESTAPI", "MailboxNotHostedInExchangeOnline", "ErrorNonExistentMailbox"]) => {
                Error::Denied("this account has no mailbox at Microsoft".into())
            }
            // About this message, not about the account.
            403 if is(&["ErrorSendAsDenied", "ErrorMessageSizeExceeded"]) => Error::Refused(e["message"].as_str().unwrap_or(code).into()),
            403 => Error::Denied(code.into()),
            404 => Error::NotFound,
            400 | 413 | 422 if p == Priority::Send => Error::Refused(e["message"].as_str().unwrap_or(code).into()),
            _ => Error::Server(status),
        })
    }
}

impl Call<'_> {
    pub fn query(mut self, name: &str, value: &str) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }
    /// Adds to the `Prefer` header, for example `outlook.timezone="UTC"`.
    pub fn prefer(mut self, p: &str) -> Self {
        self.prefer.push_str(", ");
        self.prefer.push_str(p);
        self
    }
    pub fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.into()));
        self
    }
    pub fn body(mut self, content_type: &str, b: Vec<u8>) -> Self {
        // Allow for a slow connection.
        self.deadline += slow(b.len());
        self.body = Some(b);
        self.header("content-type", content_type)
    }
    pub fn json_body(self, v: &Value) -> Self {
        self.body("application/json", v.to_string().into_bytes())
    }
    pub fn deadline(mut self, d: Duration) -> Self {
        self.deadline = d;
        self
    }

    /// The answer as JSON, or `Null` if it has no content.
    pub async fn json(self) -> Result<Value> {
        let b = self.bytes().await?;
        if b.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&b).map_err(|e| Error::BadAnswer(e.to_string()))
    }
    /// The answer as it came. A download that was cut off is an error, never a shorter answer.
    pub async fn bytes(self) -> Result<Vec<u8>> {
        let g = self.graph;
        let url = if self.path.contains("://") {
            // The sign-in must never go to another server, whatever a link says.
            if !g.is_ours(&self.path) {
                return Err(Error::BadAnswer("a link to another server".into()));
            }
            self.path
        } else {
            format!("{}/v1.0/{}", g.server, self.path)
        };
        let mut rejected: Option<String> = None;
        loop {
            let token = g.tokens.get(rejected.as_deref()).await?;
            let _slot = g.limits.slot(self.priority).await;
            if !g.limits.rate.acquire(1, self.priority).await {
                return Err(Error::RateLimited);
            }
            let mut r = g.http.request(self.method.clone(), &url).query(&self.query).timeout(self.deadline);
            r = r.header("prefer", &self.prefer).bearer_auth(&token);
            for (n, v) in &self.headers {
                r = r.header(*n, v);
            }
            r = match &self.body {
                Some(b) => r.body(b.clone()),
                // Microsoft wants the length even when there is nothing to send.
                None if self.method == Method::POST => r.header("content-length", "0"),
                None => r,
            };
            let r = r.send().await.map_err(connection)?;
            if r.status().as_u16() == 401 && rejected.is_none() {
                rejected = Some(token);
                continue;
            }
            return Ok(g.judge(r, self.priority).await?.bytes().await.map_err(connection)?.to_vec());
        }
    }
}

/// The time to allow for sending this much at 50 KB a second.
fn slow(bytes: usize) -> Duration {
    Duration::from_millis(bytes as u64 / 50)
}
