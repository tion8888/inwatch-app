//! The encrypted local database. All state the interface shows comes from here.
use crate::provider::{Attachment, Change, Content, Header, Label, Position, UNREAD};
// Whoever waits longest goes next. Ordinary locks let a busy job take its turn again and again.
use parking_lot::{FairMutex as Mutex, FairMutexGuard as MutexGuard};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug)]
pub enum StoreError {
    /// The key does not open this file. Nothing was changed.
    WrongKey,
    /// A newer version of InWatch made this file. Nothing was changed.
    TooNew,
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Db(e)
    }
}
impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::WrongKey => write!(f, "the key does not open this mail database"),
            StoreError::TooNew => write!(f, "this mail database was made by a newer InWatch"),
            StoreError::Db(e) => write!(f, "mail database error: {e}"),
        }
    }
}
impl std::error::Error for StoreError {}
pub type Result<T> = std::result::Result<T, StoreError>;

/// The 256-bit database key. The platform decides where it is kept.
pub struct Key(pub [u8; 32]);

/// Each entry runs once, in order. Never edit an entry that has shipped: add another.
const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE account(
    id INTEGER PRIMARY KEY, provider TEXT NOT NULL, address TEXT NOT NULL,
    position TEXT CHECK(position <> ''),
    seq INTEGER NOT NULL DEFAULT 0,      -- goes up with every applied change
    last_ok INTEGER, problem TEXT, last_error TEXT, last_error_at INTEGER, last_scan INTEGER,
    UNIQUE(provider, address)) STRICT;
CREATE TABLE label(
    id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE,
    remote_id TEXT NOT NULL, name TEXT, UNIQUE(account, remote_id)) STRICT;
CREATE TABLE message(
    id INTEGER PRIMARY KEY AUTOINCREMENT, account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE,
    remote_id TEXT NOT NULL,
    stage INTEGER NOT NULL DEFAULT 0,    -- 0 listed, 1 has header, 2 has content
    urgent INTEGER NOT NULL DEFAULT 0,   -- 2 new mail, 1 recent mail, 0 older mail
    attempts INTEGER NOT NULL DEFAULT 0, retry_at INTEGER, error TEXT,
    rev INTEGER NOT NULL DEFAULT 0,      -- account.seq when the labels last changed
    unread INTEGER NOT NULL DEFAULT 0, date INTEGER NOT NULL DEFAULT 0, thread TEXT,
    sender TEXT, recipients TEXT, subject TEXT, snippet TEXT, message_id TEXT, size INTEGER,
    UNIQUE(account, remote_id)) STRICT;
CREATE INDEX message_todo ON message(account, urgent, stage, id) WHERE stage < 2 AND retry_at IS NULL;
CREATE INDEX message_aside ON message(account, retry_at) WHERE retry_at IS NOT NULL;
CREATE INDEX message_unread ON message(account) WHERE unread = 1;
CREATE TABLE membership(
    label INTEGER NOT NULL REFERENCES label ON DELETE CASCADE,
    message INTEGER NOT NULL REFERENCES message ON DELETE CASCADE,
    date INTEGER NOT NULL, unread INTEGER NOT NULL,
    PRIMARY KEY(message, label)) STRICT, WITHOUT ROWID;
CREATE INDEX membership_list ON membership(label, date DESC, message DESC);
CREATE INDEX membership_unread ON membership(label) WHERE unread = 1;
CREATE TRIGGER membership_follow AFTER UPDATE OF unread, date ON message
    WHEN old.unread <> new.unread OR old.date <> new.date
    BEGIN UPDATE membership SET unread = new.unread, date = new.date WHERE message = new.id; END;
CREATE TABLE content(
    message INTEGER PRIMARY KEY REFERENCES message ON DELETE CASCADE, text TEXT, html TEXT) STRICT;
CREATE TABLE attachment(
    id INTEGER PRIMARY KEY, message INTEGER NOT NULL REFERENCES message ON DELETE CASCADE,
    part TEXT NOT NULL, remote_id TEXT, name TEXT NOT NULL, mime TEXT NOT NULL, content_id TEXT,
    size INTEGER NOT NULL, data BLOB, error TEXT, UNIQUE(message, part)) STRICT;
-- A comparison with the server that can stop and continue. label '' means all messages.
CREATE TABLE scan(
    account INTEGER PRIMARY KEY REFERENCES account ON DELETE CASCADE,
    label TEXT NOT NULL, token TEXT, listed INTEGER NOT NULL DEFAULT 0,
    max_id INTEGER NOT NULL, seq INTEGER NOT NULL) STRICT;
CREATE TABLE seen(
    account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, remote_id TEXT NOT NULL,
    PRIMARY KEY(account, remote_id)) STRICT, WITHOUT ROWID;
-- Work that exists only on this computer. A rebuild must never touch it.
CREATE TABLE local_work(
    id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES account,
    kind TEXT NOT NULL CHECK(kind IN ('send', 'draft', 'calendar')), payload TEXT NOT NULL) STRICT;
",
    "
ALTER TABLE message ADD COLUMN reply_to TEXT;    -- NULL if the header arrived before this was kept
ALTER TABLE message ADD COLUMN refs TEXT;
CREATE INDEX message_permanent ON message(account, message_id) WHERE message_id <> '';
ALTER TABLE account ADD COLUMN send_ok INTEGER;
ALTER TABLE account ADD COLUMN send_problem TEXT;
-- Addresses the account may send from.
CREATE TABLE identity(
    account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, address TEXT NOT NULL COLLATE NOCASE,
    name TEXT NOT NULL, signature TEXT NOT NULL, main INTEGER NOT NULL, PRIMARY KEY(account, address)) STRICT, WITHOUT ROWID;
-- Messages written here, from first draft until the server confirms them. A rebuild must never touch
-- these, and an account cannot be removed while it still has some.
CREATE TABLE outgoing(
    id INTEGER PRIMARY KEY AUTOINCREMENT, account INTEGER NOT NULL REFERENCES account,
    state TEXT NOT NULL DEFAULT 'draft'
        CHECK(state IN ('draft', 'queued', 'submitting', 'accepted', 'confirmed', 'failed', 'uncertain')),
    draft TEXT NOT NULL, changed INTEGER NOT NULL,
    message_id TEXT, raw BLOB, send_at INTEGER,   -- set together when the person presses Send
    remote_draft TEXT, saves INTEGER NOT NULL DEFAULT 0,
    cancel INTEGER NOT NULL DEFAULT 0,            -- 1 take back, 2 throw away, once that is certain to be safe
    missing_since INTEGER, tries INTEGER NOT NULL DEFAULT 0, next_try INTEGER, error TEXT,
    accepted_at INTEGER, remote_id TEXT,
    CHECK(state IN ('draft', 'confirmed') OR (message_id <> '' AND raw IS NOT NULL AND send_at IS NOT NULL)),
    CHECK(state <> 'submitting' OR remote_draft <> '')) STRICT;
CREATE INDEX outgoing_open ON outgoing(account, send_at) WHERE state NOT IN ('draft', 'confirmed');
CREATE TABLE outgoing_file(
    id INTEGER PRIMARY KEY, outgoing INTEGER NOT NULL REFERENCES outgoing ON DELETE CASCADE,
    name TEXT NOT NULL, mime TEXT NOT NULL, content_id TEXT, data BLOB NOT NULL) STRICT;
CREATE INDEX outgoing_file_of ON outgoing_file(outgoing);
-- Copies InWatch may have left in the server's Drafts folder, to be removed.
CREATE TABLE spare_draft(
    message_id TEXT PRIMARY KEY, account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE,
    remote_id TEXT, since INTEGER NOT NULL, next_try INTEGER NOT NULL DEFAULT 0) STRICT;
DROP TABLE local_work;
",
    "
CREATE INDEX message_conversation ON message(account, thread, date);
CREATE INDEX message_newest ON message(date DESC, id DESC, account, thread) WHERE stage > 0;
-- Changes made here that the server has not accepted yet: whether a message should carry a label.
-- A rebuild must never touch these. A newer wish replaces an older one and gets a new ID.
CREATE TABLE waiting_change(
    id INTEGER PRIMARY KEY AUTOINCREMENT, account INTEGER NOT NULL REFERENCES account,
    remote_id TEXT NOT NULL, label TEXT NOT NULL, wanted INTEGER NOT NULL,
    since INTEGER NOT NULL, error TEXT, UNIQUE(account, remote_id, label)) STRICT;
-- Signatures written in InWatch. They win over the ones from the server.
CREATE TABLE signature(
    account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, address TEXT NOT NULL COLLATE NOCASE,
    html TEXT NOT NULL, PRIMARY KEY(account, address)) STRICT, WITHOUT ROWID;
CREATE TABLE setting(name TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
",
    crate::calendar::TABLES,
    crate::search::TABLES,
    crate::rule_work::TABLES,
    crate::snooze::TABLES,
    crate::leaving::TABLES,
    crate::search::MERGING,
    // A message whose header is fetched again stays in the lists. It has a date from the first time.
    "DROP INDEX message_newest;
     CREATE INDEX message_known ON message(date DESC, id DESC, account, thread) WHERE stage > 0 OR date > 0;",
    // Moved times of Microsoft's series were kept without their first start. A new listing brings it.
    "UPDATE calendar SET last_listing = 0 WHERE lists_times;",
    COUNTS,
    crate::keep::TABLES,
    crate::calendar::proposal::TABLES,
    crate::rule_work::ASKING,
    ATTACHMENT_IDS,
];

/// SQLite gives the number of a removed attachment to the next one. A download that ends late would then be saved as
/// another message's file, so each number is used only once.
const ATTACHMENT_IDS: &str = "
CREATE TABLE attachment_last(id INTEGER NOT NULL) STRICT;
INSERT INTO attachment_last SELECT coalesce(max(id), 0) FROM attachment;
";

/// Numbers that the interface asks for all the time. Counting 100,000 messages at every change would keep the
/// computer busy, so they are kept up to date with the messages, in the same transaction.
const COUNTS: &str = "
CREATE TABLE message_count(
    account INTEGER PRIMARY KEY REFERENCES account ON DELETE CASCADE,
    messages INTEGER NOT NULL DEFAULT 0, headers_left INTEGER NOT NULL DEFAULT 0,
    content_left INTEGER NOT NULL DEFAULT 0, set_aside INTEGER NOT NULL DEFAULT 0) STRICT;
INSERT INTO message_count SELECT a.id, count(m.id), coalesce(sum(m.stage = 0 AND m.retry_at IS NULL), 0),
    coalesce(sum(m.stage < 2 AND m.retry_at IS NULL), 0), count(m.retry_at)
    FROM account a LEFT JOIN message m ON m.account = a.id GROUP BY a.id;
CREATE TRIGGER count_account AFTER INSERT ON account BEGIN INSERT INTO message_count(account) VALUES(new.id); END;
CREATE TRIGGER count_new AFTER INSERT ON message BEGIN
    UPDATE message_count SET messages = messages + 1,
        headers_left = headers_left + (new.stage = 0 AND new.retry_at IS NULL),
        content_left = content_left + (new.stage < 2 AND new.retry_at IS NULL),
        set_aside = set_aside + (new.retry_at IS NOT NULL) WHERE account = new.account;
    END;
CREATE TRIGGER count_gone AFTER DELETE ON message BEGIN
    UPDATE message_count SET messages = messages - 1,
        headers_left = headers_left - (old.stage = 0 AND old.retry_at IS NULL),
        content_left = content_left - (old.stage < 2 AND old.retry_at IS NULL),
        set_aside = set_aside - (old.retry_at IS NOT NULL) WHERE account = old.account;
    END;
CREATE TRIGGER count_changed AFTER UPDATE OF stage, retry_at ON message
    WHEN old.stage <> new.stage OR (old.retry_at IS NULL) <> (new.retry_at IS NULL) BEGIN
    UPDATE message_count SET
        headers_left = headers_left + (new.stage = 0 AND new.retry_at IS NULL) - (old.stage = 0 AND old.retry_at IS NULL),
        content_left = content_left + (new.stage < 2 AND new.retry_at IS NULL) - (old.stage < 2 AND old.retry_at IS NULL),
        set_aside = set_aside + (new.retry_at IS NOT NULL) - (old.retry_at IS NOT NULL) WHERE account = new.account;
    END;
-- Goes up whenever the order or the members of any list of messages may be different.
CREATE TABLE list_version(n INTEGER NOT NULL) STRICT;
INSERT INTO list_version VALUES(1);
CREATE TRIGGER list_added AFTER INSERT ON membership BEGIN UPDATE list_version SET n = n + 1; END;
CREATE TRIGGER list_removed AFTER DELETE ON membership BEGIN UPDATE list_version SET n = n + 1; END;
CREATE TRIGGER list_moved AFTER UPDATE OF date, unread ON membership
    WHEN old.date <> new.date OR old.unread <> new.unread BEGIN UPDATE list_version SET n = n + 1; END;
CREATE TRIGGER list_gone AFTER DELETE ON message BEGIN UPDATE list_version SET n = n + 1; END;
CREATE TRIGGER list_changed AFTER UPDATE OF stage, date, unread, thread ON message
    WHEN old.date <> new.date OR old.unread <> new.unread OR old.thread IS NOT new.thread
        OR (old.stage > 0 OR old.date > 0) <> (new.stage > 0 OR new.date > 0)
    BEGIN UPDATE list_version SET n = n + 1; END;
";

/// Rows handled in one transaction during large repairs (SYNC-10).
const CHUNK: i64 = 2000;
/// On a first sync, this many of the newest messages are downloaded in full first.
const RECENT: i64 = 500;

pub struct Store {
    path: PathBuf,
    write: Mutex<Connection>,
    sync_turn: Mutex<()>,
    saving: Pace,
    /// Every commit here has reached the disk itself before it returns. For sending.
    durable: Mutex<Connection>,
    read: Mutex<Connection>,
    /// For long lists and counts, so that they never hold up opening a message.
    list: Mutex<Connection>,
    /// For searches, which can take longer than a list.
    search: Mutex<Connection>,
    /// Tells every outbox at once that a message is waiting or was taken back.
    pub(crate) outgoing_changed: tokio::sync::watch::Sender<()>,
    /// Something in the calendars is different, so the screen should read again.
    pub(crate) calendar_changed: tokio::sync::watch::Sender<()>,
    /// When events were last saved from here, by calendar and by the event or series.
    pub(crate) calendar_saves: Mutex<std::collections::HashMap<(i64, String), std::time::Instant>>,
    /// The person changed something or needs more dates, so the calendars have work to do.
    pub(crate) calendar_wanted: tokio::sync::watch::Sender<()>,
    /// The same for changes to mail.
    pub(crate) changes_waiting: tokio::sync::watch::Sender<()>,
    /// Something other than the sync wants a header fetched again.
    pub(crate) headers_wanted: tokio::sync::watch::Sender<()>,
    pub(crate) accepted: Mutex<Vec<crate::changes::Accepted>>,
    /// Messages to fetch again when their change has settled, by account.
    pub(crate) doubtful: Mutex<std::collections::HashSet<(i64, String)>>,
    /// The same for rules.
    pub(crate) rules_changed: tokio::sync::watch::Sender<()>,
    pub(crate) people: Mutex<crate::view::People>,
    /// The person chose to keep more or less old mail here.
    pub(crate) keep_changed: tokio::sync::watch::Sender<()>,
    /// The lists read last, with their version, to check the version in tests.
    #[cfg(debug_assertions)]
    pub(crate) lists: Mutex<std::collections::HashMap<String, (i64, Vec<crate::view::Entry>)>>,
    cleaner: Cleaner,
}

/// New data first goes to a log beside the database, and has to be moved into the database now and then.
/// By default SQLite makes whoever writes next do that, for everything that sync wrote before. On a busy
/// disk, a send or a click then took seconds. So a thread of its own does it, while others go on writing.
struct Cleaner {
    wake: Option<std::sync::mpsc::SyncSender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
/// The log is moved when it is larger than this.
const LOG: u64 = 4 << 20;
/// If the thread cannot keep up, sync does it after this many pages of 4 KB.
const LOG_PAGES_MOST: u32 = 16_384;

impl Cleaner {
    fn start(path: &Path, key: &Key) -> Self {
        let (file, key) = (path.to_path_buf(), Key(key.0));
        let mut log = path.as_os_str().to_owned();
        log.push("-wal");
        let (wake, woken) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new().name("database log".into()).spawn(move || {
            // Opened when it is first needed, so that starting takes no longer.
            let mut db = None;
            while woken.recv().is_ok() {
                if std::fs::metadata(&log).is_ok_and(|m| m.len() > LOG) {
                    // It never waits for others, and what it could not move is left for the next time.
                    if db.is_none() {
                        db = connect(&file, &key).ok();
                    }
                    let _ = db.as_ref().map(|db| db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())));
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        // Without the thread, sync still does it when the log gets large.
        let c = Cleaner { wake: Some(wake), thread: thread.ok() };
        // A crash can leave a large log behind, and opening has to read all of it each time.
        c.wake();
        c
    }
    fn wake(&self) {
        if let Some(w) = &self.wake {
            let _ = w.try_send(());
        }
    }
}
impl Drop for Cleaner {
    fn drop(&mut self) {
        self.wake = None;
        // Its connection has to be closed before anyone may move or delete the file.
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(crate) struct Durable<'a> {
    db: MutexGuard<'a, Connection>,
    _turn: MutexGuard<'a, Connection>,
    cleaner: &'a Cleaner,
}
impl Drop for Durable<'_> {
    fn drop(&mut self) {
        self.cleaner.wake();
    }
}
impl std::ops::Deref for Durable<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db
    }
}
impl std::ops::DerefMut for Durable<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.db
    }
}

/// How much sync saves at once. While something else keeps the disk busy, macOS holds up every write, and what
/// the person does would wait for the whole transaction. So transactions get smaller when they take long. But
/// even the smallest one then takes over 100 ms, so very small ones would make downloads crawl.
struct Pace {
    now: AtomicUsize,
    least: usize,
    most: usize,
}
impl Pace {
    /// A transaction should not take longer than this.
    const LONGEST: Duration = Duration::from_millis(150);
    fn new(least: usize, most: usize) -> Self {
        Pace { now: AtomicUsize::new(most), least, most }
    }
    fn size(&self) -> usize {
        self.now.load(Ordering::Relaxed)
    }
    fn took(&self, n: usize, t: Duration) {
        let size = self.size();
        let next = if t > Self::LONGEST {
            size.min(n) / 2
        } else if n >= size && t < Self::LONGEST / 2 {
            size * 2
        } else {
            return;
        };
        self.now.store(next.clamp(self.least, self.most), Ordering::Relaxed);
    }
}

pub(crate) struct InTurn<'a> {
    // Given back first, so that whoever waits for the database goes before the next part of sync.
    db: MutexGuard<'a, Connection>,
    _turn: MutexGuard<'a, ()>,
    cleaner: &'a Cleaner,
}
impl Drop for InTurn<'_> {
    fn drop(&mut self) {
        self.cleaner.wake();
    }
}
impl std::ops::Deref for InTurn<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db
    }
}
impl std::ops::DerefMut for InTurn<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.db
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Todo {
    pub id: i64,
    pub remote_id: String,
    pub stage: i64,
    /// `account.seq` when the work was handed out.
    pub seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// Tells this comparison from any other. Work begun for one must never count toward the next.
    pub seq: i64,
    pub label: Option<String>,
    pub token: Option<String>,
    pub listed: bool,
}

/// Facts about one account, never just "Connected" (SYNC-8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Milliseconds since 1970 of the last successful check for changes.
    pub last_ok: Option<i64>,
    /// What is wrong right now, if anything.
    pub problem: Option<String>,
    pub last_error: Option<(String, i64)>,
    pub comparing: bool,
    pub messages: i64,
    pub headers_left: i64,
    pub content_left: i64,
    pub set_aside: i64,
}
impl Status {
    /// Counts are partial until every header has arrived (SYNC-7).
    pub fn complete(&self) -> bool {
        self.last_ok.is_some() && !self.comparing && self.headers_left == 0 && self.set_aside == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: i64,
    pub remote_id: String,
    pub name: String,
    pub total: i64,
    pub unread: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: i64,
    pub date: i64,
    pub from: String,
    pub subject: String,
    pub snippet: String,
    pub unread: bool,
}

/// A message that could not be downloaded so far. InWatch keeps trying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAside {
    pub message: i64,
    pub account: i64,
    pub remote_id: String,
    pub subject: String,
    /// 0 when not even the header arrived.
    pub date: i64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
    pub id: i64,
    pub message: String,
    pub part: String,
    pub remote_id: Option<String>,
    pub name: String,
    pub mime: String,
    /// Set for a picture shown inside the HTML.
    pub content_id: Option<String>,
    pub size: i64,
    pub ready: bool,
    pub error: Option<String>,
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// The first database that a program opens also starts up the encryption. The library lets other threads
/// in a moment before that is done, and their databases then fail to open. So the first one goes alone.
fn start_encryption() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| drop(Connection::open_in_memory()));
}

fn connect(path: &Path, key: &Key) -> Result<Connection> {
    start_encryption();
    let db = Connection::open(path)?;
    let hex: String = key.0.iter().map(|b| format!("{b:02x}")).collect();
    db.execute_batch(&format!("PRAGMA key = \"x'{hex}'\";"))?;
    // The first read shows whether the key is right.
    db.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(())).map_err(|e| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::NotADatabase) => StoreError::WrongKey,
        _ => StoreError::Db(e),
    })?;
    db.busy_timeout(Duration::from_secs(30))?;
    // Only a new database can still choose to give room back to the disk. See `Store::free_some`.
    if db.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))? == 0 {
        db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
    }
    // NORMAL can lose the last moments before a power cut, but never half a transaction. Downloads and
    // the position that covers them go back together and are fetched again. Sending uses `durable`.
    db.execute_batch(&format!("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA checkpoint_fullfsync=ON; PRAGMA journal_size_limit={LOG}; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;"))?;
    db.set_prepared_statement_cache_capacity(64);
    Ok(db)
}

fn migrate(db: &mut Connection, steps: &[&str]) -> Result<()> {
    let done: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if done as usize > steps.len() {
        return Err(StoreError::TooNew);
    }
    for (i, sql) in steps.iter().enumerate().skip(done as usize) {
        let tx = db.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

pub(crate) fn bump(tx: &Transaction, account: i64) -> Result<i64> {
    Ok(tx.prepare_cached("UPDATE account SET seq = seq + 1 WHERE id = ? RETURNING seq")?.query_row([account], |r| r.get(0))?)
}

fn label_id(tx: &Transaction, account: i64, remote: &str) -> Result<i64> {
    let found = tx
        .prepare_cached("SELECT id FROM label WHERE account = ? AND remote_id = ?")?
        .query_row(params![account, remote], |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    // Seen before its name is known. The next label refresh fills that in.
    tx.execute("INSERT INTO label(account, remote_id) VALUES(?, ?)", params![account, remote])?;
    Ok(tx.last_insert_rowid())
}

pub(crate) fn set_label(tx: &Transaction, account: i64, message: i64, label: &str, on: bool) -> Result<()> {
    if label == UNREAD {
        tx.prepare_cached("UPDATE message SET unread = ? WHERE id = ?")?.execute(params![on, message])?;
        return Ok(());
    }
    let label = label_id(tx, account, label)?;
    if on {
        tx.prepare_cached(
            "INSERT OR IGNORE INTO membership(label, message, date, unread) SELECT ?, id, date, unread FROM message WHERE id = ?",
        )?
        .execute([label, message])?;
    } else {
        tx.prepare_cached("DELETE FROM membership WHERE label = ? AND message = ?")?.execute([label, message])?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path, key: &Key) -> Result<Self> {
        let mut write = connect(path, key)?;
        migrate(&mut write, MIGRATIONS)?;
        write.pragma_update(None, "wal_autocheckpoint", LOG_PAGES_MOST)?;
        // The search index now and then replaces large parts of itself in one step. With the default of 2 MB,
        // the same pages went to the disk over and over, and nobody else could save for up to 28 seconds.
        write.execute_batch("PRAGMA cache_size=-65536;")?;
        let durable = connect(path, key)?;
        durable.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON; PRAGMA wal_autocheckpoint=0;")?;
        let read = connect(path, key)?;
        read.execute_batch("PRAGMA query_only=ON;")?;
        let list = connect(path, key)?;
        list.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-65536;")?;
        let search = connect(path, key)?;
        search.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-32768;")?;
        Ok(Store {
            path: path.into(),
            write: Mutex::new(write),
            sync_turn: Mutex::default(),
            saving: Pace::new(16, 100),
            durable: Mutex::new(durable),
            read: Mutex::new(read),
            list: Mutex::new(list),
            search: Mutex::new(search),
            outgoing_changed: Default::default(),
            calendar_changed: Default::default(),
            calendar_saves: Default::default(),
            calendar_wanted: Default::default(),
            changes_waiting: Default::default(),
            headers_wanted: Default::default(),
            accepted: Default::default(),
            doubtful: Default::default(),
            rules_changed: Default::default(),
            people: Default::default(),
            keep_changed: Default::default(),
            #[cfg(debug_assertions)]
            lists: Default::default(),
            cleaner: Cleaner::start(path, key),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Also holds the ordinary writer, so that a send waits its turn here. Between two connections,
    /// SQLite only retries now and then, and busy syncing could keep a send waiting for long.
    pub(crate) fn durable(&self) -> Durable<'_> {
        let turn = self.w();
        Durable { db: self.durable.lock(), _turn: turn, cleaner: &self.cleaner }
    }
    pub(crate) fn w(&self) -> MutexGuard<'_, Connection> {
        // A panic elsewhere rolls its transaction back, so the connection stays usable.
        self.write.lock()
    }
    /// The same for sync. Its transactions are long, and what the person does must not queue behind several
    /// of them. So only one part of sync at a time stands in line, and the rest wait outside.
    pub(crate) fn w_sync(&self) -> InTurn<'_> {
        let turn = self.sync_turn.lock();
        InTurn { db: self.write.lock(), _turn: turn, cleaner: &self.cleaner }
    }
    pub(crate) fn r(&self) -> MutexGuard<'_, Connection> {
        self.read.lock()
    }
    pub(crate) fn l(&self) -> MutexGuard<'_, Connection> {
        self.list.lock()
    }
    pub(crate) fn s(&self) -> MutexGuard<'_, Connection> {
        self.search.lock()
    }

    pub fn add_account(&self, provider: &str, address: &str) -> Result<i64> {
        let find = "SELECT id FROM account WHERE provider = ? AND address = ? AND leaving = 1";
        let old: Option<i64> = self.w().query_row(find, [provider, address], |r| r.get(0)).optional()?;
        if let Some(old) = old {
            // It was removed a moment ago, and comes back as a new one.
            while self.leave_some(old)? {}
        }
        let db = self.w();
        let id = Store::new_account_id(&db)?;
        db.execute("INSERT OR IGNORE INTO account(id, provider, address) VALUES(?, ?, ?)", params![id, provider, address])?;
        Ok(db.query_row("SELECT id FROM account WHERE provider = ? AND address = ?", [provider, address], |r| r.get(0))?)
    }
    /// ID, provider and address of every account.
    pub fn accounts(&self) -> Result<Vec<(i64, String, String)>> {
        let db = self.r();
        let mut s = db.prepare_cached("SELECT id, provider, address FROM account WHERE leaving = 0 ORDER BY id")?;
        Ok(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    // ---- Position and changes ----

    pub fn position(&self, account: i64) -> Result<Option<Position>> {
        let p: Option<String> = self.w_sync().query_row("SELECT position FROM account WHERE id = ?", [account], |r| r.get(0))?;
        Ok(p.and_then(|p| Position::new(&p)))
    }

    /// Starts from a fresh position and orders a full comparison, all at once.
    pub fn restart_from(&self, account: i64, p: &Position) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        tx.execute("UPDATE account SET position = ? WHERE id = ?", params![p.as_str(), account])?;
        begin_scan(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    /// Applies the changes after `from`, and the position that covers them, together or not at all (SYNC-1).
    /// Returns false, changing nothing, if the account is no longer at `from`. A rebuild that came in
    /// between would otherwise be undone, leaving the mailbox empty. `asked` is when they were asked for.
    pub fn apply(&self, account: i64, from: &Position, asked: Instant, items: &[Change], next: &Position) -> Result<bool> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        let moved = tx.prepare_cached("UPDATE account SET position = ? WHERE id = ? AND position = ?")?.execute(params![
            next.as_str(),
            account,
            from.as_str()
        ])?;
        if moved == 0 {
            return Ok(false);
        }
        if !items.is_empty() {
            let seq = bump(&tx, account)?;
            let find = |id: &str| -> Result<Option<i64>> {
                Ok(tx
                    .prepare_cached("SELECT id FROM message WHERE account = ? AND remote_id = ?")?
                    .query_row(params![account, id], |r| r.get(0))
                    .optional()?)
            };
            for c in items {
                match c {
                    Change::Added(id) => {
                        tx.prepare_cached("INSERT OR IGNORE INTO message(account, remote_id, urgent, rev) VALUES(?, ?, 2, ?)")?
                            .execute(params![account, id, seq])?;
                    }
                    Change::Edited(id) => {
                        if let Some(m) = find(id)? {
                            for t in ["content", "attachment"] {
                                tx.prepare_cached(&format!("DELETE FROM {t} WHERE message = ?"))?.execute([m])?;
                            }
                            tx.prepare_cached(
                                "UPDATE message SET stage = 0, urgent = 2, attempts = 0, retry_at = NULL, rev = ? WHERE id = ?",
                            )?
                            .execute([seq, m])?;
                        }
                    }
                    Change::Deleted(id) => {
                        tx.prepare_cached("DELETE FROM message WHERE account = ? AND remote_id = ?")?.execute(params![account, id])?;
                    }
                    Change::LabelsAdded(id, l) | Change::LabelsRemoved(id, l) => {
                        // An unknown message gets its labels when its header is fetched.
                        if let Some(m) = find(id)? {
                            for l in l {
                                set_label(&tx, account, m, l, matches!(c, Change::LabelsAdded(..)))?;
                            }
                            tx.prepare_cached("UPDATE message SET rev = ? WHERE id = ?")?.execute([seq, m])?;
                            crate::changes::keep_waiting(&tx, account, m, m)?;
                        }
                    }
                    Change::Marks(id, l) => {
                        if let Some(m) = find(id)? {
                            tx.prepare_cached(
                                "DELETE FROM membership WHERE message = ? AND label IN
                                 (SELECT id FROM label WHERE account = ? AND (remote_id = 'STARRED' OR remote_id GLOB 'category:*'))",
                            )?
                            .execute([m, account])?;
                            set_label(&tx, account, m, UNREAD, false)?;
                            for l in l {
                                set_label(&tx, account, m, l, true)?;
                            }
                            tx.prepare_cached("UPDATE message SET rev = ? WHERE id = ?")?.execute([seq, m])?;
                            crate::changes::keep_waiting(&tx, account, m, m)?;
                        }
                    }
                }
            }
            self.keep_accepted(&tx, account, asked, items, seq)?;
        }
        tx.commit()?;
        Ok(true)
    }

    // ---- Comparing with the server ----

    pub fn begin_scan(&self, account: i64) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        begin_scan(&tx, account)?;
        tx.commit()?;
        Ok(())
    }
    pub fn scan(&self, account: i64) -> Result<Option<Scan>> {
        Ok(self
            .w_sync()
            .prepare_cached("SELECT seq, nullif(label, ''), token, listed FROM scan WHERE account = ?")?
            .query_row([account], |r| Ok(Scan { seq: r.get(0)?, label: r.get(1)?, token: r.get(2)?, listed: r.get(3)? }))
            .optional()?)
    }
    pub fn last_scan(&self, account: i64) -> Result<Option<i64>> {
        Ok(self.w_sync().query_row("SELECT last_scan FROM account WHERE id = ?", [account], |r| r.get(0))?)
    }

    /// Saves one page of IDs and the place to continue from.
    /// Returns false, changing nothing, if the comparison was restarted meanwhile.
    pub fn scan_page(&self, account: i64, at: &Scan, ids: &[String], next: Option<&str>) -> Result<bool> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        let moved = tx
            .prepare_cached(
                "UPDATE scan SET token = ?1, listed = ?2 WHERE account = ?3 AND label = ?4 AND token IS ?5 AND listed = 0 AND seq = ?6",
            )?
            .execute(params![next, next.is_none(), account, at.label.as_deref().unwrap_or(""), at.token, at.seq])?;
        if moved == 0 {
            return Ok(false);
        }
        {
            let first: bool = tx.query_row("SELECT last_scan IS NULL FROM account WHERE id = ?", [account], |r| r.get(0))?;
            let mut have: i64 = if first && at.label.is_none() {
                tx.query_row("SELECT count(*) FROM (SELECT 1 FROM seen WHERE account = ? LIMIT ?)", [account, RECENT], |r| r.get(0))?
            } else {
                RECENT
            };
            let mut seen = tx.prepare_cached("INSERT OR IGNORE INTO seen VALUES(?, ?)")?;
            let mut add = tx.prepare_cached("INSERT OR IGNORE INTO message(account, remote_id, urgent) VALUES(?, ?, ?)")?;
            for id in ids {
                seen.execute(params![account, id])?;
                if at.label.is_none() {
                    add.execute(params![account, id, have < RECENT])?;
                    have += 1;
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Those of these messages that do not wait for their header.
    pub fn not_waiting(&self, account: i64, ids: &[String]) -> Result<Vec<String>> {
        let db = self.w_sync();
        let mut waits = db.prepare_cached("SELECT 1 FROM message WHERE account = ? AND remote_id = ? AND stage = 0")?;
        let mut rest = vec![];
        for id in ids {
            if !waits.exists(params![account, id])? {
                rest.push(id.clone());
            }
        }
        Ok(rest)
    }

    /// The server no longer accepts the saved page: list this part again.
    pub fn scan_retry(&self, account: i64, at: &Scan) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        if !is_current(&tx, account, at)? {
            return Ok(());
        }
        tx.execute("DELETE FROM seen WHERE account = ?", [account])?;
        tx.execute("UPDATE scan SET token = NULL, listed = 0 WHERE account = ?", [account])?;
        tx.commit()?;
        Ok(())
    }

    /// Repairs differences found by a complete listing, in small transactions.
    /// Anything that changed after the comparison began is fetched again if it differs.
    /// Safe to repeat after a crash. Stops if another comparison has begun, because the list of what
    /// the server has is then no longer complete. Returns the number of repairs.
    pub fn scan_repair(&self, account: i64, at: &Scan, mut pause: impl FnMut()) -> Result<usize> {
        let (label, seq) = (at.label.as_deref().unwrap_or(""), at.seq);
        let max: Option<i64> = self
            .w_sync()
            .query_row("SELECT max_id FROM scan WHERE account = ? AND listed = 1 AND seq = ?", [account, seq], |r| r.get(0))
            .optional()?;
        let max = max.unwrap_or(0);
        let (mut low, mut fixed) = (0, 0);
        while low < max {
            let high = low + CHUNK;
            {
                let mut db = self.w_sync();
                let tx = db.transaction()?;
                if !is_current(&tx, account, at)? {
                    return Ok(fixed);
                }
                let span = "id > ?1 AND id <= min(?2, ?3) AND +account = ?4";
                let range = &format!("{span} AND rev <= ?5");
                // A difference on a message that changed meanwhile could be either. Its header settles it.
                let recheck = &format!("UPDATE message SET stage = 0 WHERE {span} AND rev > ?5 AND stage > 0");
                let seen = "EXISTS(SELECT 1 FROM seen WHERE account = ?4 AND remote_id = message.remote_id)";
                let args = params![low, high, max, account, seq];
                if label.is_empty() {
                    // While a move waits or is under way, a listing can miss the message in both folders. If it is
                    // really gone, the server says so when it gets the change.
                    let moving = "EXISTS(SELECT 1 FROM waiting_change w WHERE w.account = ?4 AND w.remote_id = message.remote_id)";
                    fixed +=
                        tx.prepare_cached(&format!("DELETE FROM message WHERE {range} AND NOT {seen} AND NOT {moving}"))?.execute(args)?;
                } else if label == UNREAD {
                    fixed += tx
                        .prepare_cached(&format!("UPDATE message SET unread = {seen} WHERE {range} AND stage > 0 AND unread <> {seen}"))?
                        .execute(args)?;
                    tx.prepare_cached(&format!("{recheck} AND unread <> {seen}"))?.execute(args)?;
                } else {
                    let l = label_id(&tx, account, label)?;
                    let has = format!("EXISTS(SELECT 1 FROM membership x WHERE x.message = message.id AND x.label = {l})");
                    tx.prepare(&format!("{recheck} AND {has} <> {seen}"))?.execute(args)?;
                    fixed += tx
                        .prepare(&format!(
                            "INSERT INTO membership(label, message, date, unread) SELECT {l}, id, date, unread FROM message WHERE {range} AND stage > 0 AND {seen} AND NOT {has}"
                        ))?
                        .execute(args)?;
                    fixed += tx
                        .prepare(&format!(
                            "DELETE FROM membership WHERE label = {l} AND message IN (SELECT id FROM message WHERE {range} AND stage > 0 AND NOT {seen} AND {has})"
                        ))?
                        .execute(args)?;
                }
                crate::changes::keep_waiting(&tx, account, low + 1, high)?;
                tx.commit()?;
            }
            low = high;
            pause();
        }
        Ok(fixed)
    }

    /// Moves on to the next label, or finishes the comparison.
    pub fn scan_next(&self, account: i64, at: &Scan) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        if !is_current(&tx, account, at)? {
            return Ok(());
        }
        tx.execute("DELETE FROM seen WHERE account = ?", [account])?;
        // UNREAD first, because wrong unread counts are the most visible error.
        let next: Option<String> = tx.query_row(
            "SELECT CASE s.label WHEN '' THEN ?2 ELSE (SELECT min(remote_id) FROM label
                WHERE account = ?1 AND remote_id > CASE s.label WHEN ?2 THEN '' ELSE s.label END) END
             FROM scan s WHERE account = ?1",
            params![account, UNREAD],
            |r| r.get(0),
        )?;
        match next {
            Some(l) => tx.execute("UPDATE scan SET label = ?, token = NULL, listed = 0 WHERE account = ?", params![l, account])?,
            None => {
                tx.execute("DELETE FROM scan WHERE account = ?", [account])?;
                tx.execute("UPDATE account SET last_scan = ? WHERE id = ?", [now_ms(), account])?
            }
        };
        tx.commit()?;
        Ok(())
    }

    /// Replaces the label list. Labels that are gone take their memberships with them.
    pub fn set_labels(&self, account: i64, labels: &[Label]) -> Result<()> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        for l in labels.iter().filter(|l| l.id != UNREAD) {
            tx.execute(
                "INSERT INTO label(account, remote_id, name) VALUES(?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET name = ?3 WHERE name IS NOT ?3",
                params![account, l.id, l.name],
            )?;
        }
        let known: Vec<(i64, String)> = tx
            .prepare("SELECT id, remote_id FROM label WHERE account = ?")?
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, remote) in known {
            if labels.iter().any(|l| l.id == remote) {
                continue;
            }
            // A category belongs to the messages that carry it. The server's list need not name them all.
            let used = remote.strip_prefix("category:").map(|name| {
                tx.execute(
                    "UPDATE label SET name = coalesce(name, ?1) WHERE id = ?2 AND EXISTS(SELECT 1 FROM membership WHERE label = ?2)",
                    params![name, id],
                )
            });
            if used.transpose()? != Some(1) {
                tx.execute("DELETE FROM label WHERE id = ?", [id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn has_unnamed_label(&self, account: i64) -> Result<bool> {
        Ok(self.w_sync().query_row("SELECT EXISTS(SELECT 1 FROM label WHERE account = ? AND name IS NULL)", [account], |r| r.get(0))?)
    }

    // ---- Downloading ----

    /// The next messages to fetch from one group (see `message.urgent`), headers before content.
    pub fn todo(&self, account: i64, group: i64, limit: usize) -> Result<Vec<Todo>> {
        let db = self.w_sync();
        let read = |sql: &str, limit: usize| -> Result<Vec<Todo>> {
            Ok(db
                .prepare_cached(sql)?
                .query_map(params![account, group, limit as i64], |r| {
                    Ok(Todo { id: r.get(0)?, remote_id: r.get(1)?, stage: r.get(2)?, seq: r.get(3)? })
                })?
                .collect::<rusqlite::Result<_>>()?)
        };
        let from = "SELECT m.id, m.remote_id, m.stage, a.seq FROM account a CROSS JOIN message m";
        let mut l = read(
            &format!(
                "{from} INDEXED BY message_todo ON a.id = m.account
                 WHERE m.account = ? AND m.urgent = ? AND m.stage < 2 AND m.retry_at IS NULL ORDER BY m.stage, m.id LIMIT ?"
            ),
            limit,
        )?;
        // Older mail comes newest first. There is a lot of it, and people miss the newest most.
        if group == 0 && l.last().is_some_and(|t| t.stage == 1) {
            l.retain(|t| t.stage == 0);
            l.extend(read(
                &format!(
                    "{from} INDEXED BY message_without_text ON a.id = m.account
                     WHERE m.account = ? AND m.urgent = ? AND m.stage = 1 AND m.retry_at IS NULL ORDER BY m.date DESC LIMIT ?"
                ),
                limit - l.len(),
            )?);
        }
        Ok(l)
    }

    /// Saves everything that arrived, in one transaction, or in several when the disk is slow.
    pub fn save(&self, account: i64, mut done: &[(Todo, Fetched)], retry_after: Duration) -> Result<()> {
        while !done.is_empty() {
            let (now, later) = done.split_at(done.len().min(self.saving.size()));
            let mut db = self.w_sync();
            let t = std::time::Instant::now();
            Store::save_part(&mut db, account, now, retry_after)?;
            self.saving.took(now.len(), t.elapsed());
            done = later;
        }
        Ok(())
    }
    fn save_part(db: &mut Connection, account: i64, done: &[(Todo, Fetched)], retry_after: Duration) -> Result<()> {
        let tx = db.transaction()?;
        let seq = bump(&tx, account)?;
        let limit = crate::keep::limit(&tx)?;
        for (t, f) in done {
            match f {
                Fetched::Header(h) => {
                    // The labels changed while this was in flight, so it may be out of date. Fetch again.
                    let n = tx
                        .prepare_cached(
                            "UPDATE message SET attempts = 0, error = NULL,
                                stage = CASE WHEN EXISTS(SELECT 1 FROM content WHERE message = id) THEN 2 ELSE 1 END,
                                rev = ?, unread = ?, date = ?, thread = ?,
                                sender = ?, recipients = ?, subject = ?, snippet = coalesce(nullif(?, ''), snippet, ''), message_id = ?, size = ?,
                                reply_to = ?, refs = ?
                             WHERE id = ? AND rev <= ?",
                        )?
                        .execute(params![
                            seq,
                            h.labels.iter().any(|l| l == UNREAD),
                            h.date,
                            h.thread,
                            h.from,
                            h.to,
                            h.subject,
                            h.snippet,
                            h.message_id,
                            h.size,
                            h.reply_to,
                            h.references,
                            t.id,
                            t.seq
                        ])?;
                    if n == 1 {
                        tx.prepare_cached("DELETE FROM membership WHERE message = ?")?.execute([t.id])?;
                        for l in h.labels.iter().filter(|l| *l != UNREAD) {
                            set_label(&tx, account, t.id, l, true)?;
                        }
                        crate::changes::keep_waiting(&tx, account, t.id, t.id)?;
                        crate::keep::header_saved(&tx, limit, t.id)?;
                    }
                }
                Fetched::Content(c) => {
                    // A draft may have been written on while this was in flight. Other messages never change.
                    let n = tx
                        .prepare_cached(
                            "UPDATE message SET stage = 2, attempts = 0, error = NULL WHERE id = ?1 AND stage > 0
                                AND (rev <= ?2 OR NOT EXISTS(SELECT 1 FROM membership x JOIN label l ON l.id = x.label
                                    WHERE x.message = ?1 AND l.remote_id IN ('DRAFT', 'SENT')))",
                        )?
                        .execute([t.id, t.seq])?;
                    if n == 1 {
                        save_content(&tx, t.id, c)?;
                        if let Some(p) = &c.proposal {
                            crate::calendar::proposal::save(&tx, t.id, p)?;
                        }
                        if !c.attachments.is_empty() {
                            crate::keep::text_saved(&tx, limit, t.id)?;
                        }
                        // Some services send no preview.
                        tx.prepare_cached("UPDATE message SET snippet = ? WHERE id = ? AND coalesce(snippet, '') = ''")?
                            .execute(params![preview(c), t.id])?;
                    }
                }
                Fetched::Gone => {
                    // Unless it moved meanwhile, and is only gone from its old place.
                    tx.prepare_cached("DELETE FROM message WHERE id = ? AND remote_id = ?")?.execute(params![t.id, t.remote_id])?;
                }
                Fetched::Failed(e) => {
                    // After 3 tries, set it aside and try again later, waiting longer each time (SYNC-3).
                    tx.prepare_cached(
                        "UPDATE message SET attempts = attempts + 1, error = ?1,
                            retry_at = CASE WHEN attempts >= 2 THEN ?2 + ?3 * (1 << min(attempts - 2, 5)) END WHERE id = ?4",
                    )?
                    .execute(params![e, now_ms(), retry_after.as_millis() as i64, t.id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Gives set-aside messages another turn once their wait is over.
    pub fn release_set_aside(&self, account: i64) -> Result<usize> {
        Ok(self
            .w_sync()
            .prepare_cached("UPDATE message SET retry_at = NULL WHERE account = ? AND retry_at <= ?")?
            .execute([account, now_ms()])?)
    }

    pub fn set_aside(&self, limit: i64) -> Result<Vec<SetAside>> {
        let db = self.l();
        let mut s = db.prepare_cached(
            "SELECT id, account, remote_id, coalesce(subject, ''), date, coalesce(error, '') FROM message
             WHERE retry_at IS NOT NULL ORDER BY date DESC LIMIT ?",
        )?;
        Ok(s.query_map([limit], |r| {
            Ok(SetAside {
                message: r.get(0)?,
                account: r.get(1)?,
                remote_id: r.get(2)?,
                subject: r.get(3)?,
                date: r.get(4)?,
                reason: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }

    pub fn attachments(&self, message: i64) -> Result<Vec<AttachmentInfo>> {
        let db = self.r();
        let mut s = db.prepare_cached(&format!("{ATTACHMENT} WHERE a.message = ? ORDER BY a.id"))?;
        Ok(s.query_map([message], attachment_row)?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn attachment(&self, id: i64) -> Result<Option<AttachmentInfo>> {
        Ok(self.w().prepare_cached(&format!("{ATTACHMENT} WHERE a.id = ?"))?.query_row([id], attachment_row).optional()?)
    }
    pub fn attachment_data(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self.r().query_row("SELECT data FROM attachment WHERE id = ?", [id], |r| r.get(0)).optional()?.flatten())
    }
    /// Stores a complete file, or the reason there is none. Never a partial file (SYNC-11).
    pub fn save_attachment(&self, id: i64, r: std::result::Result<&[u8], &str>) -> Result<()> {
        self.w().execute("UPDATE attachment SET data = ?, error = ? WHERE id = ?", params![r.ok(), r.err(), id])?;
        Ok(())
    }
    pub fn refresh_attachments(&self, message: &str, account: i64, c: &Content) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        for a in &c.attachments {
            tx.execute(
                "UPDATE attachment SET remote_id = ? WHERE part = ? AND message = (SELECT id FROM message WHERE account = ? AND remote_id = ?)",
                params![a.remote_id, a.part, account, message],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Discards the local copy of the mailbox so that it downloads again.
    /// Work that exists only here is kept (SYNC-9).
    pub fn rebuild(&self, account: i64) -> Result<()> {
        let mut db = self.w();
        let tx = db.transaction()?;
        for t in ["scan", "seen", "message", "label"] {
            tx.execute(&format!("DELETE FROM {t} WHERE account = ?"), [account])?;
        }
        tx.execute("UPDATE account SET position = NULL, last_scan = NULL, last_ok = NULL WHERE id = ?", [account])?;
        tx.commit()?;
        Ok(())
    }

    // ---- Status and reading ----

    /// Does nothing without a position: the mailbox was reset meanwhile, and an empty one is not up to date.
    pub fn record_ok(&self, account: i64) -> Result<()> {
        self.w_sync()
            .prepare_cached("UPDATE account SET last_ok = ?, problem = NULL WHERE id = ? AND position IS NOT NULL")?
            .execute([now_ms(), account])?;
        Ok(())
    }
    /// `ongoing` means the account as a whole is affected until the next success.
    pub fn record_error(&self, account: i64, e: &str, ongoing: bool) -> Result<()> {
        self.w_sync().execute(
            "UPDATE account SET last_error = ?1, last_error_at = ?2, problem = CASE WHEN ?3 THEN ?1 ELSE problem END WHERE id = ?4",
            params![e, now_ms(), ongoing, account],
        )?;
        Ok(())
    }
    pub fn status(&self, account: i64) -> Result<Status> {
        let mut db = self.l();
        let tx = db.transaction()?; // One moment in time for every number.
        let mut s = tx.query_row(
            "SELECT last_ok, problem, last_error, last_error_at, EXISTS(SELECT 1 FROM scan WHERE account = a.id) FROM account a WHERE id = ?",
            [account],
            |r| {
                let e: Option<String> = r.get(2)?;
                Ok(Status {
                    last_ok: r.get(0)?,
                    problem: r.get(1)?,
                    last_error: e.zip(r.get(3)?),
                    comparing: r.get(4)?,
                    ..Status::default()
                })
            },
        )?;
        (s.messages, s.headers_left, s.content_left, s.set_aside) = tx
            .prepare_cached("SELECT messages, headers_left, content_left, set_aside FROM message_count WHERE account = ?")?
            .query_row([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        // Every test that asks for them checks them as well.
        #[cfg(debug_assertions)]
        {
            let real: (i64, i64, i64, i64) = tx.query_row(
                "SELECT count(*), coalesce(sum(stage = 0 AND retry_at IS NULL), 0), coalesce(sum(stage < 2 AND retry_at IS NULL), 0), count(retry_at)
                 FROM message WHERE account = ?",
                [account],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            debug_assert_eq!((s.messages, s.headers_left, s.content_left, s.set_aside), real, "the kept counts are wrong");
        }
        Ok(s)
    }

    pub fn folders(&self, account: i64) -> Result<Vec<Folder>> {
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT id, remote_id, coalesce(name, remote_id), (SELECT count(*) FROM membership WHERE label = l.id),
                (SELECT count(*) FROM membership WHERE label = l.id AND unread = 1)
             FROM label l WHERE account = ? ORDER BY 3",
        )?;
        Ok(s.query_map([account], |r| {
            Ok(Folder { id: r.get(0)?, remote_id: r.get(1)?, name: r.get(2)?, total: r.get(3)?, unread: r.get(4)? })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    /// Unread messages carrying a label, over every account or one of them.
    pub fn unread(&self, label: &str, account: Option<i64>) -> Result<i64> {
        Ok(self
            .r()
            .prepare_cached(
                "SELECT count(*) FROM label l CROSS JOIN membership m ON m.label = l.id AND m.unread = 1
                 WHERE l.remote_id = ?1 AND (?2 IS NULL OR l.account = ?2)",
            )?
            .query_row(params![label, account], |r| r.get(0))?)
    }
    /// A page of a folder, newest first. Continue from the last row's date and ID.
    pub fn messages(&self, folder: i64, after: Option<(i64, i64)>, limit: usize) -> Result<Vec<Summary>> {
        let (date, id) = after.unwrap_or((i64::MAX, i64::MAX));
        let db = self.r();
        let mut s = db.prepare_cached(
            "SELECT m.id, m.date, m.sender, m.subject, m.snippet, m.unread FROM membership x JOIN message m ON m.id = x.message
             WHERE x.label = ? AND (x.date, x.message) < (?, ?) ORDER BY x.date DESC, x.message DESC LIMIT ?",
        )?;
        Ok(s.query_map(params![folder, date, id, limit as i64], |r| {
            Ok(Summary { id: r.get(0)?, date: r.get(1)?, from: r.get(2)?, subject: r.get(3)?, snippet: r.get(4)?, unread: r.get(5)? })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    /// The text and HTML of a downloaded message.
    pub fn content(&self, message: i64) -> Result<Option<(Option<String>, Option<String>)>> {
        Ok(self
            .r()
            .prepare_cached("SELECT text, html FROM content WHERE message = ?")?
            .query_row([message], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }
    /// Direct read access for tests and checks. It cannot write.
    pub fn with_reader<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        Ok(f(&self.r())?)
    }
}

#[derive(Debug)]
pub enum Fetched {
    Header(Header),
    Content(Content),
    Gone,
    Failed(String),
}

/// Whether a comparison is still the one in progress, and at the same step.
fn is_current(tx: &Transaction, account: i64, at: &Scan) -> Result<bool> {
    let label = at.label.as_deref().unwrap_or("");
    Ok(tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM scan WHERE account = ? AND seq = ? AND label = ? AND token IS ? AND listed = ?)")?
        .query_row(params![account, at.seq, label, at.token, at.listed], |r| r.get(0))?)
}

fn begin_scan(tx: &Transaction, account: i64) -> Result<()> {
    bump(tx, account)?; // Gives every comparison a number of its own.
    tx.execute("DELETE FROM seen WHERE account = ?", [account])?;
    tx.execute(
        "INSERT OR REPLACE INTO scan(account, label, max_id, seq)
         SELECT id, '', (SELECT coalesce(max(id), 0) FROM message), seq FROM account WHERE id = ?",
        [account],
    )?;
    Ok(())
}

/// The beginning of a message's text, on one line.
fn preview(c: &Content) -> String {
    let text = match (&c.text, &c.html) {
        (Some(t), _) if !t.trim().is_empty() => t.chars().take(5000).collect(),
        (_, Some(h)) => mail_parser::decoders::html::html_to_text(&h.chars().take(100_000).collect::<String>()),
        _ => String::new(),
    };
    let words = text.split_whitespace().filter(|w| !w.chars().all(|c| !c.is_alphanumeric()) || w.chars().count() < 3);
    let mut s = String::new();
    for w in words {
        if s.chars().count() + w.chars().count() > 200 {
            break;
        }
        s += if s.is_empty() { "" } else { " " };
        s += w;
    }
    s
}

fn save_content(tx: &Transaction, message: i64, c: &Content) -> Result<()> {
    tx.prepare_cached("INSERT OR REPLACE INTO content VALUES(?, ?, ?)")?.execute(params![message, c.text, c.html])?;
    for a in &c.attachments {
        let Attachment { part, remote_id, name, mime, content_id, size, data } = a;
        let id: i64 = tx.prepare_cached("UPDATE attachment_last SET id = id + 1 RETURNING id")?.query_row([], |r| r.get(0))?;
        tx.prepare_cached(
            "INSERT INTO attachment(message, part, remote_id, name, mime, content_id, size, data, id) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(message, part) DO UPDATE SET remote_id = ?3, data = coalesce(?8, data)",
        )?
        .execute(params![message, part, remote_id, name, mime, content_id, size, data, id])?;
    }
    Ok(())
}

const ATTACHMENT: &str = "SELECT a.id, m.remote_id, a.part, a.remote_id, a.name, a.size, a.data IS NOT NULL, a.error, a.mime, a.content_id
    FROM attachment a JOIN message m ON m.id = a.message";
fn attachment_row(r: &rusqlite::Row) -> rusqlite::Result<AttachmentInfo> {
    Ok(AttachmentInfo {
        id: r.get(0)?,
        message: r.get(1)?,
        part: r.get(2)?,
        remote_id: r.get(3)?,
        name: crate::text::plain_name(&r.get::<_, String>(4)?),
        size: r.get(5)?,
        ready: r.get(6)?,
        error: r.get(7)?,
        mime: r.get(8)?,
        content_id: r.get(9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("inwatch-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("mail.db")
    }

    #[test]
    fn saves_get_smaller_on_a_slow_disk_and_grow_again() {
        let p = Pace::new(16, 100);
        p.took(100, Duration::from_secs(3));
        assert_eq!(p.size(), 50);
        for _ in 0..5 {
            p.took(p.size(), Duration::from_secs(1));
        }
        assert_eq!(p.size(), 16);
        // A small save says nothing about a large one.
        p.took(1, Duration::from_millis(5));
        assert_eq!(p.size(), 16);
        for _ in 0..5 {
            p.took(p.size(), Duration::from_millis(5));
        }
        assert_eq!(p.size(), 100);
    }

    #[test]
    fn empty_positions_cannot_exist() {
        for s in ["", " ", "0", "000"] {
            assert_eq!(Position::new(s), None);
        }
        let s = Store::open(&temp("position"), &Key([1; 32])).unwrap();
        let a = s.add_account("t", "a").unwrap();
        assert!(s.w().execute("UPDATE account SET position = '' WHERE id = ?", [a]).is_err());
    }

    #[test]
    fn wrong_key_is_refused_and_the_file_is_unreadable_without_one() {
        let p = temp("key");
        Store::open(&p, &Key([1; 32])).unwrap().add_account("t", "someone@example.com").unwrap();
        let before = std::fs::read(&p).unwrap();
        assert!(matches!(Store::open(&p, &Key([2; 32])), Err(StoreError::WrongKey)));
        assert_eq!(before, std::fs::read(&p).unwrap());
        assert!(!before.starts_with(b"SQLite format 3"));
        for f in std::fs::read_dir(p.parent().unwrap()).unwrap() {
            let d = std::fs::read(f.unwrap().path()).unwrap();
            assert!(!d.windows(7).any(|w| w == b"someone"));
        }
        assert_eq!(Store::open(&p, &Key([1; 32])).unwrap().accounts().unwrap().len(), 1);
    }

    /// Mail from before the counts were kept is counted once, and every kind of change after that.
    #[test]
    fn counts_are_kept_with_the_messages() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        let before = MIGRATIONS.iter().position(|m| *m == COUNTS).unwrap();
        migrate(&mut db, &MIGRATIONS[..before]).unwrap();
        db.execute_batch(
            "INSERT INTO account(id, provider, address) VALUES(1, 't', 'a'), (2, 't', 'b');
             INSERT INTO message(account, remote_id, stage, retry_at) VALUES(1, 'a', 0, NULL), (1, 'b', 1, NULL), (1, 'c', 2, NULL), (1, 'd', 0, 5);",
        )
        .unwrap();
        migrate(&mut db, MIGRATIONS).unwrap();
        let counts = |a: i64| -> Option<[i64; 4]> {
            let q = "SELECT messages, headers_left, content_left, set_aside FROM message_count WHERE account = ?";
            db.query_row(q, [a], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?])).optional().unwrap()
        };
        let version = || db.query_row("SELECT n FROM list_version", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((counts(1), counts(2)), (Some([4, 1, 2, 1]), Some([0; 4])));
        let run = |sql: &str| db.execute_batch(sql).unwrap();
        run("INSERT OR IGNORE INTO message(account, remote_id) VALUES(2, 'a'), (2, 'a'), (2, 'b')");
        assert_eq!(counts(2), Some([2, 2, 2, 0]));
        run("UPDATE message SET stage = 1, date = 7 WHERE account = 2");
        assert_eq!(counts(2), Some([2, 0, 2, 0]));
        // The rest of a message arrives. No list looks different.
        let v = version();
        run("UPDATE message SET stage = 2 WHERE account = 2 AND remote_id = 'a'");
        run("UPDATE message SET stage = 0 WHERE account = 2 AND remote_id = 'b'");
        assert_eq!((counts(2), version()), (Some([2, 1, 1, 0]), v));
        run("UPDATE message SET retry_at = 9 WHERE account = 2 AND remote_id = 'b'");
        assert_eq!(counts(2), Some([2, 0, 0, 1]));
        run("UPDATE message SET retry_at = NULL WHERE account = 2; UPDATE message SET unread = 1 WHERE account = 2 AND remote_id = 'a'");
        assert_eq!(counts(2), Some([2, 1, 1, 0]));
        assert!(version() > v);
        run(
            "DELETE FROM message WHERE account = 2 AND remote_id = 'b'; DELETE FROM account WHERE id = 1; INSERT INTO account(id, provider, address) VALUES(3, 't', 'c')",
        );
        assert_eq!((counts(1), counts(2), counts(3)), (None, Some([1, 0, 0, 0]), Some([0; 4])));
    }

    fn with_file(data: Option<&[u8]>) -> Content {
        let a = Attachment {
            part: "1".into(),
            remote_id: Some("r".into()),
            name: "report.pdf".into(),
            mime: "application/pdf".into(),
            content_id: None,
            size: 5,
            data: data.map(<[u8]>::to_vec),
        };
        Content { attachments: vec![a], ..Content::default() }
    }

    /// A message is deleted while its file is on the way, and another account's file comes right after it.
    #[test]
    fn a_late_download_never_reaches_another_attachment() {
        let st = Store::open(&temp("late"), &Key([1; 32])).unwrap();
        let (a, b) = (st.add_account("t", "a@example.com").unwrap(), st.add_account("t", "b@example.com").unwrap());
        let arrive = |account: i64, c: &Content| {
            let mut db = st.w();
            let tx = db.transaction().unwrap();
            tx.execute("INSERT INTO message(account, remote_id, stage) VALUES(?, 'm', 2)", [account]).unwrap();
            let m = tx.last_insert_rowid();
            save_content(&tx, m, c).unwrap();
            tx.commit().unwrap();
            m
        };
        let m = arrive(a, &with_file(None));
        let old = st.attachments(m).unwrap()[0].id;
        st.w().execute("DELETE FROM message WHERE id = ?", [m]).unwrap();
        let other = st.attachments(arrive(b, &with_file(Some(b"other")))).unwrap()[0].id;
        assert_ne!(old, other);
        assert!(st.attachment(old).unwrap().is_none() && st.attachment_data(old).unwrap().is_none());
        st.save_attachment(old, Ok(b"first")).unwrap();
        st.save_attachment(old, Err("failed")).unwrap();
        assert_eq!(
            (st.attachment_data(other).unwrap().as_deref(), st.attachment(other).unwrap().unwrap().error),
            (Some(&b"other"[..]), None)
        );
    }

    /// The same for mail that was here before the numbers were kept.
    #[test]
    fn attachments_from_before_keep_their_numbers() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        let before = MIGRATIONS.iter().position(|m| *m == ATTACHMENT_IDS).unwrap();
        migrate(&mut db, &MIGRATIONS[..before]).unwrap();
        db.execute_batch(
            "INSERT INTO account(id, provider, address) VALUES(1, 't', 'a');
             INSERT INTO message(id, account, remote_id, stage) VALUES(1, 1, 'a', 2), (2, 1, 'b', 2);
             INSERT INTO attachment(id, message, part, name, mime, size) VALUES(3, 1, '1', 'x', 'a/b', 1), (7, 1, '2', 'y', 'a/b', 1);",
        )
        .unwrap();
        migrate(&mut db, MIGRATIONS).unwrap();
        db.execute("DELETE FROM attachment WHERE id = 7", []).unwrap();
        let tx = db.transaction().unwrap();
        // The second time, only the contents are new.
        for data in [None, Some(&b"hello"[..])] {
            save_content(&tx, 2, &with_file(data)).unwrap();
        }
        let l: Vec<(i64, Option<Vec<u8>>)> = tx
            .prepare("SELECT id, data FROM attachment ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(l, [(3, None), (8, Some(b"hello".to_vec()))]);
    }

    #[test]
    fn a_failed_upgrade_changes_nothing() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, &["CREATE TABLE a(x)"]).unwrap();
        assert!(migrate(&mut db, &["CREATE TABLE a(x)", "CREATE TABLE b(x); INSERT INTO nope VALUES(1)"]).is_err());
        let b = |db: &Connection| db.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'b'", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(b(&db), 0);
        migrate(&mut db, &["CREATE TABLE a(x)", "CREATE TABLE b(x)"]).unwrap();
        assert_eq!(b(&db), 1);
        assert!(matches!(migrate(&mut db, &["CREATE TABLE a(x)"]), Err(StoreError::TooNew)));
    }

    /// Seen under load: large repairs took the writer again and again, and a send waited for seconds.
    #[test]
    fn long_repairs_let_others_take_their_turn() {
        let s = Store::open(&temp("turns"), &Key([1; 32])).unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let worst = std::thread::scope(|t| {
            for _ in 0..2 {
                t.spawn(|| {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let _db = s.w();
                        std::thread::sleep(Duration::from_millis(5)); // One piece of a repair.
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(50));
            let waits = (0..20).map(|_| {
                let t = std::time::Instant::now();
                drop(s.durable());
                t.elapsed()
            });
            let worst = waits.max().unwrap();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            worst
        });
        println!("longest wait {worst:?}");
        assert!(worst < Duration::from_millis(150), "{worst:?}");
    }

    /// Found by killing the program: a comparison that restarted while a step of the old one was
    /// finishing skipped its list of all messages, and new mail stayed missing without an error.
    #[test]
    fn an_old_comparison_cannot_touch_a_new_one() {
        let s = Store::open(&temp("scan"), &Key([1; 32])).unwrap();
        let a = s.add_account("t", "a").unwrap();
        let ids = |r: std::ops::Range<i32>| r.map(|i| i.to_string()).collect::<Vec<_>>();
        s.restart_from(a, &Position::new("5").unwrap()).unwrap();
        let first = s.scan(a).unwrap().unwrap();
        assert!(s.scan_page(a, &first, &ids(0..10), None).unwrap());
        let old = s.scan(a).unwrap().unwrap();
        assert!(old.listed);
        // The server rejects the position just as the old comparison is about to repair and move on.
        s.restart_from(a, &Position::new("9").unwrap()).unwrap();
        let new = s.scan(a).unwrap().unwrap();
        assert_eq!(s.scan_repair(a, &old, || {}).unwrap(), 0);
        s.scan_next(a, &old).unwrap();
        s.scan_retry(a, &old).unwrap();
        assert!(!s.scan_page(a, &first, &ids(0..5), None).unwrap());
        assert_eq!(s.scan(a).unwrap().unwrap(), new);
        assert_eq!(s.status(a).unwrap().messages, 10, "messages were deleted against an unfinished list");
        assert!(s.scan_page(a, &new, &ids(2..12), None).unwrap());
        s.scan_repair(a, &s.scan(a).unwrap().unwrap(), || {}).unwrap();
        assert_eq!(s.status(a).unwrap().messages, 10);
    }

    /// Every table must be either part of the rebuildable copy or local work.
    #[test]
    fn rebuild_keeps_everything_that_exists_only_here() {
        let s = Store::open(&temp("rebuild"), &Key([1; 32])).unwrap();
        let a = s.add_account("t", "a").unwrap();
        s.restart_from(a, &Position::new("5").unwrap()).unwrap();
        let (p5, p6) = (Position::new("5").unwrap(), Position::new("6").unwrap());
        assert!(s.apply(a, &p5, Instant::now(), &[Change::Added("m".into())], &p6).unwrap());
        s.w()
            .execute_batch(
                "INSERT INTO outgoing(id, account, draft, changed) VALUES(1, 1, '{}', 0);
             INSERT INTO outgoing(account, state, draft, changed, message_id, raw, send_at) VALUES(1, 'queued', '{}', 0, 'i', x'00', 0);
             INSERT INTO outgoing_file(outgoing, name, mime, data) VALUES(1, 'f', 'a/b', x'00');
             INSERT INTO identity VALUES(1, 'a', '', '', 1);
             INSERT INTO spare_draft(message_id, account, since) VALUES('i', 1, 0);
             INSERT INTO waiting_change(account, remote_id, label, wanted, since) VALUES(1, 'm', 'INBOX', 0, 0);
             INSERT INTO signature VALUES(1, 'a', '');
             INSERT INTO rule(account, rule) VALUES(1, '{}');
             INSERT INTO rule_leftover VALUES(1, 'r');
             INSERT INTO rule_service(account) VALUES(1);
             INSERT INTO rule_done VALUES(1, 'm');
             INSERT INTO snooze VALUES(1, 'm', 5, 0, NULL);
             INSERT INTO setting VALUES('n', 'v');",
            )
            .unwrap();
        s.rebuild(a).unwrap();
        // An answer that was on its way during the rebuild must not bring the old position back.
        assert!(!s.apply(a, &p6, Instant::now(), &[Change::Added("n".into())], &Position::new("7").unwrap()).unwrap());
        assert_eq!(s.position(a).unwrap(), None);
        assert_eq!(s.status(a).unwrap().messages, 0);
        let mut left = vec![];
        let names: Vec<String> = s
            .r()
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY 1")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            // The indexes keep rows about themselves.
            .filter(|n: &String| !["search_words", "search_parts", "search_starts", "search_people"].iter().any(|i| n.starts_with(i)))
            .collect();
        for t in names {
            left.push((s.r().query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).unwrap(), t));
        }
        left.retain(|(n, _)| *n > 0);
        let kept = [
            (1, "account"),
            // Goes on, so that no number is used twice.
            (1, "attachment_last"),
            (1, "identity"),
            // One row each, always.
            (1, "list_version"),
            (1, "message_count"),
            (2, "outgoing"),
            (1, "outgoing_file"),
            (1, "rule"),
            (1, "rule_done"),
            (1, "rule_leftover"),
            (1, "rule_service"),
            (1, "setting"),
            (1, "signature"),
            (1, "snooze"),
            (1, "spare_draft"),
            (1, "waiting_change"),
        ];
        assert_eq!(left, kept.map(|(n, t)| (n, t.to_string())));
    }
}
