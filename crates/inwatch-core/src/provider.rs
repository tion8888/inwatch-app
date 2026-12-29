//! The one interface every mail service implements.
use crate::{
    rules::{Remote, Rule},
    search::Search,
};
use std::future::Future;

/// The label that marks a message unread. It is stored as a flag, not a folder.
pub const UNREAD: &str = "UNREAD";

/// A saved place in the server's change list. It can never be empty or zero (SYNC-1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position(String);

impl Position {
    pub fn new(s: &str) -> Option<Self> {
        let s = s.trim();
        (!s.is_empty() && s.bytes().any(|b| b != b'0')).then(|| Position(s.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The service cannot be reached.
    Offline(String),
    /// The request was accepted, but no complete answer came back in time.
    NoAnswer,
    RateLimited,
    /// The person has to sign in again.
    SignIn(String),
    /// The service refused the account or the app.
    Denied(String),
    NotFound,
    /// The saved position is no longer usable.
    PositionRejected,
    /// The service does not list this much at once.
    TooMany,
    /// The service will never accept this message as it is.
    Refused(String),
    /// The service failed on this request.
    Server(u16),
    /// The answer made no sense.
    BadAnswer(String),
}

impl Error {
    /// True when the problem is with the account or connection, not with one item.
    pub fn affects_account(&self) -> bool {
        matches!(self, Error::Offline(_) | Error::RateLimited | Error::SignIn(_) | Error::Denied(_))
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Offline(e) => write!(f, "Cannot reach the server: {e}"),
            Error::NoAnswer => write!(f, "The mail service did not answer in time"),
            Error::RateLimited => write!(f, "The mail service asked InWatch to slow down"),
            Error::SignIn(e) => write!(f, "Sign in again: {e}"),
            Error::Denied(e) if e == crate::google::SWITCHED_OFF => f.write_str(
                "Gmail is not switched on for InWatch's registration at Google. In Google Cloud, open APIs & Services, find the Gmail API and choose Enable. InWatch then goes on by itself after a few minutes.",
            ),
            Error::Denied(e) => write!(f, "The mail service refused access: {e}"),
            Error::Refused(e) => write!(f, "The mail service refused this message: {e}"),
            Error::NotFound => write!(f, "The item is no longer on the server"),
            Error::PositionRejected => write!(f, "The saved sync position expired"),
            Error::TooMany => write!(f, "The mail service cannot list this much at once"),
            Error::Server(c @ 400..500) => write!(f, "The mail service turned down a request ({c})"),
            Error::Server(c) => write!(f, "The mail service had an internal error ({c})"),
            Error::BadAnswer(e) => write!(f, "The mail service sent an unreadable answer: {e}"),
        }
    }
}
impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// A message being sent. Everything else makes room for it.
    Send,
    /// New mail and anything the person asked for.
    Urgent,
    /// The newest mail on a first sync.
    Recent,
    Background,
}

#[derive(Clone, Debug)]
pub struct Label {
    pub id: String,
    pub name: String,
}

/// One page of message IDs, newest first.
#[derive(Debug, Default)]
pub struct Page {
    pub ids: Vec<String>,
    pub next: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Change {
    Added(String),
    /// What it says may be different now, so it has to be downloaded again. Only drafts change like this.
    Edited(String),
    Deleted(String),
    LabelsAdded(String, Vec<String>),
    LabelsRemoved(String, Vec<String>),
    /// Everything a message carries besides its folder: unread, starred and categories. Any other of these is gone.
    Marks(String, Vec<String>),
}

#[derive(Debug)]
pub struct Changes {
    pub items: Vec<Change>,
    /// Covers exactly the items above.
    pub next: Position,
    pub more: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Header {
    pub thread: String,
    pub labels: Vec<String>,
    /// Milliseconds since 1970.
    pub date: i64,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub snippet: String,
    pub message_id: String,
    /// Where replies should go, if not to the sender.
    pub reply_to: String,
    /// IDs of the messages this one answers.
    pub references: String,
    pub size: i64,
}

#[derive(Debug, Default, Clone)]
pub struct Content {
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// Another time for a meeting, where the service itself says so. Calendar files are read later.
    pub proposal: Option<crate::calendar::Proposal>,
}

#[derive(Debug, Default, Clone)]
pub struct Attachment {
    /// Where the attachment sits in the message. This never changes.
    pub part: String,
    /// The service's download ID. Some services change it over time.
    pub remote_id: Option<String>,
    pub name: String,
    pub mime: String,
    pub content_id: Option<String>,
    pub size: i64,
    /// Present when the service sent the data along with the message.
    pub data: Option<Vec<u8>>,
}

/// Read access to one mailbox. Every method must finish within a deadline of its own.
pub trait MailProvider: Send + Sync + 'static {
    /// The current end of the change list.
    fn position(&self) -> impl Future<Output = Result<Position>> + Send;
    fn labels(&self) -> impl Future<Output = Result<Vec<Label>>> + Send;
    /// Every message, or those with one label. Includes spam and trash.
    fn list(&self, label: Option<&str>, page: Option<&str>) -> impl Future<Output = Result<Page>> + Send;
    fn changes(&self, since: &Position) -> impl Future<Output = Result<Changes>> + Send;
    fn header(&self, id: &str, p: Priority) -> impl Future<Output = Result<Header>> + Send;
    fn content(&self, id: &str, p: Priority) -> impl Future<Output = Result<Content>> + Send;
    /// Nobody will ask for the headers of these listed messages, so there is no need to keep them.
    fn not_needed(&self, _ids: &[String]) {}
    /// Whether it is keeping quiet because the service asked for that. `None` if it does not wait by itself.
    fn resting(&self) -> Option<bool> {
        None
    }
    fn attachment(&self, message: &str, id: &str, p: Priority) -> impl Future<Output = Result<Vec<u8>>> + Send;
    /// Lets the service search, newest first, for mail that is not complete on this computer yet. Returns
    /// at most this many message IDs, or nothing if the service cannot search. The core checks dates,
    /// folders and marks again, so an answer may be too broad.
    fn search(&self, _q: &Search, _most: usize) -> impl Future<Output = Result<Option<Vec<String>>>> + Send {
        async { Ok(None) }
    }
    /// Whether [`Attachment::size`] is the exact length of the file.
    fn exact_sizes(&self) -> bool {
        true
    }
    /// True while a request waits its turn under the service's rate limit.
    fn waiting_for_quota(&self) -> bool {
        false
    }
}

/// Changes to mail that is already in the mailbox. It is separate from [`MailProvider`], so reading
/// can never change anything. Every method must finish within a deadline of its own.
pub trait ChangeProvider: Send + Sync + 'static {
    /// The most messages one call accepts.
    const MOST: usize;
    /// Adds and removes labels on several messages. Repeating a call that already worked is harmless.
    fn change(&self, ids: &[String], add: &[String], remove: &[String]) -> impl Future<Output = Result<()>> + Send;
    /// Hands over the old and new IDs of messages that got another ID by a change. Does nothing where IDs
    /// never change. If `tell` fails, they are handed over again next time.
    fn moved<E>(&self, _tell: impl FnOnce(&[(String, String)]) -> std::result::Result<(), E>) -> std::result::Result<(), E> {
        Ok(())
    }
}

/// The rules that the service itself applies to new mail. Every method must finish within a deadline of its own.
pub trait RuleProvider: Send + Sync + 'static {
    /// Every rule, in the service's order.
    fn rules(&self) -> impl Future<Output = Result<Vec<Remote>>> + Send;
    /// Makes a rule and returns its ID. `instead_of` still exists and gives up its place in the order.
    fn create_rule(&self, rule: &Rule, instead_of: Option<&str>) -> impl Future<Output = Result<String>> + Send;
    fn delete_rule(&self, id: &str) -> impl Future<Output = Result<()>> + Send;
}

/// An address this account may send from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub address: String,
    pub name: String,
    pub signature: String,
    pub default: bool,
}

/// Sending from one account. It has its own connection and its own sign-in check, so trouble with
/// receiving never holds it up (SEND-5, SEND-6). Every method must finish within a deadline of its own.
///
/// Sending happens in two steps. A draft is saved on the server, and then that draft is sent. Sending
/// uses the draft up, so a draft that still exists was not sent.
pub trait SendProvider: Send + Sync + 'static {
    /// The addresses this account may send from. Fails if the account may not send at all.
    fn identities(&self) -> impl Future<Output = Result<Vec<Identity>>> + Send;
    /// Saves a finished message as a draft and returns the draft's ID. The core only passes that ID back,
    /// so it may also hold whatever helps `find_sent` later.
    fn save_draft(&self, raw: &[u8], thread: Option<&str>) -> impl Future<Output = Result<String>> + Send;
    /// Sends a draft and returns the ID of the sent message.
    fn send_draft(&self, draft: &str) -> impl Future<Output = Result<String>> + Send;
    fn draft_exists(&self, draft: &str) -> impl Future<Output = Result<bool>> + Send;
    /// Succeeds only if the draft was there. After that it can no longer be sent.
    fn delete_draft(&self, draft: &str) -> impl Future<Output = Result<()>> + Send;
    /// Drafts with this permanent message ID.
    fn find_drafts(&self, message_id: &str) -> impl Future<Output = Result<Vec<String>>> + Send;
    /// Removes drafts of a finished message that are only half deleted, which `find_drafts` does not name.
    fn clear_drafts(&self, _message_id: &str) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(Ok(()))
    }
    /// The sent message with this permanent message ID, which was saved as `draft`. Services may replace
    /// the Message-ID header, as Gmail does, so look for [`crate::compose::MARK`] where they do.
    fn find_sent(&self, message_id: &str, draft: Option<&str>) -> impl Future<Output = Result<Option<String>>> + Send;
    /// Whether a message is in the Sent folder.
    fn is_sent(&self, id: &str) -> impl Future<Output = Result<bool>> + Send;
    /// Puts a draft of a message that was sent into Sent, where the service does not do that by itself.
    fn file_sent(&self, _draft: &str) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }
}
