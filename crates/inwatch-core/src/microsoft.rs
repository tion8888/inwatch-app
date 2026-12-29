//! Microsoft 365 mail. [`Outlook`] can only read, [`OutlookSender`] can only send, and [`OutlookChanger`]
//! can only move messages and change what is marked on them.
//!
//! Microsoft reports changes for each folder separately, and has no "start from now": the first answer
//! for a folder is a walk through all of it. So a [`Position`] here holds one link for every folder.
//! While those first walks go on, listing and downloading already run beside them. Once every walk is
//! done, one comparison settles whatever changed in between.
//!
//! In Exchange a message is in exactly one folder. Folders, categories, flags and Focused all become
//! labels. The well-known folders use the same label names as Gmail, so that views over several
//! accounts can treat them alike.
use crate::{
    auth::Tokens,
    calendar::proposal::{self, Proposal},
    graph::{Call, Graph, Method},
    provider::*,
    search::Search,
    text::pieces,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use mail_builder::mime::MimePart;
use mail_parser::{MessageParser, PartKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::OnceCell, task::JoinSet, time::Instant};

/// The label of flagged messages, as at Gmail.
pub const FLAGGED: &str = "STARRED";
/// Messages in the inbox that Microsoft's Focused Inbox puts first. The rest of the inbox is Other.
pub const FOCUSED: &str = "FOCUSED";
/// A category's label is this followed by its name.
pub const CATEGORY: &str = "category:";
const SEND: &[&str] = &["Mail.Send", "https://graph.microsoft.com/Mail.Send"];
const CHANGE: &[&str] = &["Mail.ReadWrite", "https://graph.microsoft.com/Mail.ReadWrite"];
const SETTINGS: &[&str] = &["MailboxSettings.ReadWrite", "https://graph.microsoft.com/MailboxSettings.ReadWrite"];

pub(crate) mod rules;
pub use rules::OutlookRules;

const INBOX: &str = "INBOX";
const DRAFTS: &str = "DRAFT";
const ARCHIVE: &str = "ARCHIVE";
const WELL_KNOWN: &[(&str, &str)] = &[
    ("inbox", INBOX),
    ("sentitems", "SENT"),
    ("drafts", DRAFTS),
    ("deleteditems", "TRASH"),
    ("junkemail", "SPAM"),
    ("archive", ARCHIVE),
    ("outbox", OUTBOX),
];
/// Messages pass through here while they are being sent. It is not shown as a folder.
const OUTBOX: &str = "OUTBOX";

const FIELDS: &str = "parentFolderId,conversationId,receivedDateTime,from,sender,toRecipients,ccRecipients,replyTo,subject,bodyPreview,internetMessageId,isRead,flag,categories,inferenceClassification";
/// The name of the meeting that a message is about.
const MEETING: &str = "singleValueExtendedProperties($filter=id eq 'Binary {6ED8DA90-450B-101B-98DA-00AA003F1305} Id 0x3')";
/// Two facts that Graph has no name for: the messages this one answers, and its size. Lists of changes
/// refuse to include them, while ordinary lists and single messages have them.
const MORE_FIELDS: &str = "singleValueExtendedProperties($filter=id eq 'String 0x1039' or id eq 'Integer 0x0E08')";
/// Messages to ask for at once. A page that takes Microsoft too long is asked for again in smaller parts.
const PAGE: usize = 500;
const SMALLEST_PAGE: usize = 20;
/// Headers kept from listings, so that they need not be asked for one by one.
const CACHE: usize = 20_000;
/// A listing waits while more headers than this are in memory. Quitting loses them, and each one then
/// costs a request of its own.
const RESERVE: usize = 2_500;
/// Up to this many messages that left a folder are looked up one by one.
const LOOK_UP: usize = 40;
/// IDs handed out at once from a finished listing.
const CHUNK: usize = 5000;

/// The saved place in every folder. Stored as the account's [`Position`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Places {
    /// Everything has to be compared once the walks marked `quiet` are done.
    compare: bool,
    folders: BTreeMap<String, Place>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    /// Where to continue. Without one, the walk through this folder has yet to begin.
    link: Option<String>,
    /// There is more to fetch right away.
    part: bool,
    /// This walk only finds the end of the change list. A comparison will bring the messages.
    quiet: bool,
}
impl Place {
    fn done(&self) -> bool {
        self.link.is_some() && !self.part
    }
}
impl Places {
    /// Whether anything was reached since then. A new link at the end of a change list means nothing,
    /// because Microsoft gives one with every answer.
    fn is_ahead_of(&self, before: &Places) -> bool {
        let same = |(id, x): (&String, &Place)| before.folders.get(id).is_some_and(|b| x == b || (x.done() && b.done()));
        self.compare != before.compare || self.folders.len() != before.folders.len() || !self.folders.iter().all(same)
    }
    fn position(&self) -> Position {
        Position::new(&serde_json::to_string(self).expect("plain data")).expect("never empty")
    }
}

#[derive(Clone, Debug, Default)]
struct Folders {
    /// Name and parent of each folder.
    all: BTreeMap<String, (String, String)>,
    /// Microsoft's list of categories.
    categories: BTreeSet<String>,
    /// Seen on a message but not on that list, or not part of the visible mailbox.
    unlisted: HashSet<String>,
}

/// The [`MORE_FIELDS`] of one page of a listing. They take a request of their own, which is made only
/// once the first of these headers is needed. A comparison usually needs none.
#[derive(Default)]
struct Batch {
    folder: String,
    oldest: String,
    newest: String,
    /// References and size by message ID, or nothing if the request failed.
    facts: OnceCell<Option<HashMap<String, (String, i64)>>>,
}

/// How it has been going with one folder.
#[derive(Default)]
struct Record {
    asked: Option<Instant>,
    /// Do not ask again before this.
    rest_until: Option<Instant>,
    failures: u32,
    problem: Option<Error>,
}

/// One message of a listing, with what is needed to say which labels it has.
struct Entry {
    id: String,
    folder: u32,
    labels: Vec<String>,
}
#[derive(Default)]
struct Listing {
    folders: Vec<String>,
    entries: Vec<Entry>,
}

struct Memory {
    folders: Option<Arc<Folders>>,
    folders_link: Option<String>,
    /// Until then, ask for the complete folder list each time, because a folder disappeared.
    folders_again: Option<Instant>,
    records: HashMap<String, Record>,
    /// Folders that something happened in.
    changed: HashSet<String>,
    /// The last answer said that there was more.
    continuing: bool,
    /// A position to start over from, with a comparison.
    restart: Option<Places>,
    restarted: Option<Instant>,
    probed: Option<Instant>,
    probe: HashSet<String>,
    headers: HashMap<String, (Header, Arc<Batch>)>,
    header_order: VecDeque<String>,
    /// How many headers were asked for so far, whether they were here or not.
    headers_asked: u64,
    /// Goes up whenever a change is reported.
    epoch: u64,
    /// Listings in progress, and the last complete one, by number.
    listings: BTreeMap<u64, Listing>,
    complete: Option<(u64, Arc<Listing>, Instant)>,
    last_listing: u64,
    /// How many messages to ask for at once.
    page: usize,
    /// When the listing in progress last went on.
    listing: Option<Instant>,
}
impl Default for Memory {
    fn default() -> Self {
        Memory {
            page: PAGE,
            folders: None,
            folders_link: None,
            folders_again: None,
            records: HashMap::new(),
            changed: HashSet::new(),
            continuing: false,
            restart: None,
            restarted: None,
            probed: None,
            probe: HashSet::new(),
            headers: HashMap::new(),
            header_order: VecDeque::new(),
            headers_asked: 0,
            epoch: 0,
            listings: BTreeMap::new(),
            complete: None,
            last_listing: 0,
            listing: None,
        }
    }
}

impl Memory {
    /// Learns from how a page of messages went.
    fn note_page<T>(&mut self, size: usize, r: &Result<T>) {
        match r {
            // Grows back slowly, because each page that is too large costs a long wait.
            Ok(_) if size == self.page => self.page = (self.page + self.page / 10 + 1).min(PAGE),
            Err(Error::NoAnswer | Error::Server(502..=504)) if size <= self.page => self.page = (size / 3).max(SMALLEST_PAGE),
            _ => {}
        }
    }
    fn keep_header(&mut self, id: &str, h: Header, b: &Arc<Batch>) {
        if self.headers.insert(id.into(), (h, b.clone())).is_none() {
            self.header_order.push_back(id.into());
        }
        while self.headers.len() > CACHE {
            let old = self.header_order.pop_front().expect("one for each header");
            self.headers.remove(&old);
        }
        if self.header_order.len() > 2 * CACHE {
            let Memory { headers, header_order, .. } = self;
            header_order.retain(|id| headers.contains_key(id));
        }
    }
}

/// Reads mail. It has no way to change anything.
pub struct Outlook {
    graph: Arc<Graph>,
    /// The well-known folders: their label by folder ID.
    known: OnceCell<HashMap<String, &'static str>>,
    memory: Arc<Mutex<Memory>>,
    /// Only one task at a time loads the folder list.
    loading: tokio::sync::Mutex<()>,
    /// How many headers are being fetched right now.
    wanted: AtomicUsize,
}
struct Wanted<'a>(&'a AtomicUsize);
impl Drop for Wanted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Answer {
    items: Vec<Value>,
    link: String,
    more: bool,
}

/// One page of a folder's messages or changes.
async fn page(graph: &Graph, folder: &str, link: Option<&str>, size: usize, deadline: Duration) -> Result<Answer> {
    let c = match link {
        Some(l) => graph.get(l, Priority::Urgent),
        None => graph
            .get(&format!("me/mailFolders/{folder}/messages/delta"), Priority::Urgent)
            .query("$select", FIELDS)
            .query("$orderby", "receivedDateTime desc"),
    };
    answer(c.prefer(&format!("odata.maxpagesize={size}")).deadline(deadline)).await
}
async fn answer(c: Call<'_>) -> Result<Answer> {
    let mut v = c.json().await?;
    let link = |k: &str| v[k].as_str().map(str::to_string);
    let (next, delta) = (link("@odata.nextLink"), link("@odata.deltaLink"));
    let more = next.is_some();
    let link = next.or(delta).ok_or(Error::BadAnswer("no place to continue from".into()))?;
    match v["value"].take() {
        Value::Array(items) => Ok(Answer { items, link, more }),
        _ => Err(Error::BadAnswer("no list".into())),
    }
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}
fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn categories(v: &Value) -> impl Iterator<Item = &str> {
    list(&v["categories"]).filter_map(Value::as_str)
}
fn person(v: &Value) -> Option<String> {
    let e = &v["emailAddress"];
    let (name, address) = (e["name"].as_str().unwrap_or(""), e["address"].as_str().unwrap_or(""));
    match (name, address) {
        ("", "") => None,
        ("", a) => Some(a.into()),
        (n, a) if n == a => Some(a.into()),
        (n, a) => Some(format!("\"{}\" <{a}>", n.replace('\\', "\\\\").replace('"', "\\\""))),
    }
}
fn people<'a>(l: impl Iterator<Item = &'a Value>) -> String {
    l.filter_map(person).collect::<Vec<_>>().join(", ")
}
/// Finds one of the [`MORE_FIELDS`]. Microsoft does not always write their numbers in the same way.
fn property(v: &Value, number: u32) -> Option<&str> {
    let is = |p: &&Value| {
        let id = p["id"].as_str().and_then(|i| i.rsplit(['x', 'X']).next());
        id.is_some_and(|i| u32::from_str_radix(i, 16) == Ok(number))
    };
    list(&v["singleValueExtendedProperties"]).find(is)?["value"].as_str()
}

/// The messages this one answers, and its size.
fn more_facts(v: &Value) -> (String, i64) {
    (property(v, 0x1039).unwrap_or("").into(), property(v, 0x0e08).and_then(|s| s.parse().ok()).unwrap_or(0))
}

impl Outlook {
    pub fn new(tokens: Tokens) -> Self {
        Self::with(Graph::new(tokens))
    }
    pub fn with(graph: Graph) -> Self {
        Outlook {
            graph: Arc::new(graph),
            known: OnceCell::new(),
            memory: Arc::default(),
            loading: Default::default(),
            wanted: AtomicUsize::new(0),
        }
    }
    /// The connection, from which calendars can make their own with [`Graph::beside`].
    pub fn graph(&self) -> &Graph {
        &self.graph
    }
    /// Sends from the same mailbox, sharing its limits but not its connections or sign-in.
    pub fn sender(&self, tokens: Tokens) -> OutlookSender {
        OutlookSender { graph: self.graph.beside(tokens.needing(SEND)), aliases: false, drafts: OnceCell::new() }
    }
    /// Changes mail in the same mailbox, sharing its limits.
    pub fn changer(&self, tokens: Tokens) -> OutlookChanger {
        OutlookChanger { graph: Arc::new(self.graph.beside(tokens.needing(CHANGE))), memory: self.memory.clone() }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap()
    }

    // ---- Folders and categories ----

    async fn known(&self) -> Result<&HashMap<String, &'static str>> {
        self.known
            .get_or_try_init(|| async {
                let mut m = HashMap::new();
                for (name, label) in WELL_KNOWN {
                    match self.graph.get(&format!("me/mailFolders/{name}"), Priority::Urgent).query("$select", "id").json().await {
                        Ok(v) => {
                            m.insert(text(&v["id"]).ok_or(Error::BadAnswer("no folder ID".into()))?, *label);
                        }
                        // Not every mailbox has every folder, but these never go away. Sometimes Microsoft
                        // cannot find them for a while.
                        Err(Error::NotFound) if [INBOX, "SENT", DRAFTS, "TRASH"].contains(label) => return Err(Error::Server(404)),
                        Err(Error::NotFound) => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(m)
            })
            .await
    }

    /// The folder list as last seen, or a fresh one if there is none yet.
    async fn folders(&self) -> Result<Arc<Folders>> {
        let _one = self.loading.lock().await;
        if let Some(f) = &self.memory().folders {
            return Ok(f.clone());
        }
        self.load_categories(self.load_folders(true).await?).await
    }
    /// Asks what is new in the folder list. Also notes which folders have different counts now.
    async fn refresh_folders(&self, all: bool) -> Result<Arc<Folders>> {
        self.folders().await?;
        let _one = self.loading.lock().await;
        let f = self.load_folders(all).await?;
        Ok(self.store_folders(f))
    }
    fn store_folders(&self, f: Folders) -> Arc<Folders> {
        let f = Arc::new(f);
        self.memory().folders = Some(f.clone());
        f
    }
    async fn load_folders(&self, mut all: bool) -> Result<Folders> {
        let known = self.known().await?;
        let (mut f, mut link) = {
            let m = self.memory();
            (m.folders.as_deref().cloned().unwrap_or_default(), m.folders_link.clone())
        };
        let mut touched = HashSet::new();
        let before = f.all.clone();
        loop {
            if all || link.is_none() {
                (all, link) = (false, None);
                f.all.clear();
                f.unlisted.clear();
            }
            let c = match &link {
                Some(l) => self.graph.get(l, Priority::Urgent),
                None => self
                    .graph
                    .get("me/mailFolders/delta", Priority::Urgent)
                    .query("$select", "displayName,parentFolderId,totalItemCount,unreadItemCount"),
            };
            let a = match answer(c.prefer("odata.maxpagesize=500")).await {
                Err(Error::PositionRejected) if link.is_some() => {
                    all = true;
                    continue;
                }
                r => r?,
            };
            for v in &a.items {
                let Some(id) = text(&v["id"]) else { continue };
                if v["@removed"].is_object() {
                    f.all.remove(&id);
                    continue;
                }
                // Search folders only show messages that are really elsewhere.
                if v["@odata.type"].as_str().is_some_and(|t| t.ends_with("mailSearchFolder")) {
                    continue;
                }
                touched.insert(id.clone());
                let e = f.all.entry(id).or_default();
                // An update may leave out what stayed the same.
                e.0 = text(&v["displayName"]).unwrap_or_else(|| std::mem::take(&mut e.0));
                e.1 = text(&v["parentFolderId"]).unwrap_or_else(|| std::mem::take(&mut e.1));
            }
            link = Some(a.link);
            if !a.more {
                break;
            }
        }
        // It has happened that Microsoft reported the inbox as deleted, and never reported it again once it
        // was back. Everything in a deleted folder is removed here, so make sure first.
        for (id, folder) in before {
            if f.all.contains_key(&id) {
                continue;
            }
            let there = match self.graph.get(&format!("me/mailFolders/{id}"), Priority::Urgent).query("$select", "id").json().await {
                Ok(_) => true,
                // These cannot be deleted, so they will be back.
                Err(Error::NotFound) => known.get(&id).is_some_and(|l| *l != ARCHIVE),
                Err(e) => return Err(e),
            };
            if there {
                f.all.insert(id, folder);
            } else {
                // Should it come back after all, only a complete list will show it.
                self.memory().folders_again = Some(Instant::now() + self.graph.deadline * 20);
            }
        }
        f.all.retain(|id, _| known.get(id) != Some(&OUTBOX));
        let mut m = self.memory();
        m.folders_link = link.filter(|_| m.folders_again.is_none_or(|t| t < Instant::now()));
        m.changed.extend(touched);
        Ok(f)
    }
    async fn load_categories(&self, mut f: Folders) -> Result<Arc<Folders>> {
        let mut link: Option<String> = None;
        let mut names = BTreeSet::new();
        loop {
            let c = self.graph.get(link.as_deref().unwrap_or("me/outlook/masterCategories"), Priority::Urgent);
            let v = match c.json().await {
                // An organization may switch this off. Mail works without it.
                Err(Error::Denied(_) | Error::NotFound) => break,
                r => r?,
            };
            names.extend(list(&v["value"]).filter_map(|c| text(&c["displayName"])));
            link = text(&v["@odata.nextLink"]);
            if link.is_none() {
                break;
            }
        }
        f.unlisted.retain(|u| !names.contains(u));
        f.categories = names;
        Ok(self.store_folders(f))
    }
    /// Looks again when a message has a category that is not on the list yet.
    async fn with_categories_of<'a>(&self, items: impl Iterator<Item = &'a Value>) -> Result<Arc<Folders>> {
        let f = self.folders().await?;
        let new: HashSet<&str> = items.flat_map(categories).filter(|c| !f.categories.contains(*c) && !f.unlisted.contains(*c)).collect();
        if new.is_empty() {
            return Ok(f);
        }
        let _one = self.loading.lock().await;
        let f = self.load_categories((*f).clone()).await?;
        let still: Vec<String> = new.into_iter().filter(|c| !f.categories.contains(*c)).map(Into::into).collect();
        if still.is_empty() {
            return Ok(f);
        }
        let mut f = (*f).clone();
        f.unlisted.extend(still);
        Ok(self.store_folders(f))
    }
    /// The time that an answer to an invitation proposes. Only the complete message has it.
    async fn proposal(&self, id: &str, p: Priority) -> Result<Option<Proposal>> {
        let v = match self.graph.get(&format!("me/messages/{id}"), p).query("$expand", MEETING).json().await {
            Err(e) if e.affects_account() => return Err(e),
            Err(_) => return Ok(None), // The message itself is fine, and shows without this.
            Ok(v) => v,
        };
        let name = property(&v, 3).and_then(|b| STANDARD.decode(b).ok()).unwrap_or_default();
        Ok(proposal::from_graph(&v, &name.iter().map(|b| format!("{b:02X}")).collect::<String>()))
    }
    /// Whether a folder belongs to the visible mailbox. Deleted messages stay for a while in ones that do not.
    async fn is_visible(&self, folder: &str) -> Result<bool> {
        let f = self.folders().await?;
        if f.all.contains_key(folder) || f.unlisted.contains(folder) || self.known().await?.contains_key(folder) {
            return Ok(f.all.contains_key(folder));
        }
        let _one = self.loading.lock().await;
        let mut f = self.load_folders(true).await?;
        let found = f.all.contains_key(folder);
        if !found {
            f.unlisted.insert(folder.into());
        }
        self.store_folders(f);
        Ok(found)
    }

    fn label_of<'a>(&self, folder: &'a str) -> &'a str {
        self.known.get().and_then(|k| k.get(folder).copied()).unwrap_or(folder)
    }

    // ---- Reading messages ----

    /// The labels of a message, except for its folder.
    fn other_labels(&self, v: &Value, folder: &str, f: &Folders) -> Vec<String> {
        let mut l: Vec<String> = categories(v).filter(|c| f.categories.contains(*c)).map(|c| format!("{CATEGORY}{c}")).collect();
        let mut add = |on: bool, label: &str| l.extend(on.then(|| label.to_string()));
        add(v["isRead"] == false, UNREAD);
        add(v["flag"]["flagStatus"] == "flagged", FLAGGED);
        add(self.label_of(folder) == INBOX && v["inferenceClassification"] == "focused", FOCUSED);
        l
    }

    fn read_header(&self, v: &Value, folder: &str, f: &Folders) -> Result<Header> {
        let date = v["receivedDateTime"].as_str().and_then(mail_parser::DateTime::parse_rfc3339);
        let date = date.ok_or(Error::BadAnswer("no date".into()))?.to_timestamp() * 1000;
        let mut labels = self.other_labels(v, folder, f);
        labels.push(self.label_of(folder).into());
        Ok(Header {
            thread: text(&v["conversationId"]).ok_or(Error::BadAnswer("no conversation".into()))?,
            labels,
            date,
            from: person(&v["from"]).or_else(|| person(&v["sender"])).unwrap_or_default(),
            to: people(list(&v["toRecipients"]).chain(list(&v["ccRecipients"]))),
            subject: text(&v["subject"]).unwrap_or_default(),
            snippet: v["bodyPreview"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" "),
            message_id: text(&v["internetMessageId"]).unwrap_or_default(),
            reply_to: people(list(&v["replyTo"])),
            references: more_facts(v).0,
            size: more_facts(v).1,
        })
    }
    /// Keeps the headers from a page of a listing, which saves a request for each of them.
    fn keep_headers(&self, items: &[Value], folder: &str, f: &Folders, since: u64) {
        let whole = |v: &&Value| ["receivedDateTime", "conversationId", "isRead", "subject"].iter().all(|k| v.get(k).is_some());
        let dates = || items.iter().filter_map(|v| v["receivedDateTime"].as_str());
        let (Some(oldest), Some(newest)) = (dates().min(), dates().max()) else { return };
        let batch = Arc::new(Batch { folder: folder.into(), oldest: oldest.into(), newest: newest.into(), facts: OnceCell::new() });
        let read: Vec<_> =
            items.iter().filter(whole).filter_map(|v| Some((v["id"].as_str()?, self.read_header(v, folder, f).ok()?))).collect();
        let mut m = self.memory();
        // A change reported since the page was asked for may be newer than the page.
        if since == m.epoch {
            for (id, h) in read {
                m.keep_header(id, h, &batch);
            }
        }
    }
    /// A header that came with a listing, completed with what the listing could not include.
    async fn kept_header(&self, id: &str) -> Option<Header> {
        let batch = self.memory().headers.get(id)?.1.clone();
        let facts = batch.facts.get_or_init(|| async { self.more_facts_of(&batch).await.ok() }).await;
        let mut m = self.memory();
        // It may be out of date by now, and then it is gone.
        let mut h = m.headers.remove(id)?.0;
        (h.references, h.size) = facts.as_ref()?.get(id)?.clone();
        Some(h)
    }
    /// As urgent as the listing itself, which waits for it.
    async fn more_facts_of(&self, b: &Batch) -> Result<HashMap<String, (String, i64)>> {
        // Microsoft compares times more precisely than it shows them, so the last second has to fit as well.
        let end = mail_parser::DateTime::parse_rfc3339(&b.newest).map(|d| mail_parser::DateTime::from_timestamp(d.to_timestamp() + 1));
        let end = end.map_or_else(|| b.newest.clone(), |d| d.to_rfc3339());
        let mut c = self
            .graph
            .get(&format!("me/mailFolders/{}/messages", b.folder), Priority::Urgent)
            .query("$select", "id")
            .query("$expand", MORE_FIELDS)
            .query("$filter", &format!("receivedDateTime ge {} and receivedDateTime le {}", b.oldest, end))
            .query("$orderby", "receivedDateTime desc")
            .query("$top", "500");
        let mut found = HashMap::new();
        // A little more than one page fits, when several messages arrived in the same second.
        for _ in 0..3 {
            let v = c.json().await?;
            found.extend(list(&v["value"]).filter_map(|v| Some((text(&v["id"])?, more_facts(v)))));
            let Some(next) = v["@odata.nextLink"].as_str() else { break };
            c = self.graph.get(next, Priority::Urgent);
        }
        Ok(found)
    }

    // ---- Changes ----

    /// What a report about one message means. It may leave out what stayed the same.
    fn describe(&self, v: &Value, folder: &str, f: &Folders, out: &mut Vec<Change>) {
        let Some(id) = text(&v["id"]) else { return };
        let has = |k: &str| v.get(k).is_some();
        let mut on = self.other_labels(v, folder, f);
        let mut off: Vec<String> = vec![];
        let mut absent = |known: bool, l: &str| {
            if known && !on.iter().any(|o| o == l) {
                off.push(l.into());
            }
        };
        absent(has("isRead"), UNREAD);
        absent(has("flag"), FLAGGED);
        absent(has("inferenceClassification") || self.label_of(folder) != INBOX, FOCUSED);
        for c in &f.categories {
            absent(has("categories"), &format!("{CATEGORY}{c}"));
        }
        on.push(self.label_of(folder).into());
        out.push(Change::Added(id.clone()));
        if self.label_of(folder) == DRAFTS {
            // A draft keeps its ID while it is written.
            out.push(Change::Edited(id.clone()));
        }
        out.push(Change::LabelsAdded(id.clone(), on));
        if !off.is_empty() {
            out.push(Change::LabelsRemoved(id, off));
        }
    }
    /// The labels a message loses when it leaves a folder.
    fn leave(&self, folder: &str) -> Vec<String> {
        let l = self.label_of(folder);
        let mut v = vec![l.to_string()];
        v.extend((l == INBOX).then(|| FOCUSED.to_string()));
        v
    }

    /// Finds out where messages went that left a folder. Returns false if a comparison has to do that.
    async fn follow(&self, gone: Vec<(String, String)>, out: &mut Vec<Change>) -> Result<bool> {
        // A draft that was sent is now a message with the same ID. It may have changed until the last moment.
        out.extend(gone.iter().filter(|(_, from)| self.label_of(from) == DRAFTS).map(|(id, _)| Change::Edited(id.clone())));
        let mut unknown = vec![];
        if gone.len() > LOOK_UP {
            unknown = gone;
        } else {
            let mut look: JoinSet<(String, String, Result<Value>)> = JoinSet::new();
            for (id, from) in gone {
                let g = self.graph.clone();
                look.spawn(async move {
                    let r = g.get(&format!("me/messages/{id}"), Priority::Urgent).query("$select", "parentFolderId").json().await;
                    (id, from, r)
                });
            }
            while let Some(r) = look.join_next().await {
                let Ok((id, from, r)) = r else { continue };
                match r {
                    Ok(v) => {
                        let now = v["parentFolderId"].as_str().unwrap_or("");
                        if !self.is_visible(now).await? {
                            out.push(Change::Deleted(id));
                            continue;
                        }
                        if now != from {
                            out.push(Change::LabelsRemoved(id.clone(), self.leave(&from)));
                        }
                        out.push(Change::LabelsAdded(id, vec![self.label_of(now).into()]));
                    }
                    Err(Error::NotFound) => out.push(Change::Deleted(id)),
                    Err(_) => unknown.push((id, from)),
                }
            }
        }
        let known = unknown.is_empty();
        out.extend(unknown.into_iter().map(|(id, from)| Change::LabelsRemoved(id, self.leave(&from))));
        Ok(known)
    }

    /// Chooses the folders to ask about now, and how long to wait for each.
    fn choose(&self, p: &Places, continuing: bool) -> Vec<(String, Option<String>, Duration)> {
        let now = Instant::now();
        let most = self.graph.deadline;
        let mut m = self.memory();
        m.changed.retain(|f| p.folders.contains_key(f));
        m.records.retain(|f, _| p.folders.contains_key(f));
        let rests = |f: &str| m.records.get(f).and_then(|r| r.rest_until).is_some_and(|t| t > now);
        let asked = |f: &str| m.records.get(f).and_then(|r| r.asked);
        let fresh = |f: &str| continuing && asked(f).is_some_and(|t| now - t < most / 6);
        let label = |f: &str| self.label_of(f).to_string();
        let mut ready: Vec<&String> = p.folders.keys().filter(|f| !rests(f)).collect();
        // Longest ago first, so that every folder has its turn.
        ready.sort_by_key(|f| asked(f));
        let mut chosen: Vec<&String> = vec![];
        let mut take = |n: usize, want: &dyn Fn(&str) -> bool| {
            let l: Vec<&String> = ready.iter().copied().filter(|f| !chosen.contains(f) && want(f)).take(n).collect();
            chosen.extend(l);
        };
        let done = |f: &str| p.folders[f].done();
        take(3, &|f| [INBOX, "SENT", DRAFTS].contains(&label(f).as_str()) && (!done(f) || !fresh(f)));
        take(2, &|f| !done(f));
        take(8, &|f| done(f) && m.changed.contains(f));
        if !continuing {
            take(5, &done);
        }
        let l = chosen.into_iter().map(|f| {
            // One slow folder must not hold up the others for long, so patience grows only with need.
            let tries = m.records.get(f).map_or(0, |r| r.failures);
            (f.clone(), p.folders[f].link.clone(), (most / 5 * (1 << tries.min(3))).min(most))
        });
        l.collect()
    }

    /// New mail, while the first walk through the inbox is still going on.
    async fn probe(&self) -> Result<Vec<Change>> {
        {
            let mut m = self.memory();
            if m.probed.is_some_and(|t| t.elapsed() < self.graph.deadline / 6) {
                return Ok(vec![]);
            }
            m.probed = Some(Instant::now());
        }
        let c = self.graph.get("me/mailFolders/inbox/messages", Priority::Urgent);
        let v = c.query("$select", "id").query("$orderby", "receivedDateTime desc").query("$top", "20").json().await?;
        let now: HashSet<String> = list(&v["value"]).filter_map(|m| text(&m["id"])).collect();
        let mut m = self.memory();
        let new = now.difference(&m.probe).cloned().map(Change::Added).collect();
        m.probe = now;
        Ok(new)
    }

    /// The place before the first walk through a folder. Drafts are never passed over quietly, because a
    /// comparison finds only new messages, not changed ones.
    fn beginning(&self, folder: &str, quiet: bool) -> Place {
        Place { quiet: quiet && self.label_of(folder) != DRAFTS, ..Place::default() }
    }
    fn fresh_start(&self, f: &Folders) -> Places {
        Places { compare: true, folders: f.all.keys().map(|id| (id.clone(), self.beginning(id, true))).collect() }
    }

    // ---- Listing ----

    /// A listing can be faster than its headers are saved. Headers that no longer fit would have to be
    /// downloaded one by one, at a hundredth of the speed, so the listing waits a while. Pauses are normal,
    /// because downloads also take full messages and the oldest headers first, such as those lost by quitting.
    async fn let_headers_drain(&self) {
        let look = || {
            let m = self.memory();
            (m.headers.len() > RESERVE, m.headers_asked)
        };
        let (mut full, before) = look();
        let end = Instant::now() + self.graph.deadline;
        while full && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(100).min(self.graph.deadline / 10)).await;
            full = look().0;
        }
        // Some messages may have been deleted before their turn came. Nobody asks for those.
        if full && look().1 == before && self.wanted.load(Ordering::Relaxed) == 0 {
            let mut m = self.memory();
            m.headers.clear();
            m.header_order.clear();
        }
    }

    /// Walks through one more page of a listing. Returns its IDs, and where to continue.
    /// `keep` says whether its headers may be needed.
    async fn walk(&self, mut at: Walk, keep: bool) -> Result<(Vec<String>, Option<Walk>)> {
        let Some(folder) = at.left.last().cloned() else { return Ok((vec![], None)) };
        self.memory().listing = Some(Instant::now());
        if keep {
            self.let_headers_drain().await;
        }
        let epoch = self.memory().epoch;
        let size = self.memory().page;
        let a = page(&self.graph, &folder, at.link.as_deref(), size, self.graph.deadline).await;
        self.memory().note_page(size, &a);
        let a = match a {
            Ok(a) => a,
            Err(Error::NotFound) => {
                // Deleted meanwhile.
                at.left.pop();
                at.link = None;
                return Ok((vec![], Some(at)));
            }
            Err(Error::PositionRejected) if at.link.is_some() => {
                // This walk took too long. Begin again with this folder only.
                if let Some(l) = self.memory().listings.get_mut(&at.number)
                    && let Some(n) = l.folders.iter().position(|f| *f == folder)
                {
                    l.entries.retain(|e| e.folder != n as u32);
                }
                at.link = None;
                return Ok((vec![], Some(at)));
            }
            Err(e) => return Err(e),
        };
        let items: Vec<Value> = a.items.into_iter().filter(|v| v.get("@removed").is_none()).collect();
        let f = self.with_categories_of(items.iter()).await?;
        if keep {
            self.keep_headers(&items, &folder, &f, epoch);
        }
        let ids: Vec<String> = items.iter().filter_map(|v| text(&v["id"])).collect();
        at.link = a.more.then_some(a.link);
        if at.link.is_none() {
            at.left.pop();
        }
        let mut m = self.memory();
        m.listing = (!at.left.is_empty()).then(Instant::now);
        if let Some(l) = m.listings.get_mut(&at.number) {
            let n = l.folders.iter().position(|x| *x == folder).unwrap_or_else(|| {
                l.folders.push(folder.clone());
                l.folders.len() - 1
            });
            l.entries.extend(
                items
                    .iter()
                    .filter_map(|v| Some(Entry { id: text(&v["id"])?, folder: n as u32, labels: self.other_labels(v, &folder, &f) })),
            );
        }
        if at.left.is_empty() {
            // A listing that a restart interrupted lacks its first part, so it cannot answer for labels.
            m.complete = m.listings.remove(&at.number).map(|l| (at.number, Arc::new(l), Instant::now()));
            return Ok((ids, None));
        }
        Ok((ids, Some(at)))
    }
    async fn begin_walk(&self) -> Result<Walk> {
        let f = self.folders().await?;
        let mut left: Vec<String> = f.all.keys().cloned().collect();
        // Taken from the end, so the folders that matter most go last.
        let rank = |id: &String| [DRAFTS, "SENT", INBOX].iter().position(|l| *l == self.label_of(id)).map_or(0, |n| n + 1);
        left.sort_by_key(rank);
        let mut m = self.memory();
        // The time makes it differ from any number that was saved before a restart.
        let number = (m.last_listing + 1).max(crate::store::now_ms() as u64);
        m.last_listing = number;
        m.complete = None;
        m.listings.insert(number, Listing::default());
        while m.listings.len() > 2 {
            m.listings.pop_first();
        }
        Ok(Walk { number, left, link: None })
    }
}

/// Where a listing continues. It outlives the program, but the labels noted along the way do not.
#[derive(Serialize, Deserialize)]
struct Walk {
    number: u64,
    left: Vec<String>,
    link: Option<String>,
}
#[derive(Serialize, Deserialize)]
enum Token {
    Walk(Walk),
    /// In a finished listing: its number, and how far.
    Read(u64, usize),
}
impl Token {
    fn write(&self) -> String {
        serde_json::to_string(self).expect("plain data")
    }
}

impl MailProvider for Outlook {
    fn resting(&self) -> Option<bool> {
        Some(self.graph.is_resting())
    }
    async fn position(&self) -> Result<Position> {
        if let Some(p) = self.memory().restart.take() {
            return Ok(p.position());
        }
        Ok(self.fresh_start(&*self.folders().await?).position())
    }

    async fn labels(&self) -> Result<Vec<Label>> {
        // This comes before each comparison, which should not depend on earlier reports.
        let f = self.refresh_folders(true).await?;
        let f = {
            let _one = self.loading.lock().await;
            self.load_categories((*f).clone()).await?
        };
        let mut l = vec![Label { id: FLAGGED.into(), name: "Flagged".into() }, Label { id: FOCUSED.into(), name: "Focused".into() }];
        for (id, (name, parent)) in &f.all {
            // The top folder is not on the list, so its name is left out.
            let (mut path, mut up) = (name.clone(), parent);
            for _ in 0..50 {
                let Some((n, p)) = f.all.get(up) else { break };
                path = format!("{n}/{path}");
                up = p;
            }
            l.push(Label { id: self.label_of(id).into(), name: path });
        }
        l.extend(f.categories.iter().map(|c| Label { id: format!("{CATEGORY}{c}"), name: c.clone() }));
        Ok(l)
    }

    async fn list(&self, label: Option<&str>, at: Option<&str>) -> Result<Page> {
        let token = at.map(|t| serde_json::from_str(t).map_err(|_| Error::PositionRejected)).transpose()?;
        let (token, label) = match (token, label) {
            (None, None) => (Token::Walk(self.begin_walk().await?), None),
            // One listing answers for every label.
            (None, Some(l)) => {
                let last = self.memory().complete.as_ref().map(|c| c.0);
                let token = match last {
                    Some(n) => Token::Read(n, 0),
                    None => Token::Walk(self.begin_walk().await?),
                };
                (token, Some(l))
            }
            (Some(t), l) => (t, l),
        };
        match (token, label) {
            (Token::Walk(w), None) => {
                let (ids, next) = self.walk(w, true).await?;
                Ok(Page { ids, next: next.map(|w| Token::Walk(w).write()) })
            }
            (Token::Walk(w), Some(_)) => {
                let n = w.number;
                if !self.memory().listings.contains_key(&n) {
                    return Err(Error::PositionRejected); // InWatch was closed part way.
                }
                // This only looks up labels. The messages themselves were listed before.
                let next = self.walk(w, false).await?.1.map_or(Token::Read(n, 0), Token::Walk);
                Ok(Page { ids: vec![], next: Some(next.write()) })
            }
            (Token::Read(n, from), label) => {
                let l = {
                    let mut m = self.memory();
                    let c = m.complete.as_mut().filter(|c| c.0 == n).ok_or(Error::PositionRejected)?;
                    c.2 = Instant::now();
                    c.1.clone()
                };
                let label = label.ok_or(Error::PositionRejected)?;
                let has = |e: &&Entry| self.label_of(&l.folders[e.folder as usize]) == label || e.labels.iter().any(|x| x == label);
                let mut to = from;
                let mut ids = vec![];
                while to < l.entries.len() && ids.len() < CHUNK {
                    ids.extend(l.entries.get(to).filter(has).map(|e| e.id.clone()));
                    to += 1;
                }
                Ok(Page { ids, next: (to < l.entries.len()).then(|| Token::Read(n, to).write()) })
            }
        }
    }

    /// Reports each folder that answered, then what went wrong with the others. So one broken folder
    /// stays visible as a problem, but holds nothing else up.
    async fn changes(&self, since: &Position) -> Result<Changes> {
        let before: Places = serde_json::from_str(since.as_str()).map_err(|_| Error::PositionRejected)?;
        let continuing = std::mem::take(&mut self.memory().continuing);
        let folders = if continuing { self.folders().await? } else { self.refresh_folders(false).await? };
        let mut p = before.clone();
        let walking = p.folders.values().any(|x| x.quiet);
        for id in folders.all.keys().filter(|id| !before.folders.contains_key(*id)) {
            p.folders.insert(id.clone(), self.beginning(id, walking));
        }
        p.folders.retain(|id, _| folders.all.contains_key(id));
        // Its messages went with it, and only a comparison can tell which ones those were.
        p.compare |= before.folders.keys().any(|id| !p.folders.contains_key(id));

        let mut asking: JoinSet<(String, Result<Answer>)> = JoinSet::new();
        let size = self.memory().page;
        for (id, link, wait) in self.choose(&p, continuing) {
            let g = self.graph.clone();
            asking.spawn(async move {
                let r = page(&g, &id, link.as_deref(), size, wait).await;
                (id, r)
            });
        }
        let first_walk = p.folders.iter().any(|(id, x)| !x.done() && x.quiet && self.label_of(id) == INBOX);
        let (mut items, mut account_problem) = (vec![], None);
        if first_walk {
            match self.probe().await {
                Ok(new) => items.extend(new),
                Err(e) if e.affects_account() => account_problem = Some(e),
                Err(_) => {}
            }
        }
        let (mut reports, mut gone) = (vec![], vec![]);
        let mut enough: Option<Instant> = None;
        loop {
            let next = match enough {
                // There is news already. Slow folders get another turn right after it is saved.
                Some(t) => tokio::time::timeout_at(t, asking.join_next()).await.unwrap_or(None),
                None => asking.join_next().await,
            };
            let Some(r) = next else { break };
            let Ok((id, r)) = r else { continue };
            let place = p.folders.get_mut(&id).expect("chosen from here");
            let mut m = self.memory();
            m.note_page(size, &r);
            let record = m.records.entry(id.clone()).or_default();
            let now = Instant::now();
            record.asked = Some(now);
            match r {
                Ok(a) => {
                    *record = Record { asked: Some(now), ..Record::default() };
                    let quiet = place.quiet;
                    *place = Place { link: Some(a.link), part: a.more, quiet: quiet && a.more };
                    if !a.more {
                        m.changed.remove(&id);
                    }
                    drop(m);
                    if !quiet && !a.items.is_empty() {
                        enough.get_or_insert(now + self.graph.deadline / 10);
                    }
                    reports.push((id, quiet, a.items));
                }
                Err(e) if e.affects_account() => account_problem = Some(e),
                Err(Error::PositionRejected) if place.link.is_some() => {
                    *place = self.beginning(&id, true);
                    p.compare = true;
                }
                Err(e) => {
                    record.failures += 1;
                    record.rest_until = Some(now + (self.graph.deadline / 5 * (1 << record.failures.min(6))));
                    // The first waits are short, so running out of them is not a problem yet.
                    if e != Error::NoAnswer || record.failures > 2 {
                        record.problem = Some(e.clone());
                    }
                    if e == Error::NotFound {
                        m.folders_link = None; // Probably deleted. The folder list will tell.
                    }
                }
            }
        }

        let folders = self.with_categories_of(reports.iter().flat_map(|r| &r.2)).await?;
        for (id, quiet, values) in &reports {
            if *quiet {
                continue;
            }
            {
                let mut m = self.memory();
                m.epoch += u64::from(!values.is_empty());
                for v in values.iter().filter_map(|v| v["id"].as_str()) {
                    m.headers.remove(v);
                }
            }
            for v in values {
                match (v.get("@removed"), text(&v["id"])) {
                    (Some(_), Some(m)) => gone.push((m, id.clone())),
                    _ => self.describe(v, id, &folders, &mut items),
                }
            }
        }
        p.compare |= !self.follow(gone, &mut items).await?;

        let mut m = self.memory();
        if m.complete.as_ref().is_some_and(|c| c.2.elapsed() > self.graph.deadline * 10) {
            m.complete = None; // It can be large, and the comparison is over.
        }
        let progress = !items.is_empty() || p.is_ahead_of(&before);
        if !progress {
            if let Some(e) = account_problem {
                return Err(e);
            }
            // Not too often, or a steady stream of deletions would keep starting it over.
            let recently = m.restarted.is_some_and(|t| t.elapsed() < self.graph.deadline * 10);
            // A comparison starts a new listing. One that is almost done must not be thrown away for it.
            let listing = m.listing.is_some_and(|t| t.elapsed() < self.graph.deadline * 4);
            if p.compare && !recently && !listing && p.folders.values().all(Place::done) {
                m.restarted = Some(Instant::now());
                m.restart = Some(Places { compare: false, ..p });
                return Err(Error::PositionRejected);
            }
            if let Some(e) = m.records.values().find_map(|r| r.problem.clone()) {
                return Err(e);
            }
        }
        let now = Instant::now();
        let can_go_on = |id: &String, x: &Place| {
            let rests = m.records.get(id).and_then(|r| r.rest_until).is_some_and(|t| t > now);
            !rests && (!x.done() || m.changed.contains(id))
        };
        let more = progress || p.folders.iter().any(|(id, x)| can_go_on(id, x));
        m.continuing = more;
        Ok(Changes { items, next: p.position(), more })
    }

    async fn header(&self, id: &str, p: Priority) -> Result<Header> {
        self.memory().headers_asked += 1;
        self.wanted.fetch_add(1, Ordering::Relaxed);
        let _wanted = Wanted(&self.wanted);
        if let Some(h) = self.kept_header(id).await {
            return Ok(h);
        }
        let c = self.graph.get(&format!("me/messages/{id}"), p);
        let v = c.query("$select", FIELDS).query("$expand", MORE_FIELDS).json().await?;
        let folder = v["parentFolderId"].as_str().ok_or(Error::BadAnswer("no folder".into()))?;
        if !self.is_visible(folder).await? {
            return Err(Error::NotFound);
        }
        let f = self.with_categories_of(std::iter::once(&v)).await?;
        self.read_header(&v, folder, &f)
    }

    fn not_needed(&self, ids: &[String]) {
        let mut m = self.memory();
        for id in ids {
            m.headers.remove(id);
        }
    }

    async fn content(&self, id: &str, p: Priority) -> Result<Content> {
        let c = self.graph.get(&format!("me/messages/{id}"), p).query("$select", "body,hasAttachments");
        let v = c.deadline(self.graph.deadline * 2).json().await?;
        let body = text(&v["body"]["content"]).ok_or(Error::BadAnswer("no message text".into()))?;
        let mut c = Content::default();
        // Microsoft does not count pictures inside the text as attachments.
        let files = v["hasAttachments"] == true || body.contains("cid:");
        if v["body"]["contentType"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("text")) {
            c.text = Some(body);
        } else {
            c.html = Some(body);
        }
        let mut link = files.then(|| format!("me/messages/{id}/attachments"));
        let mut first = true;
        while let Some(l) = link {
            let mut r = self.graph.get(&l, p);
            if std::mem::take(&mut first) {
                r = r.query("$select", "id,name,contentType,size,isInline,microsoft.graph.fileAttachment/contentId");
            }
            let v = r.json().await?;
            for a in list(&v["value"]) {
                let id = text(&a["id"]).ok_or(Error::BadAnswer("no attachment ID".into()))?;
                let kind = a["@odata.type"].as_str().unwrap_or("");
                let item = kind.ends_with("itemAttachment");
                c.attachments.push(Attachment {
                    part: id.clone(),
                    // The third kind is only a link to a file in the cloud.
                    remote_id: (!kind.ends_with("referenceAttachment")).then_some(id),
                    name: text(&a["name"]).unwrap_or_default() + if item { ".eml" } else { "" },
                    mime: text(&a["contentType"])
                        .unwrap_or_else(|| if item { "message/rfc822" } else { "application/octet-stream" }.into()),
                    content_id: text(&a["contentId"]),
                    size: a["size"].as_i64().unwrap_or(0),
                    data: None,
                });
            }
            link = text(&v["@odata.nextLink"]);
        }
        if v["@odata.type"].as_str().is_some_and(|t| t.ends_with("eventMessageResponse")) {
            c.proposal = self.proposal(id, p).await?;
        }
        Ok(c)
    }

    async fn attachment(&self, message: &str, id: &str, p: Priority) -> Result<Vec<u8>> {
        // The connection may be slow, but it may not go quiet for longer than the deadline.
        let c = self.graph.get(&format!("me/messages/{message}/attachments/{id}/$value"), p);
        c.deadline(self.graph.deadline * 20).bytes().await
    }
    async fn search(&self, q: &Search, most: usize) -> Result<Option<Vec<String>>> {
        // Marks and categories cannot be asked for in the same request. The core checks them afterwards.
        let folder = q.label.as_deref().map(|l| if l == FOCUSED { INBOX } else { l }).filter(|l| is_folder(l));
        let path = match folder {
            Some(l) => format!("me/mailFolders/{}/messages", WELL_KNOWN.iter().find(|w| w.1 == l).map_or(l, |w| w.0)),
            None => "me/messages".into(),
        };
        let words = search_words(q);
        let c = self.graph.get(&path, Priority::Urgent).query("$select", "id").query("$top", &most.min(250).to_string());
        // Without anything to search for, an ordinary list has the same answer.
        let c = if words.is_empty() { c.query("$orderby", "receivedDateTime desc") } else { c.query("$search", &format!("\"{words}\"")) };
        match c.json().await {
            Ok(v) => Ok(Some(list(&v["value"]).filter_map(|m| text(&m["id"])).collect())),
            Err(Error::NotFound) if folder.is_some() => Ok(Some(vec![])), // The folder is gone.
            Err(e) => Err(e),
        }
    }
    /// Microsoft counts some of its own data as well. A download that was cut off still cannot pass as
    /// complete, because the server states its length up front.
    fn exact_sizes(&self) -> bool {
        false
    }

    fn waiting_for_quota(&self) -> bool {
        self.graph.is_waiting()
    }
}

/// A search in Microsoft's query language, still without the quotation marks around it. Everything typed
/// is quoted, so that it can only mean itself.
fn search_words(q: &Search) -> String {
    let typed = |before: &str, s: &str| -> Vec<String> {
        let plain = |p: &str| p.replace('\\', " ");
        pieces(s).into_iter().map(|(p, _)| format!("{before}\\\"{}\\\"", plain(p))).collect()
    };
    let mut out = [typed("", &q.text), typed("from:", &q.from), typed("to:", &q.to)].concat();
    // Only whole days are possible, and their time zone is not documented. A day more on each side is safe.
    let day = |ms: i64, more: i64| {
        let t = jiff::Timestamp::from_millisecond(ms.saturating_add(more * 86_400_000)).ok()?;
        Some(t.strftime("%Y-%m-%d").to_string())
    };
    out.extend(q.after.and_then(|a| day(a, -1)).map(|d| format!("received>={d}")));
    out.extend(q.before.and_then(|b| day(b, 1)).map(|d| format!("received<={d}")));
    out.extend(q.with_files.then(|| "hasAttachments:true".to_string()));
    out.join(" AND ")
}

/// Whether a label stands for a folder. Every message is in exactly one.
fn is_folder(label: &str) -> bool {
    ![UNREAD, FLAGGED, FOCUSED].contains(&label) && !label.starts_with(CATEGORY)
}
/// A folder made by the person. Categories are not folders.
pub(crate) fn is_own_folder(label: &str) -> bool {
    is_folder(label) && !WELL_KNOWN.iter().any(|w| w.1 == label)
}

/// Completes a change, so that the message ends up in exactly one folder. Arriving in one means leaving
/// the other, and leaving without a destination means going to the archive. Spelled out like this,
/// Undo knows where the message came from. `carried` are the labels it has now.
pub(crate) fn complete_change(carried: &[String], mut wanted: Vec<(String, bool)>) -> Vec<(String, bool)> {
    let leaves = |w: &[(String, bool)], l: &String| w.iter().any(|(x, on)| x == l && !on);
    let target = match wanted.iter().rfind(|(l, on)| *on && is_folder(l)) {
        Some((l, _)) => l.clone(),
        None if carried.iter().any(|l| is_folder(l) && leaves(&wanted, l)) => ARCHIVE.into(),
        None => return wanted,
    };
    wanted.retain(|(l, _)| !is_folder(l));
    if target != INBOX {
        // Only the inbox is divided into Focused and Other.
        wanted.retain(|(l, _)| l != FOCUSED);
        wanted.extend(carried.iter().filter(|l| *l == FOCUSED).map(|l| (l.clone(), false)));
    }
    wanted.extend(carried.iter().filter(|l| is_folder(l) && **l != target).map(|l| (l.clone(), false)));
    wanted.push((target, true));
    wanted
}

/// Moves, flags, categorizes and marks mail as read. It never erases anything: deleting is a move to
/// Deleted Items.
pub struct OutlookChanger {
    graph: Arc<Graph>,
    memory: Arc<Mutex<Memory>>,
}

/// A change in Microsoft's terms.
#[derive(Default)]
struct Edit {
    fields: serde_json::Map<String, Value>,
    add: Vec<String>,
    remove: Vec<String>,
    folder: Option<String>,
}
impl Edit {
    fn new(add: &[String], remove: &[String]) -> Result<Self> {
        let mut e = Edit::default();
        let all = add.iter().map(|l| (l, true)).chain(remove.iter().map(|l| (l, false)));
        for (l, on) in all {
            match l.as_str() {
                UNREAD => drop(e.fields.insert("isRead".into(), json!(!on))),
                FLAGGED => {
                    e.fields.insert("flag".into(), json!({"flagStatus": if on { "flagged" } else { "notFlagged" }}));
                }
                FOCUSED => drop(e.fields.insert("inferenceClassification".into(), json!(if on { "focused" } else { "other" }))),
                "SENT" | DRAFTS | OUTBOX if on => return Err(Error::Refused("messages cannot be moved there".into())),
                l => match l.strip_prefix(CATEGORY) {
                    Some(c) => if on { &mut e.add } else { &mut e.remove }.push(c.into()),
                    // Leaving a folder happens by arriving in another.
                    None if on => e.folder = Some(l.into()),
                    None => {}
                },
            }
        }
        if e.folder.as_ref().is_some_and(|f| f != INBOX) {
            // It loses its place in Focused only because it leaves the inbox.
            e.fields.remove("inferenceClassification");
        }
        Ok(e)
    }

    async fn apply(&self, g: &Graph, id: &str) -> Result<()> {
        let path = format!("me/messages/{id}");
        let mut fields = self.fields.clone();
        let mut patch = g.call(Method::PATCH, &path, Priority::Urgent);
        if !self.add.is_empty() || !self.remove.is_empty() {
            // Categories can only be replaced as a whole. The tag makes this fail if they change meanwhile.
            let v = g.get(&path, Priority::Urgent).query("$select", "categories").json().await?;
            let before: Vec<&str> = categories(&v).collect();
            let mut now: Vec<&str> = before.iter().copied().filter(|c| !self.remove.iter().any(|r| r == c)).collect();
            now.extend(self.add.iter().map(String::as_str).filter(|c| !before.contains(c)));
            if now != before {
                fields.insert("categories".into(), json!(now));
                if let Some(tag) = v["@odata.etag"].as_str() {
                    patch = patch.header("if-match", tag);
                }
            }
        }
        if !fields.is_empty() {
            patch.json_body(&Value::Object(fields)).json().await?;
        }
        if let Some(f) = &self.folder {
            let to = WELL_KNOWN.iter().find(|w| w.1 == f).map_or(f.as_str(), |w| w.0);
            let r = g.call(Method::POST, &format!("{path}/move"), Priority::Urgent).json_body(&json!({"destinationId": to})).json().await;
            if r == Err(Error::NotFound) {
                // Either the message or the folder is gone.
                return match g.get(&format!("me/mailFolders/{to}"), Priority::Urgent).query("$select", "id").json().await {
                    Err(Error::NotFound) => Err(Error::Refused("that folder does not exist".into())),
                    Err(e) => Err(e),
                    Ok(_) => Err(Error::NotFound),
                };
            }
            r?;
        }
        Ok(())
    }
}

impl ChangeProvider for OutlookChanger {
    /// Microsoft has no request for several messages, so this is only how many are reported together.
    const MOST: usize = 20;
    async fn change(&self, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
        let edit = Arc::new(Edit::new(add, remove)?);
        let mut left = ids.iter().cloned();
        let mut working: JoinSet<(String, Result<()>)> = JoinSet::new();
        let mut outcome = Ok(());
        loop {
            // Two at a time leave room for new mail. After a failure of the account, no more are begun.
            while working.len() < 2
                && matches!(outcome, Ok(()) | Err(Error::NotFound | Error::Refused(_)))
                && let Some(id) = left.next()
            {
                let (g, edit) = (self.graph.clone(), edit.clone());
                working.spawn(async move {
                    let mut r = edit.apply(&g, &id).await;
                    for _ in 0..3 {
                        if !matches!(r, Err(Error::Server(409 | 412))) {
                            break;
                        }
                        r = edit.apply(&g, &id).await; // Something else changed it at the same moment.
                    }
                    (id, r)
                });
            }
            let Some(done) = working.join_next().await else { return outcome };
            let Ok((id, r)) = done else {
                outcome = Err(Error::NoAnswer);
                continue;
            };
            {
                // What was downloaded before is out of date now.
                let mut m = self.memory.lock().unwrap();
                m.epoch += 1;
                m.headers.remove(&id);
            }
            match r {
                Ok(()) => {}
                Err(Error::Server(400 | 422)) => outcome = outcome.and(Err(Error::Refused("this change is not possible".into()))),
                Err(e @ (Error::NotFound | Error::Refused(_))) => outcome = outcome.and(Err(e)),
                Err(e) => outcome = Err(e),
            }
        }
    }
}

/// Sends mail by saving a draft and then sending that draft. It changes nothing else.
///
/// The draft and the sent message have the same ID, so InWatch can always ask what became of it.
pub struct OutlookSender {
    graph: Graph,
    aliases: bool,
    drafts: OnceCell<String>,
}

/// The largest message to save in one request. Microsoft allows 4 MB, after encoding.
const AT_ONCE: usize = 2_900_000;
/// Larger files are uploaded in pieces of this size.
const PIECE: usize = 3 * 1024 * 1024;
/// Microsoft takes files in pieces from 3 MB on, and in one request below that, but does not say whether
/// those are 3,000,000 bytes. Between this size and [`PIECE`], try the first and then the second.
const IN_PIECES: usize = 2_990_000;
/// Marks a draft whose files are still on their way, so that it can never be taken for a finished one.
const UNFINISHED: &str = "unfinished-";

impl OutlookSender {
    /// Offers the account's other addresses for sending too. Do this only where the organization has
    /// switched on sending from aliases. Elsewhere Microsoft puts the main address in without a word.
    pub fn with_aliases(mut self, on: bool) -> Self {
        self.aliases = on;
        self
    }
    fn call(&self, m: Method, path: &str) -> Call<'_> {
        self.graph.call(m, path, Priority::Send)
    }
    fn get(&self, path: &str) -> Call<'_> {
        self.call(Method::GET, path)
    }
    async fn drafts(&self) -> Result<&String> {
        let id = || async {
            let v = self.get("me/mailFolders/drafts").query("$select", "id").json().await?;
            text(&v["id"]).ok_or(Error::BadAnswer("no folder ID".into()))
        };
        self.drafts.get_or_try_init(id).await
    }
    /// Whether an item is still a draft, and its folder. `None` if it is gone.
    async fn look(&self, id: &str) -> Result<Option<(bool, String)>> {
        match self.get(&format!("me/messages/{id}")).query("$select", "isDraft,parentFolderId").json().await {
            Ok(v) => {
                let draft = v["isDraft"].as_bool().ok_or(Error::BadAnswer("no draft state".into()))?;
                Ok(Some((draft, text(&v["parentFolderId"]).unwrap_or_default())))
            }
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }
    async fn create(&self, raw: &[u8]) -> Result<String> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let v = self.call(Method::POST, "me/messages").body("text/plain", STANDARD.encode(raw).into_bytes()).json().await?;
        text(&v["id"]).ok_or(Error::BadAnswer("no draft ID".into()))
    }
    async fn attach(&self, draft: &str, f: &File<'_>) -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let at = format!("me/messages/{draft}/attachments");
        let mut v = json!({"name": f.name, "contentType": f.mime, "isInline": f.content_id.is_some(), "contentId": f.content_id});
        let mut session = Err(Error::Refused(String::new()));
        if f.data.len() >= IN_PIECES {
            let mut v = v.clone();
            v["attachmentType"] = json!("file");
            v["size"] = json!(f.data.len());
            session = self.call(Method::POST, &format!("{at}/createUploadSession")).json_body(&json!({"AttachmentItem": v})).json().await;
        }
        let s = match session {
            // Too small to be uploaded in pieces.
            Err(Error::Refused(_)) if f.data.len() < PIECE => {
                v["@odata.type"] = json!("#microsoft.graph.fileAttachment");
                v["contentBytes"] = json!(STANDARD.encode(&f.data));
                return self.call(Method::POST, &at).json_body(&v).json().await.map(drop);
            }
            s => s?,
        };
        let to = s["uploadUrl"].as_str().ok_or(Error::BadAnswer("no upload address".into()))?;
        for (n, piece) in f.data.chunks(PIECE).enumerate() {
            self.graph.upload(to, piece, n * PIECE, f.data.len()).await?;
        }
        Ok(())
    }
}

struct File<'a> {
    name: String,
    mime: String,
    content_id: Option<String>,
    data: Cow<'a, [u8]>,
}

/// Splits a message into one without its files, and those files. The first keeps every header, but has an
/// ID that marks it as unfinished. Also returns the real ID.
fn split<'a>(m: &'a mail_parser::Message<'a>) -> Option<(Vec<u8>, String, Vec<File<'a>>)> {
    let id = m.message_id()?.to_string();
    let raw = m.raw();
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")? + 2;
    let mut out = vec![];
    let mut keep = true;
    for line in raw[..end].split_inclusive(|b| *b == b'\n') {
        if !line.starts_with(b" ") && !line.starts_with(b"\t") {
            let name = String::from_utf8_lossy(line.split(|b| *b == b':').next()?).to_ascii_lowercase();
            keep = !(name.starts_with("content-") || name == "mime-version" || name == "message-id");
        }
        if keep {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(format!("Message-ID: <{UNFINISHED}{id}>\r\nMIME-Version: 1.0\r\n").as_bytes());
    let text = m.text_body().find(|p| matches!(p.kind(), PartKind::Text));
    let html = m.html_body().find(|p| matches!(p.kind(), PartKind::Html));
    let shown = [text, html].map(|p| p.map(|p| p.id()));
    let text = MimePart::new("text/plain", text.and_then(|p| p.text()).unwrap_or_default());
    match html.and_then(|p| p.text()) {
        Some(h) => MimePart::new("multipart/alternative", vec![text, MimePart::new("text/html", h)]).write_part(&mut out),
        None => text.write_part(&mut out),
    }
    let mime = |t: mail_parser::ContentType| t.subtype().map_or(t.ctype().into(), |s| format!("{}/{s}", t.ctype()));
    // Not `attachments()`, which leaves out pictures that are shown in the text.
    let files = m.root().parts().filter(|p| !p.is_multipart() && !shown.contains(&Some(p.id())));
    let files = files.map(|a| File {
        name: a.attachment_name().unwrap_or("attachment").into(),
        mime: a.content_type().map_or("application/octet-stream".into(), mime),
        content_id: a.content_id().map(Into::into),
        data: a.decoded(),
    });
    Some((out, id, files.collect()))
}

impl SendProvider for OutlookSender {
    async fn identities(&self) -> Result<Vec<Identity>> {
        // An account without a mailbox can sign in too. This finds that out.
        self.drafts().await?;
        let v = self.get("me").query("$select", "displayName,mail,userPrincipalName,proxyAddresses").json().await?;
        let main = text(&v["mail"]).filter(|a| !a.is_empty()).or(text(&v["userPrincipalName"]));
        let main = main.ok_or(Error::BadAnswer("no address".into()))?;
        let name = text(&v["displayName"]).unwrap_or_default();
        let one = |address: String, default| Identity { address, name: name.clone(), signature: String::new(), default };
        let mut l = vec![one(main.clone(), true)];
        if self.aliases {
            let others = list(&v["proxyAddresses"]).filter_map(|a| a.as_str()?.split_once(':'));
            // Each organization also has technical addresses that nobody uses.
            let others = others.filter(|(kind, a)| {
                kind.eq_ignore_ascii_case("smtp") && !a.eq_ignore_ascii_case(&main) && !a.to_ascii_lowercase().ends_with(".onmicrosoft.com")
            });
            l.extend(others.map(|(_, a)| one(a.into(), false)));
        }
        Ok(l)
    }

    /// Microsoft works out the conversation from the headers of the message, so `thread` is not needed.
    async fn save_draft(&self, raw: &[u8], _thread: Option<&str>) -> Result<String> {
        if raw.len() <= AT_ONCE {
            return self.create(raw).await;
        }
        let m = MessageParser::new().parse(raw).ok_or(Error::Refused("the message could not be prepared".into()))?;
        let (small, id, files) = split(&m).ok_or(Error::Refused("the message could not be prepared".into()))?;
        let draft = self.create(&small).await?;
        for f in &files {
            self.attach(&draft, f).await?;
        }
        let done = json!({"internetMessageId": format!("<{id}>")});
        self.call(Method::PATCH, &format!("me/messages/{draft}")).json_body(&done).json().await?;
        Ok(draft)
    }

    async fn send_draft(&self, draft: &str) -> Result<String> {
        let c = self.call(Method::POST, &format!("me/messages/{draft}/send"));
        match c.deadline(self.graph.deadline * 2).json().await {
            Ok(_) => Ok(draft.into()),
            // An earlier request may have sent it meanwhile. Then this refusal is not about the message.
            Err(e @ Error::Refused(_)) => match self.look(draft).await? {
                Some((true, _)) => Err(e),
                _ => Err(Error::NoAnswer),
            },
            Err(e) => Err(e),
        }
    }

    async fn draft_exists(&self, draft: &str) -> Result<bool> {
        // While it is being sent it sits in the Outbox, and there it may still be marked as a draft.
        let drafts = self.drafts().await?;
        Ok(self.look(draft).await?.is_some_and(|(is_draft, folder)| is_draft && folder == *drafts))
    }

    async fn delete_draft(&self, draft: &str) -> Result<()> {
        // Its ID stays the same once it is sent, so deleting it could remove a sent message. Recipients
        // can be changed only on a draft. Without any, a request still on its way cannot send it either.
        let path = format!("me/messages/{draft}");
        let nobody = json!({"toRecipients": [], "ccRecipients": [], "bccRecipients": []});
        match self.call(Method::PATCH, &path).json_body(&nobody).json().await {
            Ok(v) if v["isDraft"] == false => return Err(Error::NotFound),
            Ok(_) => {}
            Err(e @ (Error::Refused(_) | Error::Denied(_) | Error::Server(_))) => {
                return Err(match self.look(draft).await? {
                    Some((true, _)) => e,
                    _ => Error::NotFound,
                });
            }
            Err(e) => return Err(e),
        }
        self.call(Method::POST, &format!("{path}/permanentDelete")).json().await.map(drop)
    }

    async fn find_drafts(&self, message_id: &str) -> Result<Vec<String>> {
        let q = format!("internetMessageId eq '<{message_id}>' or internetMessageId eq '<{UNFINISHED}{message_id}>'");
        let c = self.get("me/mailFolders/drafts/messages").query("$filter", &q).query("$select", "id,internetMessageId");
        let v = c.json().await?;
        let mut found = vec![];
        for d in list(&v["value"]) {
            let Some(id) = text(&d["id"]) else { continue };
            if d["internetMessageId"].as_str().is_some_and(|i| i.contains(UNFINISHED)) {
                // Left over from an attempt that was interrupted.
                match self.delete_draft(&id).await {
                    Ok(()) | Err(Error::NotFound) => {}
                    Err(e) => return Err(e),
                }
            } else {
                found.push(id);
            }
        }
        Ok(found)
    }

    async fn find_sent(&self, message_id: &str, draft: Option<&str>) -> Result<Option<String>> {
        if let Some(d) = draft
            && self.is_sent(d).await?
        {
            return Ok(Some(d.into()));
        }
        let c = self.get("me/mailFolders/sentitems/messages").query("$filter", &format!("internetMessageId eq '<{message_id}>'"));
        let v = c.query("$select", "id").json().await?;
        Ok(text(&v["value"][0]["id"]))
    }

    async fn is_sent(&self, id: &str) -> Result<bool> {
        Ok(self.look(id).await?.is_some_and(|(is_draft, _)| !is_draft))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::{Draft, File as Attached, addresses};

    fn outlook() -> Outlook {
        let o = Outlook::new(Tokens::new(crate::auth::App::microsoft("app"), "r".into(), Duration::from_secs(1)));
        o.known.set(HashMap::from([("F1".to_string(), INBOX)])).unwrap();
        o
    }

    #[test]
    fn reads_headers_and_partial_reports() {
        let o = outlook();
        let f = Folders { categories: BTreeSet::from(["Blue".to_string(), "Red".into()]), ..Folders::default() };
        let who = |n: &str, a: &str| json!({"emailAddress": {"name": n, "address": a}});
        let v = json!({"id": "m", "conversationId": "c", "receivedDateTime": "2026-12-23T10:00:00Z", "subject": null,
            "from": who("Last, \"First\"", "a@example.com"), "toRecipients": [who("b@example.com", "b@example.com")], "ccRecipients": [who("C", "c@example.com")],
            "replyTo": [who("", "r@example.com")], "bodyPreview": "one\r\n two", "internetMessageId": "<i@example.com>", "isRead": false,
            "flag": {"flagStatus": "flagged"}, "categories": ["Blue", "Unknown"], "inferenceClassification": "focused",
            "singleValueExtendedProperties": [{"id": "String 0x1039", "value": "<x@y> <z@y>"}, {"id": "Integer 0xe08", "value": "1234"}]});
        let h = o.read_header(&v, "F1", &f).unwrap();
        assert_eq!(h.labels, ["category:Blue", UNREAD, FLAGGED, FOCUSED, INBOX]);
        assert_eq!((h.date, h.size, h.references.as_str(), h.snippet.as_str()), (1_798_020_000_000, 1234, "<x@y> <z@y>", "one two"));
        assert_eq!((h.to.as_str(), h.reply_to.as_str()), ("b@example.com, \"C\" <c@example.com>", "r@example.com"));
        // The rest of InWatch reads names and addresses back from this text.
        assert_eq!(addresses(&h.from), [Address::new("Last, \"First\"", "a@example.com")]);

        let mut out = vec![];
        o.describe(&json!({"id": "m", "isRead": true}), "F1", &f, &mut out);
        let s = format!("{out:?}");
        assert!(s.contains(r#"LabelsRemoved("m", ["UNREAD"])"#), "nothing may be concluded from what is missing: {s}");
    }
    use crate::compose::Address;

    #[test]
    fn a_change_always_ends_in_one_folder() {
        let s = |l: &[&str]| l.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let w = |l: &[(&str, bool)]| l.iter().map(|(x, on)| (x.to_string(), *on)).collect::<Vec<_>>();
        let inbox = s(&[INBOX, FOCUSED, "category:Blue"]);
        let gone = [(FOCUSED, false), (INBOX, false)];
        assert_eq!(complete_change(&inbox, w(&[(INBOX, false)])), w(&[gone[0], gone[1], (ARCHIVE, true)]));
        assert_eq!(complete_change(&inbox, w(&[("F1", true)])), w(&[gone[0], gone[1], ("F1", true)]));
        assert_eq!(complete_change(&inbox, w(&[("TRASH", true), (INBOX, false)])), w(&[gone[0], gone[1], ("TRASH", true)]));
        assert_eq!(complete_change(&s(&["TRASH"]), w(&[(INBOX, true)])), w(&[("TRASH", false), (INBOX, true)]));
        for no_move in [w(&[(FLAGGED, true), ("category:Red", true)]), w(&[("TRASH", false)]), w(&[(FOCUSED, false)])] {
            assert_eq!(complete_change(&inbox, no_move.clone()), no_move);
        }
        assert!(is_own_folder("F1") && !is_own_folder(INBOX) && !is_own_folder("category:Blue"));
    }

    #[test]
    fn a_large_message_is_split_without_loss() {
        let file = |name: &str, mime: &str, cid: Option<&str>, data: &[u8]| Attached {
            name: name.into(),
            mime: mime.into(),
            content_id: cid.map(Into::into),
            data: data.into(),
        };
        let files = [
            file("a.bin", "application/octet-stream", None, &(0..=255).cycle().take(5000).collect::<Vec<u8>>()),
            file("notes \u{e9}.txt", "text/plain", None, b"line\nline\r\nend"),
            file("page.html", "text/html", None, b"<p>not the message</p>"),
            file("mail.eml", "message/rfc822", None, b"Subject: inner\r\n\r\ninner text\r\n"),
            file("", "image/png", Some("pic@x"), &[1, 2, 3]),
        ];
        let d = Draft {
            from: Address::new("Me", "me@example.com"),
            to: vec![Address::new("Someone with a rather long name", "someone@example.com"); 5],
            bcc: vec![Address::new("", "hidden@example.com")],
            subject: "Gr\u{fc}\u{df}e ".repeat(12),
            text: "text \u{20ac}".into(),
            html: Some("<p>html \u{20ac} <img src=\"cid:pic@x\"></p>".into()),
            in_reply_to: Some("p@example.com".into()),
            references: vec!["q@example.com".into(), "p@example.com".into()],
            ..Draft::default()
        };
        let raw = d.build(&files, "id@example.com", 1_800_000_000_000).unwrap();
        let m = MessageParser::new().parse(&raw).unwrap();
        let (small, id, parts) = split(&m).unwrap();
        assert_eq!(id, "id@example.com");
        let n = MessageParser::new().parse(&small).unwrap();
        assert_eq!(n.message_id(), Some("unfinished-id@example.com"));
        assert_eq!((n.subject(), n.date(), n.attachments().count()), (m.subject(), m.date(), 0));
        assert_eq!(format!("{:?}{:?}{:?}", n.to(), n.bcc(), n.from()), format!("{:?}{:?}{:?}", m.to(), m.bcc(), m.from()));
        assert_eq!(n.references().map(|r| r.iter().collect::<Vec<_>>()), Some(vec!["q@example.com", "p@example.com"]));
        assert_eq!(n.in_reply_to().and_then(|r| r.first()), Some("p@example.com"));
        assert_eq!((n.body_text(0), n.body_html(0)), (Some(d.text.as_str().into()), d.html.as_deref().map(Into::into)));
        for f in &files {
            let p = parts.iter().find(|p| p.data == f.data).unwrap_or_else(|| panic!("{} was changed or lost", f.name));
            assert_eq!((&p.mime, &p.content_id), (&f.mime, &f.content_id));
            assert!(f.content_id.is_some() || p.name == f.name, "{} became {}", f.name, p.name);
        }
        assert_eq!(parts.len(), files.len());
    }
}
