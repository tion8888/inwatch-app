//! A local stand-in for the parts of the Gmail REST API that InWatch needs.
//!
//! Messages are generated from their index, so a mailbox of a million messages
//! costs almost no memory. Only changes are stored. No real mail is involved.
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE as B64};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const ID_BASE: u64 = 0x1900_0000_0000_0000;
const NEWEST_MS: u64 = 1_798_000_000_000;

#[derive(Clone)]
pub struct Sent {
    pub id: String,
    pub rfc_id: String,
}

/// Faults a test can switch on.
#[derive(Default)]
pub struct Faults {
    /// Saved positions below this are rejected with 404, as Gmail does.
    pub oldest_history: u64,
    /// `messages.get` for these IDs accepts the request and never answers.
    pub hang_ids: HashSet<String>,
    /// `messages.get` for these IDs always returns 500.
    pub error_ids: HashSet<String>,
    /// Accept this many sends, then drop the reply.
    pub drop_send_replies: u32,
    /// Refuse this many sends before accepting anything, also with no reply.
    pub drop_send_requests: u32,
    /// Sent messages cannot be found by search.
    pub hide_from_search: bool,
    /// All reads hang, for testing that sending does not depend on them.
    pub hang_reads: bool,
    /// Quota units allowed per window. 0 means unlimited.
    pub units_per_window: u64,
    /// Gmail's window is a minute. Tests can shorten it.
    pub window: Option<Duration>,
}

pub struct Mailbox {
    pub total: u64,
    deleted: HashSet<u64>,
    labels: HashMap<u64, Vec<String>>,
    history: BTreeMap<u64, Value>,
    history_id: u64,
    pub sent: Vec<Sent>,
    drafts: HashMap<String, String>,
    next_draft: u64,
    pub faults: Faults,
    pub units: u64,
    window: (Option<Instant>, u64),
    pub requests: HashMap<&'static str, u64>,
}

pub struct Server {
    pub url: String,
    pub state: Shared,
}
type Shared = Arc<Mutex<Mailbox>>;
type Params = Query<HashMap<String, String>>;

impl Server {
    pub fn lock(&self) -> MutexGuard<'_, Mailbox> {
        self.state.lock().unwrap()
    }
}

pub fn id_of(i: u64) -> String {
    format!("{:016x}", ID_BASE + i)
}
fn index_of(id: &str) -> Option<u64> {
    u64::from_str_radix(id, 16).ok()?.checked_sub(ID_BASE)
}
fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

impl Mailbox {
    fn new(total: u64) -> Self {
        Mailbox {
            total,
            deleted: HashSet::new(),
            labels: HashMap::new(),
            history: BTreeMap::new(),
            history_id: 1000,
            sent: vec![],
            drafts: HashMap::new(),
            next_draft: 1,
            faults: Faults::default(),
            units: 0,
            window: (None, 0),
            requests: HashMap::new(),
        }
    }
    pub fn labels_of(&self, i: u64) -> Vec<String> {
        if let Some(l) = self.labels.get(&i) {
            return l.clone();
        }
        let h = mix(i);
        let mut l = vec!["INBOX".to_string()];
        l.push(
            [
                "CATEGORY_PROMOTIONS",
                "CATEGORY_UPDATES",
                "CATEGORY_SOCIAL",
                "CATEGORY_PERSONAL",
            ][(h % 4) as usize]
                .into(),
        );
        if !h.is_multiple_of(5) {
            l.push("UNREAD".into());
        }
        if h.is_multiple_of(7) {
            l.push(format!("Label_{}", h % 60));
        }
        l
    }
    /// Newest first.
    pub fn live(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.total).rev().filter(|i| !self.deleted.contains(i))
    }
    pub fn is_live(&self, i: u64) -> bool {
        i < self.total && !self.deleted.contains(&i)
    }
    fn log(&mut self, kind: &str, i: u64) {
        self.history_id += 1;
        let m = json!({"message": {"id": id_of(i), "threadId": id_of(i - i % 3), "labelIds": self.labels_of(i)}});
        self.history.insert(
            self.history_id,
            json!({"id": self.history_id.to_string(), kind: [m]}),
        );
    }
    pub fn deliver(&mut self, n: u64) {
        for _ in 0..n {
            self.total += 1;
            self.log("messagesAdded", self.total - 1);
        }
    }
    pub fn delete(&mut self, ids: impl IntoIterator<Item = u64>) {
        for i in ids {
            if self.is_live(i) {
                self.deleted.insert(i);
                self.log("messagesDeleted", i);
            }
        }
    }
    pub fn mark_read(&mut self, i: u64) {
        let mut l = self.labels_of(i);
        l.retain(|x| x != "UNREAD");
        self.labels.insert(i, l);
        self.log("labelsRemoved", i);
    }
    pub fn expire_history(&mut self) {
        self.faults.oldest_history = self.history_id + 1;
        self.history_id += 10;
    }
    fn message(&self, i: u64, full: bool) -> Value {
        let h = mix(i ^ 0xabc);
        let mut v = json!({
            "id": id_of(i), "threadId": id_of(i - i % 3), "labelIds": self.labels_of(i),
            "historyId": "1000", "sizeEstimate": 2000 + h % 60_000,
            "internalDate": (NEWEST_MS - (10_000_000 - i.min(10_000_000)) * 60_000).to_string(),
            "snippet": format!("Generated message {i} about topic {}", h % 5000),
            "payload": {"headers": [
                {"name": "From", "value": format!("Sender {} <sender{}@example.com>", h % 4000, h % 4000)},
                {"name": "To", "value": "Me <me@example.com>"},
                {"name": "Subject", "value": format!("Subject {} number {i}", h % 5000)},
                {"name": "Message-ID", "value": format!("<gen-{i}@example.com>")}
            ]}
        });
        if full {
            let text = format!("Body of message {i}. ").repeat(60);
            v["payload"]["body"] = json!({"data": B64.encode(text)});
        }
        v
    }
    /// Counts the request and returns an error once the quota is used up.
    #[allow(clippy::result_large_err)]
    fn charge(&mut self, name: &'static str, units: u64) -> Result<(), Response> {
        *self.requests.entry(name).or_default() += 1;
        let start = self.window.0.get_or_insert_with(Instant::now);
        if start.elapsed() > self.faults.window.unwrap_or(Duration::from_secs(60)) {
            self.window = (Some(Instant::now()), 0);
        }
        if self.faults.units_per_window > 0 && self.window.1 + units > self.faults.units_per_window
        {
            return Err(err(429, "rateLimitExceeded"));
        }
        self.window.1 += units;
        self.units += units;
        Ok(())
    }
    fn accept(&mut self, raw: &str) -> Value {
        let rfc_id = raw
            .lines()
            .find_map(|l| l.strip_prefix("Message-ID: "))
            .unwrap_or("")
            .trim()
            .to_string();
        self.total += 1;
        let i = self.total - 1;
        self.labels.insert(i, vec!["SENT".into()]);
        self.log("messagesAdded", i);
        self.sent.push(Sent {
            id: id_of(i),
            rfc_id,
        });
        json!({"id": id_of(i), "threadId": id_of(i), "labelIds": ["SENT"]})
    }
}

fn err(code: u16, reason: &str) -> Response {
    (
        StatusCode::from_u16(code).unwrap(),
        Json(json!({"error": {"code": code, "message": reason}})),
    )
        .into_response()
}
async fn never() -> Response {
    std::future::pending().await
}

/// Decodes the `raw` field, from the top level or inside a draft.
fn raw_of(v: &Value) -> String {
    let r = v["raw"]
        .as_str()
        .or(v["message"]["raw"].as_str())
        .unwrap_or("");
    String::from_utf8_lossy(&B64.decode(r).unwrap_or_default()).into_owned()
}

async fn list(State(s): State<Shared>, Query(q): Params) -> Response {
    let hang = {
        let mut m = s.lock().unwrap();
        if let Err(e) = m.charge("messages.list", 5) {
            return e;
        }
        m.faults.hang_reads
    };
    if hang {
        return never().await;
    }
    let m = s.lock().unwrap();
    if let Some(rfc) = q.get("q").and_then(|x| x.strip_prefix("rfc822msgid:")) {
        let hits: Vec<_> = m
            .sent
            .iter()
            .filter(|x| !m.faults.hide_from_search && x.rfc_id.trim_matches(['<', '>']) == rfc)
            .map(|x| json!({"id": x.id, "threadId": x.id}))
            .collect();
        return Json(json!({"messages": hits, "resultSizeEstimate": hits.len()})).into_response();
    }
    let max = q
        .get("maxResults")
        .and_then(|x| x.parse().ok())
        .unwrap_or(100usize)
        .min(500);
    // The token is the index to continue below, so arrivals do not shift pages.
    let below: u64 = q
        .get("pageToken")
        .and_then(|x| x.parse().ok())
        .unwrap_or(m.total);
    let page: Vec<u64> = (0..below.min(m.total))
        .rev()
        .filter(|i| m.is_live(*i))
        .take(max)
        .collect();
    let mut v = json!({
        "messages": page.iter().map(|i| json!({"id": id_of(*i), "threadId": id_of(i - i % 3)})).collect::<Vec<_>>()
    });
    if page.len() == max && page[max - 1] > 0 {
        v["nextPageToken"] = json!(page[max - 1].to_string());
    }
    Json(v).into_response()
}

async fn message(State(s): State<Shared>, Path(id): Path<String>, Query(q): Params) -> Response {
    let full = q.get("format").is_none_or(|f| f == "full" || f == "raw");
    let hang = {
        let mut m = s.lock().unwrap();
        if let Err(e) = m.charge("messages.get", if full { 60 } else { 20 }) {
            return e;
        }
        if m.faults.error_ids.contains(&id) {
            return err(500, "backendError");
        }
        m.faults.hang_reads || m.faults.hang_ids.contains(&id)
    };
    if hang {
        return never().await;
    }
    let m = s.lock().unwrap();
    match index_of(&id) {
        Some(i) if m.is_live(i) => Json(m.message(i, full)).into_response(),
        _ => err(404, "notFound"),
    }
}

async fn history(State(s): State<Shared>, Query(q): Params) -> Response {
    let hang = {
        let mut m = s.lock().unwrap();
        if let Err(e) = m.charge("history.list", 2) {
            return e;
        }
        m.faults.hang_reads
    };
    if hang {
        return never().await;
    }
    let m = s.lock().unwrap();
    // A missing position is a malformed request that other apps are known to repeat.
    let Some(start) = q.get("startHistoryId").and_then(|x| x.parse::<u64>().ok()) else {
        return err(400, "invalid startHistoryId");
    };
    if start < m.faults.oldest_history {
        return err(404, "notFound");
    }
    let from = q
        .get("pageToken")
        .and_then(|x| x.parse().ok())
        .unwrap_or(start);
    let page: Vec<_> = m.history.range(from + 1..).take(500).collect();
    let mut v = json!({"historyId": m.history_id.to_string()});
    if let Some((last, _)) = page.last() {
        v["history"] = page.iter().map(|x| x.1.clone()).collect();
        if m.history.range(**last + 1..).next().is_some() {
            v["nextPageToken"] = json!(last.to_string());
        }
    }
    Json(v).into_response()
}

async fn profile(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if let Err(e) = m.charge("getProfile", 1) {
        return e;
    }
    Json(json!({
        "emailAddress": "me@example.com", "historyId": m.history_id.to_string(),
        "messagesTotal": m.total - m.deleted.len() as u64
    }))
    .into_response()
}

/// What happens to a send: refuse it silently, accept it silently, or answer.
enum Fate {
    LostRequest,
    LostReply,
    Answer,
}
fn fate(m: &mut Mailbox) -> Fate {
    if m.faults.drop_send_requests > 0 {
        m.faults.drop_send_requests -= 1;
        Fate::LostRequest
    } else if m.faults.drop_send_replies > 0 {
        m.faults.drop_send_replies -= 1;
        Fate::LostReply
    } else {
        Fate::Answer
    }
}

async fn send(State(s): State<Shared>, Json(b): Json<Value>) -> Response {
    let answer = {
        let mut m = s.lock().unwrap();
        if let Err(e) = m.charge("messages.send", 100) {
            return e;
        }
        match fate(&mut m) {
            Fate::LostRequest => None,
            Fate::LostReply => {
                m.accept(&raw_of(&b));
                None
            }
            Fate::Answer => Some(m.accept(&raw_of(&b))),
        }
    };
    match answer {
        Some(v) => Json(v).into_response(),
        None => never().await,
    }
}

async fn draft_create(State(s): State<Shared>, Json(b): Json<Value>) -> Response {
    let mut m = s.lock().unwrap();
    if let Err(e) = m.charge("drafts.create", 10) {
        return e;
    }
    let id = format!("r{}", m.next_draft);
    m.next_draft += 1;
    m.drafts.insert(id.clone(), raw_of(&b));
    Json(json!({"id": id})).into_response()
}
async fn draft_get(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if let Err(e) = m.charge("drafts.get", 20) {
        return e;
    }
    if m.drafts.contains_key(&id) {
        Json(json!({"id": id})).into_response()
    } else {
        err(404, "notFound")
    }
}
/// Sending consumes the draft, so a draft that still exists was not sent.
async fn draft_send(State(s): State<Shared>, Json(b): Json<Value>) -> Response {
    let answer = {
        let mut m = s.lock().unwrap();
        if let Err(e) = m.charge("drafts.send", 100) {
            return e;
        }
        let id = b["id"].as_str().unwrap_or("").to_string();
        let f = fate(&mut m);
        if matches!(f, Fate::LostRequest) {
            None
        } else {
            let Some(raw) = m.drafts.remove(&id) else {
                return err(404, "notFound");
            };
            let v = m.accept(&raw);
            matches!(f, Fate::Answer).then_some(v)
        }
    };
    match answer {
        Some(v) => Json(v).into_response(),
        None => never().await,
    }
}

pub async fn start(messages: u64, port: u16) -> Server {
    let state = Arc::new(Mutex::new(Mailbox::new(messages)));
    let app = Router::new()
        .route("/gmail/v1/users/me/profile", get(profile))
        .route("/gmail/v1/users/me/messages", get(list))
        .route("/gmail/v1/users/me/messages/send", post(send))
        .route("/gmail/v1/users/me/messages/{id}", get(message))
        .route("/gmail/v1/users/me/history", get(history))
        .route("/gmail/v1/users/me/drafts", post(draft_create))
        .route("/gmail/v1/users/me/drafts/send", post(draft_send))
        .route("/gmail/v1/users/me/drafts/{id}", get(draft_get))
        .with_state(state.clone());
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Server { url, state }
}
