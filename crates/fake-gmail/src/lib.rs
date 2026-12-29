//! A local stand-in for the parts of the Gmail API that InWatch uses.
//!
//! Messages are generated from their index, so a mailbox of a million costs almost no memory.
//! Only changes are stored. No real mail is involved.
//!
//! [`start_graph`] shows the same kind of mailbox through the Microsoft Graph API instead.
mod demo;
mod find;
mod graph;
pub mod imap;
mod mime;
pub mod proposals;
mod rules;

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE as B64};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const ID_BASE: u64 = 0x1900_0000_0000_0000;
const NEWEST_MS: u64 = 1_798_000_000_000;

/// Faults a test can switch on.
#[derive(Default)]
pub struct Faults {
    /// Saved positions below this are rejected, as Gmail does with old ones.
    pub oldest_history: u64,
    /// Requests for these messages are accepted and never answered.
    pub hang_ids: HashSet<String>,
    /// Requests for these messages always fail.
    pub error_ids: HashSet<String>,
    /// Requests for the text of these messages are accepted and never answered.
    pub hold_content: HashSet<String>,
    /// These messages come back as nonsense.
    pub garbage_ids: HashSet<String>,
    /// Listings with this label never answer.
    pub hang_label: Option<String>,
    /// Every request is accepted and never answered.
    pub hang_all: bool,
    /// Every request fails with this status.
    pub outage: Option<u16>,
    /// Cut the connection part way through this many attachment downloads.
    pub cut_attachments: u32,
    /// Leave the end off this many attachments without saying so.
    pub short_attachments: u32,
    /// The person withdrew access.
    pub revoked: bool,
    /// Quota units allowed per window. 0 means unlimited.
    pub units_per_window: u64,
    /// Gmail's window is a minute. Tests can shorten it.
    pub window: Option<Duration>,
    /// Microsoft says how many seconds to wait once they are used up.
    pub retry_after: Option<u64>,
    /// Gmail only: nothing more can be sent before this time, in seconds since 1970. It says so in the text of the error.
    pub no_sending_before: Option<u64>,
    /// History records per page. 0 means 500.
    pub history_page: usize,
    /// Requests made with the reading sign-in are accepted and never answered.
    pub hang_reading: bool,
    /// The person withdrew permission to send, but not to read.
    pub send_revoked: bool,
    /// Requests to send a draft are accepted and never answered or acted on.
    pub hang_sending: bool,
    /// Act on this many sends, then lose the answer.
    pub lose_send_answers: u32,
    /// Lose this many requests to send before they are acted on.
    pub lose_send_requests: u32,
    /// Sent messages cannot be found by their ID.
    pub hide_sent: bool,
    /// The service will not accept messages to this address.
    pub refuse_recipient: Option<String>,
    /// Changes to these messages are refused.
    pub refuse_change_ids: HashSet<String>,
    /// The person did not give permission to change rules.
    pub no_rules: bool,
    /// Act on this many requests to make or delete a rule, then lose the answer.
    pub lose_rule_answers: u32,
    /// Requests to change mail are accepted and never answered or acted on.
    pub hang_changes: bool,
    /// Out of 100 requests by the sender, how many go wrong in some way.
    pub chaos: u64,
    /// Microsoft only: how long it takes to answer with the size and references of a list.
    pub slow_facts: Duration,
    /// Microsoft only: the folder list says nothing about new messages.
    pub hide_counts: bool,
    /// Microsoft only: sent messages can be found only after this time.
    pub sent_delay: Duration,
    /// Microsoft only: messages to the account itself also arrive in its inbox, as a message of their own.
    pub deliver_to_self: bool,
    /// The service keeps its rules but does not apply them.
    pub idle_rules: bool,
    /// Microsoft only: these many files are refused part way through a message.
    pub refuse_files: u32,
    /// Microsoft only: files below this size cannot be uploaded in pieces. 0 means 3 MiB.
    pub upload_minimum: u64,
    /// Microsoft only: pages with more messages than this take too long, and end with an error. 0 means none do.
    pub heavy_page: usize,
    /// Microsoft only: for a while the folder list says that this folder is gone, and it cannot be found.
    pub lost_folder: Option<String>,
}

#[derive(Default)]
struct Mail {
    raw: String,
    /// The ID of the draft's own message. The sent message gets another one but keeps the conversation.
    message: String,
    thread: String,
    files: Vec<(String, Vec<u8>)>,
    /// Someone removed all its recipients.
    nobody: bool,
}
pub struct Sent {
    /// InWatch's own ID. Gmail replaces the Message-ID.
    pub message_id: String,
    pub raw: String,
    pub index: u64,
    pub at: Instant,
    /// Files that were added after the message was saved.
    pub files: Vec<(String, Vec<u8>)>,
}

/// What happened to a message, as Microsoft needs it: the folder it was in, and whether only its read state changed.
struct Move {
    index: u64,
    from: Option<String>,
    to: String,
    only_read: bool,
}

pub struct Mailbox {
    pub total: u64,
    deleted: HashSet<u64>,
    labels: HashMap<u64, BTreeSet<String>>,
    user_labels: BTreeMap<String, String>,
    history: BTreeMap<u64, Value>,
    history_id: u64,
    attachment_generation: u64,
    token: u64,
    pub faults: Faults,
    window: (Option<Instant>, u64),
    /// Requests by kind, and how many were refused for going over the quota.
    pub requests: HashMap<&'static str, u64>,
    pub over_quota: u64,
    /// Anything that was not a plain read or part of sending. Must stay empty.
    pub writes: Vec<String>,
    /// Without this, sending counts as a forbidden write.
    pub may_send: bool,
    /// Without this, changing labels counts as a forbidden write.
    pub may_change: bool,
    /// The account's address.
    pub address: String,
    /// Readable, varied mail for looking at the app, with dates up to this moment.
    demo: Option<demo::Demo>,
    pub sent: Vec<Sent>,
    drafts: BTreeMap<String, Mail>,
    mail: HashMap<u64, usize>,
    threads: HashMap<u64, String>,
    /// Messages that a test wrote.
    arrived: HashSet<u64>,
    /// Mail that arrives gets the current time, not one that is the same in every run.
    pub on_time: bool,
    times: HashMap<u64, u64>,
    /// What Microsoft knows about messages that belong to a meeting.
    meetings: HashMap<u64, Value>,
    next_draft: u64,
    chance: u64,
    pub microsoft: bool,
    url: String,
    moves: BTreeMap<u64, Move>,
    /// Folders that were added or removed.
    folder_changes: BTreeMap<u64, String>,
    uploads: Vec<(String, String, Vec<u8>)>,
    /// The most requests that ran at once.
    pub most_at_once: usize,
    at_once: usize,
    /// Present when this is a mailbox at an ordinary mail service.
    pub imap: Option<imap::State>,
    /// Hand out a new lasting sign-in with every access token.
    pub renew_sign_in: bool,
    /// The service's own rules, as it would list them.
    pub rules: Vec<Value>,
    next_rule: u64,
}

pub fn header_of(raw: &str, name: &str) -> String {
    let head = raw.split("\r\n\r\n").next().unwrap_or("").replace("\r\n ", " ").replace("\r\n\t", " ");
    head.lines()
        .find_map(|l| l.split_once(": ").filter(|(n, _)| n.eq_ignore_ascii_case(name)))
        .map_or(String::new(), |(_, v)| v.trim().into())
}
/// Gmail gives headers as plain text, whatever way they were encoded.
fn decoded(value: &str) -> String {
    let raw = format!("Subject: {value}\r\n\r\n");
    let m = mail_parser::MessageParser::default().parse(raw.as_bytes());
    m.and_then(|m| m.subject().map(str::to_string)).unwrap_or_default()
}
fn id_in(raw: &str) -> String {
    header_of(raw, "X-InWatch-ID").trim_matches(['<', '>']).into()
}
/// Real Gmail does this as soon as a draft is saved, and keeps no trace of the old ID.
fn replace_message_id(raw: &str, n: u64) -> String {
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw, ""));
    let mut lines: Vec<String> = head.split("\r\n").map(str::to_string).collect();
    lines.retain(|l| !l.to_ascii_lowercase().starts_with("message-id:"));
    lines.push(format!("Message-ID: <CAfake{n}@mail.gmail.com>"));
    format!("{}\r\n\r\n{body}", lines.join("\r\n"))
}

pub struct Server {
    pub url: String,
    state: Shared,
    task: tokio::task::JoinHandle<()>,
}
type Shared = Arc<Mutex<Mailbox>>;
type Params = Query<HashMap<String, String>>;

impl Server {
    pub fn lock(&self) -> MutexGuard<'_, Mailbox> {
        self.state.lock().unwrap()
    }
    /// Closes the port, as if the network were gone.
    pub fn stop(&self) {
        self.task.abort();
    }
}

pub fn id_of(i: u64) -> String {
    format!("{:016x}", ID_BASE + i)
}
pub fn index_of(id: &str) -> Option<u64> {
    u64::from_str_radix(id, 16).ok()?.checked_sub(ID_BASE)
}
fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}
pub fn has_attachment(i: u64) -> bool {
    mix(i ^ 0xa77).is_multiple_of(9)
}
/// The contents of a message's attachment.
pub fn attachment_bytes(i: u64) -> Vec<u8> {
    (0..150_000 + mix(i) % 100_000).map(|n| (mix(n / 8 + i) >> (n % 8)) as u8).collect()
}

impl Mailbox {
    fn new(total: u64) -> Self {
        let system = [
            "INBOX",
            "SENT",
            "DRAFT",
            "SPAM",
            "TRASH",
            "UNREAD",
            "STARRED",
            "IMPORTANT",
            "CATEGORY_PROMOTIONS",
            "CATEGORY_UPDATES",
            "CATEGORY_SOCIAL",
            "CATEGORY_PERSONAL",
        ];
        let mut user_labels: BTreeMap<_, _> = system.iter().map(|l| (l.to_string(), l.to_string())).collect();
        user_labels.extend((0..8).map(|n| (format!("Label_{n}"), format!("Project {n}"))));
        Mailbox {
            total,
            deleted: HashSet::new(),
            labels: HashMap::new(),
            user_labels,
            history: BTreeMap::new(),
            history_id: 1000,
            attachment_generation: 0,
            token: 1,
            faults: Faults::default(),
            window: (None, 0),
            requests: HashMap::new(),
            over_quota: 0,
            writes: vec![],
            may_send: false,
            may_change: false,
            rules: vec![],
            on_time: false,
            times: HashMap::new(),
            meetings: HashMap::new(),
            next_rule: 1,
            address: "me@example.com".into(),
            demo: None,
            sent: vec![],
            drafts: BTreeMap::new(),
            mail: HashMap::new(),
            threads: HashMap::new(),
            arrived: HashSet::new(),
            next_draft: 1,
            chance: 1,
            microsoft: false,
            url: String::new(),
            moves: BTreeMap::new(),
            folder_changes: BTreeMap::new(),
            uploads: vec![],
            most_at_once: 0,
            at_once: 0,
            imap: None,
            renew_sign_in: false,
        }
    }
    pub fn labels_of(&self, i: u64) -> BTreeSet<String> {
        if let Some(l) = self.labels.get(&i) {
            return l.clone();
        }
        if let Some(d) = &self.demo {
            return d.labels(i);
        }
        let h = mix(i);
        let mut l = BTreeSet::from([if h.is_multiple_of(97) { "SPAM" } else { "INBOX" }.to_string()]);
        l.insert(["CATEGORY_PROMOTIONS", "CATEGORY_UPDATES", "CATEGORY_SOCIAL", "CATEGORY_PERSONAL"][(h % 4) as usize].into());
        if !h.is_multiple_of(5) {
            l.insert("UNREAD".into());
        }
        if h.is_multiple_of(7) {
            l.insert(format!("Label_{}", h % 8));
        }
        if (self.microsoft || self.imap.is_some()) && h.is_multiple_of(11) {
            l.insert(format!("Folder_{}", h % 3));
        }
        l
    }
    pub fn label_names(&self) -> &BTreeMap<String, String> {
        &self.user_labels
    }
    pub fn live(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.total).rev().filter(|i| !self.deleted.contains(i))
    }
    pub fn is_live(&self, i: u64) -> bool {
        i < self.total && !self.deleted.contains(&i)
    }
    fn log(&mut self, kind: &str, i: u64, labels: Option<Vec<&str>>, from: Option<String>) {
        self.history_id += 1;
        if self.imap.is_some() {
            return self.imap_log(kind, i, from);
        }
        if self.microsoft {
            let only_read = labels.as_ref().is_some_and(|l| l == &["UNREAD"]);
            let to = self.folder_of(i);
            self.moves.insert(self.history_id, Move { index: i, from, to, only_read });
            return;
        }
        let mut m = json!({"message": {"id": id_of(i), "threadId": id_of(i - i % 3), "labelIds": self.labels_of(i)}});
        if let Some(l) = labels {
            m["labelIds"] = json!(l);
        }
        let v = json!({"id": self.history_id.to_string(), "messages": [{"id": id_of(i)}], kind: [m]});
        self.history.insert(self.history_id, v);
    }
    /// Dates a message this many days before now, and those after it a moment later each.
    pub fn dated(&mut self, i: u64, days: u64) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        self.times.insert(i, now - days * 86_400_000 - 3_600_000 + i * 1000);
    }
    pub fn deliver(&mut self, n: u64) {
        for _ in 0..n {
            self.total += 1;
            self.log("messagesAdded", self.total - 1, None, None);
        }
    }
    pub fn delete(&mut self, ids: impl IntoIterator<Item = u64>) {
        for i in ids {
            if self.is_live(i) {
                self.log("messagesDeleted", i, None, Some(self.folder_of(i)));
                self.deleted.insert(i);
                self.labels.remove(&i);
            }
        }
    }
    pub fn relabel(&mut self, i: u64, label: &str, on: bool) {
        if !self.is_live(i) {
            return;
        }
        let mut l = self.labels_of(i);
        let from = Some(self.folder_of(i));
        if if on { l.insert(label.into()) } else { l.remove(label) } {
            self.labels.insert(i, l);
            self.log(if on { "labelsAdded" } else { "labelsRemoved" }, i, Some(vec![label]), from);
        }
    }
    /// Moves a message to a folder of a Microsoft mailbox.
    pub fn put(&mut self, i: u64, folder: &str) {
        let from = self.folder_of(i);
        if from == folder {
            return;
        }
        let mut l = self.labels_of(i);
        l.retain(|x| !["TRASH", "SPAM", "SENT", "INBOX", "DRAFT", "ARCHIVE"].contains(&x.as_str()) && !x.starts_with("Folder_"));
        l.insert(folder.into());
        self.labels.insert(i, l);
        self.log("labelsAdded", i, Some(vec![]), Some(from));
    }
    pub fn add_label(&mut self, id: &str, name: &str) {
        self.user_labels.insert(id.into(), name.into());
        self.history_id += 1;
        self.folder_changes.insert(self.history_id, id.into());
    }
    /// Gmail removes a deleted label from its messages.
    pub fn delete_label(&mut self, id: &str) {
        self.user_labels.remove(id);
        for i in self.live().collect::<Vec<_>>() {
            self.relabel(i, id, false);
        }
    }
    pub fn expire_history(&mut self) {
        self.history_id += 10;
        self.faults.oldest_history = self.history_id;
        self.history.clear();
        self.moves.clear();
        self.folder_changes.clear();
        if let Some(s) = &mut self.imap {
            s.forget(self.history_id);
        }
    }
    pub fn expire_access_tokens(&mut self) {
        self.token += 1;
    }
    pub fn expire_attachment_ids(&mut self) {
        self.attachment_generation += 1;
    }
    pub fn count(&self, kind: &str) -> u64 {
        self.requests.get(kind).copied().unwrap_or(0)
    }
    /// Permanent IDs of the drafts on the server.
    pub fn draft_ids(&self) -> Vec<String> {
        if self.imap.is_some() {
            return self.imap_drafts().into_iter().map(|i| graph::own_id(&self.raw_of(i))).collect();
        }
        self.drafts.values().map(|d| if self.microsoft { graph::own_id(&d.raw) } else { id_in(&d.raw) }).collect()
    }
    /// The ID by which InWatch knows a message now. With IMAP it changes when the message moves.
    pub fn known_as(&self, i: u64) -> String {
        self.imap_id(i).unwrap_or_else(|| id_of(i))
    }
    /// The person deletes every draft on another device.
    pub fn delete_drafts(&mut self) {
        let ids: Vec<String> = std::mem::take(&mut self.drafts).into_keys().collect();
        if self.imap.is_some() {
            self.delete(self.imap_drafts());
        } else if self.microsoft {
            self.delete(ids.iter().filter_map(|i| index_of(i)));
        }
    }
    fn accept(&mut self, d: Mail, index: Option<u64>) -> Value {
        let i = index.unwrap_or(self.total);
        // At Microsoft a draft becomes the sent message.
        let from = self.is_live(i).then(|| self.folder_of(i));
        self.total = self.total.max(i + 1);
        self.deleted.remove(&i);
        self.labels.insert(i, BTreeSet::from(["SENT".into()]));
        self.mail.insert(i, self.sent.len());
        let thread = d.thread;
        self.threads.insert(i, thread.clone());
        self.sent.push(Sent {
            message_id: if self.microsoft { graph::own_id(&d.raw) } else { id_in(&d.raw) },
            raw: d.raw,
            index: i,
            at: Instant::now(),
            files: d.files,
        });
        self.log("messagesAdded", i, None, from);
        if self.faults.deliver_to_self && !self.microsoft && self.imap.is_none() {
            // Gmail keeps one message for both.
            self.labels.get_mut(&i).unwrap().extend(["INBOX".into(), "UNREAD".into()]);
            self.apply_rules(i);
        } else if self.faults.deliver_to_self {
            let copy = self.total;
            self.total += 1;
            self.labels.insert(copy, BTreeSet::from(["INBOX".into(), "UNREAD".into()]));
            self.mail.insert(copy, self.sent.len() - 1);
            self.threads.insert(copy, thread.clone());
            self.apply_rules(copy);
            self.log("messagesAdded", copy, None, None);
        }
        json!({"id": id_of(i), "threadId": thread, "labelIds": ["SENT"]})
    }
    /// What goes wrong with this request by the sender, if anything.
    fn fate(&mut self) -> Fate {
        self.chance += 1;
        let r = mix(self.chance);
        if r % 100 >= self.faults.chaos {
            return Fate::Fine;
        }
        [Fate::Lost, Fate::AnswerLost, Fate::Failed, Fate::FailedAfter, Fate::SlowDown][(r / 100 % 5) as usize]
    }
    /// Fills the mailbox with readable mail for looking at the app.
    pub fn show_demo(&mut self, address: &str) {
        self.address = address.into();
        self.demo = Some(demo::Demo::new(address, self.total));
        self.user_labels.retain(|k, _| !k.starts_with("Label_"));
        self.user_labels.extend(demo::FOLDERS.iter().map(|(i, n)| (i.to_string(), n.to_string())));
        self.user_labels.insert("CATEGORY_FORUMS".into(), "CATEGORY_FORUMS".into());
    }
    fn message(&self, i: u64, full: bool) -> Value {
        if let Some(d) = &self.demo {
            let sent = self.mail.get(&i).map(|n| (&self.sent[*n], self.threads[&i].as_str()));
            let mut v = d.message(i, full, sent);
            v["id"] = json!(id_of(i));
            v["labelIds"] = json!(self.labels_of(i));
            v["historyId"] = json!(self.history_id.to_string());
            if let Some(t) = self.times.get(&i) {
                v["internalDate"] = json!(t.to_string());
            }
            return v;
        }
        let h = mix(i ^ 0xabc);
        let mut v = json!({
            "id": id_of(i), "threadId": id_of(i - i % 3), "labelIds": self.labels_of(i),
            "historyId": self.history_id.to_string(), "sizeEstimate": 2000 + h % 60_000,
            "internalDate": self.times.get(&i).copied().unwrap_or(NEWEST_MS - (10_000_000 - i.min(10_000_000)) * 60_000).to_string(),
            "snippet": format!("Generated message {i} about topic {}", h % 5000),
            "payload": {"partId": "", "mimeType": "multipart/mixed", "filename": "", "headers": [
                {"name": "From", "value": format!("Sender {} <sender{}@example.com>", h % 4000, h % 4000)},
                {"name": "To", "value": "Me <me@example.com>"},
                {"name": "Subject", "value": format!("Subject {} number {i}", h % 5000)},
                {"name": "Message-ID", "value": format!("<gen-{i}@example.com>")}
            ]}
        });
        let sent = self.mail.get(&i).map(|n| &self.sent[*n]);
        if let Some(s) = sent {
            v["threadId"] = json!(self.threads[&i]);
            v["payload"]["headers"] = ["From", "To", "Cc", "Subject", "Message-ID", "References", "X-InWatch-ID"]
                .iter()
                .filter(|n| **n != "X-InWatch-ID" || !self.faults.hide_sent)
                .map(|n| json!({"name": n, "value": decoded(&header_of(&s.raw, n))}))
                .collect();
        }
        if full {
            let part = |id: &str, mime: &str, data: String| {
                json!({"partId": id, "mimeType": mime, "filename": "", "headers": [{"name": "Content-Type", "value": format!("{mime}; charset=\"UTF-8\"")}],
                    "body": {"size": data.len(), "data": B64.encode(data)}})
            };
            let mut parts =
                vec![json!({"partId": "0", "mimeType": "multipart/alternative", "filename": "", "body": {"size": 0}, "parts": [
                    part("0.0", "text/plain", format!("Body of message {i}. ").repeat(60)),
                    part("0.1", "text/html", format!("<p>Body of message {i}.</p>"))
                ]})];
            if has_attachment(i) {
                parts.push(json!({"partId": "1", "mimeType": "application/pdf", "filename": format!("file-{i}.pdf"),
                    "body": {"size": 150_000 + mix(i) % 100_000, "attachmentId": format!("att-{i}-{}", self.attachment_generation)}}));
            }
            if let Some(m) = sent.and_then(|s| mail_parser::MessageParser::default().parse(s.raw.as_bytes())) {
                parts = vec![part("0", "text/plain", m.body_text(0).unwrap_or_default().into())];
                if m.html_body().len() > 0 {
                    parts.push(part("1", "text/html", m.body_html(0).unwrap_or_default().into()));
                }
                for (n, a) in m.attachments().enumerate() {
                    let name = a.attachment_name().unwrap_or_default();
                    let kind = a.content_type().map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("")));
                    let kind = kind.filter(|k| k == "text/calendar").unwrap_or("application/octet-stream".into());
                    if self.arrived.contains(&i) && (a.decoded().len() > 10_000 || kind == "text/calendar") {
                        // Gmail sends only small files along with the message, and never calendar files.
                        parts.push(json!({"partId": (n + 2).to_string(), "mimeType": kind, "filename": name,
                            "body": {"size": a.decoded().len(), "attachmentId": format!("own-{i}-{n}")}}));
                        continue;
                    }
                    parts.push(json!({"partId": (n + 2).to_string(), "mimeType": "application/octet-stream", "filename": name,
                        "body": {"size": a.decoded().len(), "data": B64.encode(&*a.decoded())}}));
                }
            }
            v["payload"]["parts"] = json!(parts);
        }
        v
    }
    /// Counts the request. Returns false once the quota is used up.
    fn charge(&mut self, kind: &'static str, units: u64) -> bool {
        *self.requests.entry(kind).or_default() += 1;
        let start = self.window.0.get_or_insert_with(Instant::now);
        if start.elapsed() > self.faults.window.unwrap_or(Duration::from_secs(60)) {
            self.window = (Some(Instant::now()), 0);
        }
        if self.faults.units_per_window > 0 && self.window.1 + units > self.faults.units_per_window {
            self.over_quota += 1;
            return false;
        }
        self.window.1 += units;
        true
    }
}

fn err(code: u16, reason: &str) -> Response {
    let body = json!({"error": {"code": code, "message": reason, "errors": [{"reason": reason}]}});
    (StatusCode::from_u16(code).unwrap(), Json(body)).into_response()
}
/// The same, in the words of the service that is being imitated.
fn fail(m: &Mailbox, code: u16, reason: &str) -> Response {
    if m.microsoft { graph::err(code, reason) } else { err(code, reason) }
}
fn quota() -> Response {
    err(403, "rateLimitExceeded")
}
async fn never() -> Response {
    std::future::pending().await
}

/// Runs before every request: outages, sign-in, and a log of anything that is not a read.
async fn gate(State(s): State<Shared>, r: Request, next: Next) -> Response {
    let (hang, fate) = {
        let mut m = s.lock().unwrap();
        let sign_in = r.uri().path() == "/token";
        let path = r.uri().path();
        let sending =
            m.may_send && (path.contains("/drafts") || (m.microsoft && (path.contains("/me/messages") || path.starts_with("/upload/"))));
        let uploading = m.microsoft && path.starts_with("/upload/");
        let changing =
            m.may_change && (path.ends_with("/batchModify") || (m.microsoft && (r.method() == "PATCH" || path.ends_with("/move"))));
        let ruling = m.may_change && (path.contains("/settings/filters") || path.contains("/messageRules"));
        if ruling && m.faults.no_rules {
            return fail(&m, 403, "insufficientPermissions");
        }
        if !sign_in && !sending && !changing && !ruling && r.method() != "GET" {
            m.writes.push(format!("{} {}", r.method(), r.uri().path()));
            return err(405, "readOnly");
        }
        let prefer = r.headers().get("prefer").and_then(|h| h.to_str().ok()).unwrap_or("");
        if m.microsoft && path.starts_with("/v1.0/me/m") && !prefer.contains("IdType=\"ImmutableId\"") {
            m.writes.push(format!("asked without wanting IDs that stay the same: {}", r.uri()));
        }
        if let Some(c) = m.faults.outage {
            return fail(&m, c, "backendError");
        }
        let given = r.headers().get("authorization").and_then(|h| h.to_str().ok()).unwrap_or("");
        let all = given == format!("Bearer all-{}", m.token);
        let sender = given == format!("Bearer send-{}", m.token) && !m.faults.send_revoked;
        if !sign_in && !uploading && !sender && !all && given != format!("Bearer access-{}", m.token) {
            return fail(&m, 401, "authError");
        }
        let writes_rule = ruling && r.method() != "GET";
        let lose = writes_rule && m.faults.lose_rule_answers > 0;
        m.faults.lose_rule_answers -= u32::from(lose);
        let fate = if lose {
            Fate::AnswerLost
        } else if sender && m.faults.chaos > 0 {
            m.fate()
        } else {
            Fate::Fine
        };
        (m.faults.hang_all || (m.faults.hang_reading && !sign_in && !sender), fate)
    };
    let _one = graph::AtOnce::new(&s);
    if hang {
        return never().await;
    }
    let microsoft = s.lock().unwrap().microsoft;
    match fate {
        Fate::Fine => next.run(r).await,
        Fate::Lost => cut(),
        Fate::Failed => err(503, "backendError"),
        Fate::SlowDown if microsoft => ([("retry-after", "0")], graph::err(429, "ApplicationThrottled")).into_response(),
        Fate::SlowDown => ([("retry-after", "0")], quota()).into_response(),
        Fate::AnswerLost => {
            next.run(r).await;
            cut()
        }
        Fate::FailedAfter => {
            next.run(r).await;
            err(500, "backendError")
        }
    }
}

#[derive(Clone, Copy)]
enum Fate {
    Fine,
    Lost,
    AnswerLost,
    Failed,
    FailedAfter,
    SlowDown,
}

/// The connection breaks before the answer is complete.
fn cut() -> Response {
    let parts = [Ok("{".to_string()), Err(std::io::Error::other("cut"))];
    Body::from_stream(futures_util::stream::iter(parts)).into_response()
}

/// Stands in for the service's own page, with what a person can do there.
async fn sign_in_page(State(s): State<Shared>, Query(q): Params) -> Response {
    let get = |k: &str| q.get(k).cloned().unwrap_or_default();
    // Back to the app only, which waits on this computer, or opens such an address on a phone.
    let to = get("redirect_uri");
    if !["http://127.0.0.1:", "http://localhost:", "http://[::1]:", "app:/", "msauth."].iter().any(|h| to.starts_with(h))
        || to.contains(['"', '<', '>'])
    {
        return err(400, "redirect_uri_mismatch");
    }
    let state: String = get("state").chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect();
    let link = |what: &str, name: &str| format!("<p><a href=\"{to}?state={state}&amp;{what}\">{name}</a></p>");
    let m = s.lock().unwrap();
    let mut page = format!("<h1>Invented sign-in for {}</h1>", m.address);
    page += &link("code=code-1", "Allow");
    page += &link("error=access_denied", "Cancel");
    if m.microsoft {
        page += &link("error=access_denied&amp;error_description=AADSTS90094", "My organization has to approve this first");
    }
    axum::response::Html(page).into_response()
}

async fn token(State(s): State<Shared>, body: String) -> Response {
    let mut m = s.lock().unwrap();
    *m.requests.entry("token").or_default() += 1;
    // A second sign-in that may also send.
    if body.contains("refresh_token=refresh-2") {
        if m.faults.send_revoked {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"}))).into_response();
        }
        let scope = "https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.compose Mail.Send";
        let v = json!({"access_token": format!("send-{}", m.token), "token_type": "Bearer", "expires_in": 3599, "scope": scope});
        return Json(v).into_response();
    }
    // A sign-in that may read, send and change, as the app uses.
    if body.contains("refresh_token=refresh-3") || (m.may_change && body.contains("code=code-1") && body.contains("code_verifier=")) {
        let lasting = if m.renew_sign_in { format!("refresh-3-{}", m.count("token")) } else { "refresh-3".into() };
        // Microsoft names permissions the way they were asked for, which is in full.
        let (asked, rules) = if m.microsoft {
            let g = "https://graph.microsoft.com/";
            (format!("{g}User.Read {g}Mail.ReadWrite {g}Mail.Send {g}Calendars.ReadWrite"), format!(" {g}MailboxSettings.ReadWrite"))
        } else {
            let g = "https://www.googleapis.com/auth/";
            (format!("{g}gmail.modify {g}calendar.events {g}calendar.calendarlist.readonly"), format!(" {g}gmail.settings.basic"))
        };
        let scope = if m.faults.no_rules { asked } else { asked + &rules };
        let v = json!({"access_token": format!("all-{}", m.token), "refresh_token": lasting, "token_type": "Bearer", "expires_in": 3599, "scope": scope});
        return Json(v).into_response();
    }
    let good = body.contains("refresh_token=refresh-1") || (body.contains("code=code-1") && body.contains("code_verifier="));
    if m.faults.revoked || !good {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"}))).into_response();
    }
    let lasting = if m.renew_sign_in { format!("refresh-1-{}", m.count("token")) } else { "refresh-1".into() };
    Json(json!({"access_token": format!("access-{}", m.token), "refresh_token": lasting, "token_type": "Bearer", "expires_in": 3599,
        "scope": "https://www.googleapis.com/auth/gmail.readonly"}))
    .into_response()
}

async fn list(State(s): State<Shared>, Query(q): Params) -> Response {
    let label = q.get("labelIds").cloned();
    let hang = {
        let mut m = s.lock().unwrap();
        if !m.charge("list", 5) {
            return quota();
        }
        label.is_some() && m.faults.hang_label == label
    };
    if hang {
        return never().await;
    }
    let m = s.lock().unwrap();
    if label.as_ref().is_some_and(|l| !m.user_labels.contains_key(l)) {
        return err(400, "invalidArgument");
    }
    let max = q.get("maxResults").and_then(|x| x.parse().ok()).unwrap_or(100usize).min(500);
    let all = q.get("includeSpamTrash").is_some_and(|x| x == "true");
    // The token is the index to continue below, so arrivals do not shift pages.
    let below: u64 = match q.get("pageToken").map(|x| x.parse()) {
        None => m.total,
        Some(Ok(n)) => n,
        Some(Err(_)) => return err(400, "invalidPageToken"),
    };
    let wanted = |i: &u64| {
        if !m.is_live(*i) {
            return false;
        }
        if all && label.is_none() {
            return true;
        }
        let l = m.labels_of(*i);
        (all || !(l.contains("SPAM") || l.contains("TRASH")))
            && label.as_ref().is_none_or(|x| l.contains(x))
            && q.get("q").is_none_or(|q| m.answers(*i, q))
    };
    let page: Vec<u64> = (0..below.min(m.total)).rev().filter(wanted).take(max).collect();
    let mut v = json!({"resultSizeEstimate": page.len()});
    if !page.is_empty() {
        v["messages"] = page.iter().map(|i| json!({"id": id_of(*i), "threadId": id_of(i - i % 3)})).collect();
    }
    if page.len() == max && page[max - 1] > 0 {
        v["nextPageToken"] = json!(page[max - 1].to_string());
    }
    Json(v).into_response()
}

async fn message(State(s): State<Shared>, Path(id): Path<String>, Query(q): Params) -> Response {
    let full = q.get("format").is_none_or(|f| f == "full");
    let hang = {
        let mut m = s.lock().unwrap();
        let kind = if q.contains_key("metadataHeaders") { "mark" } else { "header" };
        if !m.charge(if full { "content" } else { kind }, if full { 60 } else { 20 }) {
            return quota();
        }
        if m.faults.error_ids.contains(&id) {
            return err(500, "backendError");
        }
        if m.faults.garbage_ids.contains(&id) {
            return "{\"id\": 7, \"payload\": [".into_response();
        }
        m.faults.hang_ids.contains(&id) || (full && m.faults.hold_content.contains(&id))
    };
    if hang {
        return never().await;
    }
    let m = s.lock().unwrap();
    if let Some(d) = m.drafts.values().find(|d| d.message == id) {
        let headers = json!([{"name": "X-InWatch-ID", "value": id_in(&d.raw)}]);
        return Json(json!({"id": id, "threadId": d.thread, "labelIds": ["DRAFT"], "payload": {"headers": headers}})).into_response();
    }
    match index_of(&id) {
        Some(i) if m.is_live(i) => Json(m.message(i, full)).into_response(),
        _ => err(404, "notFound"),
    }
}

async fn attachment(State(s): State<Shared>, Path((id, a)): Path<(String, String)>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("attachment", 20) {
        return quota();
    }
    let live = index_of(&id).filter(|i| m.is_live(*i));
    let own = live.and_then(|i| m.files_of(i).into_iter().nth(a.strip_prefix(&format!("own-{i}-"))?.parse().ok()?));
    let generated = live.filter(|i| a == format!("att-{i}-{}", m.attachment_generation)).map(attachment_bytes);
    let Some(mut data) = own.map(|f| f.1).or(generated) else { return err(400, "invalidAttachment") };
    if m.faults.short_attachments > 0 {
        m.faults.short_attachments -= 1;
        data.truncate(data.len() * 2 / 3);
    }
    let body = json!({"size": data.len(), "data": B64.encode(&data)}).to_string();
    if m.faults.cut_attachments > 0 {
        m.faults.cut_attachments -= 1;
        let at = (mix(m.count("attachment")) % body.len() as u64) as usize;
        let parts = [Ok(body[..at].to_string()), Err(std::io::Error::other("cut"))];
        return Body::from_stream(futures_util::stream::iter(parts)).into_response();
    }
    ([("content-type", "application/json")], body).into_response()
}

async fn history(State(s): State<Shared>, Query(q): Params) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("history", 2) {
        return quota();
    }
    // A missing position is a malformed request that other apps are known to repeat.
    let Some(start) = q.get("startHistoryId").and_then(|x| x.parse::<u64>().ok()).filter(|s| *s > 0) else {
        *m.requests.entry("history rejected").or_default() += 1;
        return err(400, "invalidArgument");
    };
    if start < m.faults.oldest_history {
        *m.requests.entry("history rejected").or_default() += 1;
        return err(404, "notFound");
    }
    let size = if m.faults.history_page == 0 { 500 } else { m.faults.history_page };
    let page: Vec<_> = m.history.range(start + 1..).take(size).collect();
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
    if !m.charge("profile", 1) {
        return quota();
    }
    Json(json!({"emailAddress": m.address, "historyId": m.history_id.to_string(), "messagesTotal": m.total - m.deleted.len() as u64}))
        .into_response()
}

async fn labels(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("labels", 1) {
        return quota();
    }
    Json(json!({"labels": m.user_labels.iter().map(|(i, n)| json!({"id": i, "name": n})).collect::<Vec<_>>()})).into_response()
}

async fn send_as(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("sendAs", 1) {
        return quota();
    }
    if let Some(d) = &m.demo {
        return Json(json!({"sendAs": d.identities()})).into_response();
    }
    Json(json!({"sendAs": [
        {"sendAsEmail": "me@example.com", "displayName": "Me", "signature": "<b>Me</b>", "isPrimary": true, "isDefault": true},
        {"sendAsEmail": "support@example.com", "displayName": "Support", "signature": "", "verificationStatus": "accepted"},
        {"sendAsEmail": "unconfirmed@example.com", "displayName": "", "verificationStatus": "pending"}
    ]}))
    .into_response()
}

async fn draft_create(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.create", 10) {
        return quota();
    }
    let body = String::from_utf8_lossy(&body);
    let mark = body.lines().next().unwrap_or("").to_string();
    let parts: Vec<&str> = body.split(&mark).collect();
    let content = |i: usize| parts.get(i).and_then(|p| p.split_once("\r\n\r\n")).map(|(_, c)| c.trim_end_matches("\r\n"));
    let (Some(about), Some(raw)) = (content(1).and_then(|c| serde_json::from_str::<Value>(c).ok()), content(2)) else {
        return err(400, "badRequest");
    };
    let thread = about["message"]["threadId"].as_str().map(str::to_string);
    if thread.as_ref().is_some_and(|t| !index_of(t).is_some_and(|i| m.is_live(i)) && !m.threads.values().any(|x| x == t)) {
        return err(404, "notFound");
    }
    let n = m.next_draft;
    m.next_draft += 1;
    let (id, message) = (format!("r{n}"), format!("draft-message-{n}"));
    let thread = thread.unwrap_or_else(|| message.clone());
    let v = json!({"id": id, "message": {"id": message, "threadId": thread, "labelIds": ["DRAFT"]}});
    m.drafts.insert(id, Mail { raw: replace_message_id(raw, n), message, thread, ..Mail::default() });
    Json(v).into_response()
}
async fn draft_list(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.list", 5) {
        return quota();
    }
    let mut l: Vec<_> = m.drafts.iter().collect();
    l.sort_by_key(|(k, _)| std::cmp::Reverse(k[1..].parse::<u64>().unwrap_or(0)));
    Json(json!({"drafts": l.iter().map(|(k, d)| json!({"id": k, "message": {"id": d.message}})).collect::<Vec<_>>()})).into_response()
}
/// A conversation, with the messages sent through this server.
async fn thread(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("threads.get", 40) {
        return quota();
    }
    let l: Vec<_> = m.threads.iter().filter(|(i, t)| **t == id && m.is_live(**i)).map(|(i, _)| m.message(*i, false)).collect();
    if l.is_empty() { err(404, "notFound") } else { Json(json!({"id": id, "messages": l})).into_response() }
}
async fn draft_get(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.get", 20) {
        return quota();
    }
    if m.drafts.contains_key(&id) { Json(json!({"id": id})).into_response() } else { err(404, "notFound") }
}
async fn draft_delete(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.delete", 10) {
        return quota();
    }
    if m.drafts.remove(&id).is_some() { StatusCode::NO_CONTENT.into_response() } else { err(404, "notFound") }
}
/// Sending uses the draft up.
async fn draft_send(State(s): State<Shared>, Json(b): Json<Value>) -> Response {
    let answer = {
        let mut m = s.lock().unwrap();
        if !m.charge("drafts.send", 100) {
            return quota();
        }
        let id = b["id"].as_str().unwrap_or("").to_string();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        if let Some(t) = m.faults.no_sending_before.filter(|t| now < *t) {
            return err(429, &format!("User-rate limit exceeded.  Retry after {}", graph::rfc3339(t)));
        }
        if m.faults.hang_sending {
            None
        } else if m.faults.lose_send_requests > 0 {
            m.faults.lose_send_requests -= 1;
            None
        } else {
            let to = m.drafts.get(&id).map(|d| header_of(&d.raw, "To"));
            if m.faults.refuse_recipient.as_ref().is_some_and(|r| to.is_some_and(|t| t.contains(r))) {
                return err(400, "Invalid To header");
            }
            let Some(d) = m.drafts.remove(&id) else { return err(404, "notFound") };
            let v = m.accept(d, None);
            let lost = m.faults.lose_send_answers > 0;
            m.faults.lose_send_answers = m.faults.lose_send_answers.saturating_sub(1);
            (!lost).then_some(v)
        }
    };
    match answer {
        Some(v) => Json(v).into_response(),
        None => never().await,
    }
}

/// A Microsoft 365 mailbox.
pub async fn start_graph(messages: u64) -> Server {
    start_graph_at(messages, 0).await
}
/// Port 0 picks a free one.
pub async fn start_graph_at(messages: u64, port: u16) -> Server {
    let mut m = Mailbox { microsoft: true, ..Mailbox::new(messages) };
    m.user_labels.extend((0..3).map(|n| (format!("Folder_{n}"), format!("Folder {n}"))));
    let state = Arc::new(Mutex::new(m));
    serve(state, port, graph::routes()).await
}
async fn change(State(s): State<Shared>, Json(b): Json<Value>) -> Response {
    let hang = {
        let mut m = s.lock().unwrap();
        if !m.charge("batchModify", 50) {
            return quota();
        }
        let l = |k: &str| -> Vec<String> { b[k].as_array().into_iter().flatten().filter_map(|v| Some(v.as_str()?.into())).collect() };
        let (ids, add, remove) = (l("ids"), l("addLabelIds"), l("removeLabelIds"));
        if ids.len() > 1000
            || ids.iter().any(|i| m.faults.refuse_change_ids.contains(i))
            || add.iter().chain(&remove).any(|l| !m.user_labels.contains_key(l) || l == "SENT" || l == "DRAFT")
        {
            return err(400, "invalidArgument");
        }
        if !m.faults.hang_changes {
            for i in ids.iter().filter_map(|i| index_of(i)) {
                for l in &add {
                    m.relabel(i, l, true);
                }
                for l in &remove {
                    m.relabel(i, l, false);
                }
            }
        }
        m.faults.hang_changes
    };
    if hang { never().await } else { StatusCode::NO_CONTENT.into_response() }
}

pub async fn start(messages: u64) -> Server {
    start_at(messages, 0).await
}
/// Port 0 picks a free one.
pub async fn start_at(messages: u64, port: u16) -> Server {
    let state = Arc::new(Mutex::new(Mailbox::new(messages)));
    let app = Router::new()
        .route("/gmail/v1/users/me/profile", get(profile))
        .route("/gmail/v1/users/me/labels", get(labels))
        .route("/gmail/v1/users/me/messages", get(list))
        .route("/gmail/v1/users/me/messages/batchModify", post(change))
        .route("/gmail/v1/users/me/messages/{id}", get(message))
        .route("/gmail/v1/users/me/threads/{id}", get(thread))
        .route("/gmail/v1/users/me/messages/{id}/attachments/{a}", get(attachment))
        .route("/gmail/v1/users/me/history", get(history))
        .route("/gmail/v1/users/me/settings/sendAs", get(send_as))
        .route("/gmail/v1/users/me/settings/filters", get(rules::filters).merge(post(rules::filter_new)))
        .route("/gmail/v1/users/me/settings/filters/{id}", delete(rules::filter_delete))
        .route("/upload/gmail/v1/users/me/drafts", post(draft_create))
        .route("/gmail/v1/users/me/drafts", get(draft_list))
        .route("/gmail/v1/users/me/drafts/send", post(draft_send))
        .route("/gmail/v1/users/me/drafts/{id}", get(draft_get).merge(delete(draft_delete)));
    serve(state, port, app).await
}
async fn serve(state: Shared, port: u16, app: Router<Shared>) -> Server {
    let app = app
        .route("/token", post(token))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(state.clone(), gate))
        .route("/auth", get(sign_in_page))
        .with_state(state.clone());
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    state.lock().unwrap().url = url.clone();
    let task = tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Server { url, state, task }
}
