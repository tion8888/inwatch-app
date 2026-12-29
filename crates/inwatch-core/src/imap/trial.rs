//! Sends a few messages from a real account to itself, and moves and marks them, to learn whether the
//! service behaves as InWatch expects.
//!
//! Every message it makes is named "InWatch test" and goes to the account itself. [`Guard`] refuses to
//! send, move or mark anything else, whatever mistake there may be elsewhere. At the end they are all in
//! the trash. Its words never hold an address or anything from another message.
use super::{Imap, ImapChanger, ImapSender, Lane, read_id};
use crate::{
    changes::{self, Changer},
    compose::{Address, Draft, File, Original, Reply, reply},
    outbox::{self, Outbox, State, TakenBack},
    provider::{ChangeProvider, Error, Identity, MailProvider, Priority, Result, SendProvider, UNREAD},
    store::{Store, now_ms},
    sync::Engine,
};
use mail_parser::MessageParser;
use parking_lot::Mutex;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

const NAME: &str = "InWatch test ";
/// The most messages one run may send.
const MOST: usize = 10;
const EXTENSIONS: [&str; 10] =
    ["CONDSTORE", "QRESYNC", "UIDPLUS", "MOVE", "ESEARCH", "LIST-STATUS", "SPECIAL-USE", "OBJECTID", "PREVIEW", "IDLE"];

type Failed = Box<dyn std::error::Error + Send + Sync>;

/// How long to wait. Tests hurry.
#[derive(Clone, Debug)]
pub struct Patience {
    /// For anything that should happen soon.
    pub soon: Duration,
    /// For messages that were sent twice to show up.
    pub late: Duration,
    pub outbox: outbox::Config,
    pub changes: changes::Config,
}
impl Default for Patience {
    fn default() -> Self {
        Patience {
            soon: Duration::from_secs(180),
            late: Duration::from_secs(30),
            outbox: outbox::Config::default(),
            changes: changes::Config::default(),
        }
    }
}

/// What the trial says while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    Bad,
    /// How this service does it, where more than one way is right.
    Note,
}

/// Lets only this run's own messages through.
struct Guard<P> {
    provider: P,
    mail: Imap,
    me: String,
    subject: String,
    /// The permanent IDs of the messages that were saved.
    saved: Arc<Mutex<HashSet<String>>>,
    /// Messages known to be this run's own, by their place.
    own: Mutex<HashSet<String>>,
    /// Loses the next answer to sending, or to saving a draft, as a dropped connection would.
    lose_sent: Arc<AtomicBool>,
    lose_draft: Arc<AtomicBool>,
}
fn refused() -> Error {
    Error::Refused("this test may only touch its own messages".into())
}
impl<P> Guard<P> {
    fn new(provider: P, mail: &Imap, me: &str, subject: &str) -> Self {
        Guard {
            provider,
            mail: mail.clone(),
            me: me.into(),
            subject: subject.into(),
            saved: Arc::default(),
            own: Mutex::default(),
            lose_sent: Arc::default(),
            lose_draft: Arc::default(),
        }
    }
    fn is_own(&self, subject: &str) -> bool {
        subject.trim_start_matches("Re: ").starts_with(&self.subject)
    }
    fn saved(&self, message_id: &str) -> Result<()> {
        if self.saved.lock().contains(message_id.trim_matches(['<', '>'])) { Ok(()) } else { Err(refused()) }
    }
    fn draft(&self, draft: &str) -> Result<()> {
        self.saved(read_id(draft)?.2)
    }
}
impl SendProvider for Guard<ImapSender> {
    async fn identities(&self) -> Result<Vec<Identity>> {
        self.provider.identities().await
    }
    async fn save_draft(&self, raw: &[u8], thread: Option<&str>) -> Result<String> {
        let (from, to) = super::send::envelope(raw)?;
        let m = MessageParser::new().parse_headers(raw).ok_or(refused())?;
        let id = m.message_id().ok_or(refused())?;
        let mine = |a: &String| a.eq_ignore_ascii_case(&self.me);
        if !mine(&from) || !to.iter().all(mine) || !self.is_own(m.subject().unwrap_or_default()) {
            return Err(refused());
        }
        {
            let mut l = self.saved.lock();
            if l.len() >= MOST && !l.contains(id) {
                return Err(Error::Refused("this test sends no more than that".into()));
            }
            l.insert(id.into());
        }
        let r = self.provider.save_draft(raw, thread).await;
        if r.is_ok() && self.lose_draft.swap(false, SeqCst) { Err(Error::NoAnswer) } else { r }
    }
    async fn send_draft(&self, draft: &str) -> Result<String> {
        self.draft(draft)?;
        let r = self.provider.send_draft(draft).await;
        if r.is_ok() && self.lose_sent.swap(false, SeqCst) { Err(Error::NoAnswer) } else { r }
    }
    async fn draft_exists(&self, draft: &str) -> Result<bool> {
        self.draft(draft)?;
        self.provider.draft_exists(draft).await
    }
    async fn delete_draft(&self, draft: &str) -> Result<()> {
        self.draft(draft)?;
        self.provider.delete_draft(draft).await
    }
    async fn find_drafts(&self, message_id: &str) -> Result<Vec<String>> {
        self.provider.find_drafts(message_id).await
    }
    async fn clear_drafts(&self, message_id: &str) -> Result<()> {
        // Nothing of a message that was never saved can be left.
        if self.saved(message_id).is_err() {
            return Ok(());
        }
        self.provider.clear_drafts(message_id).await
    }
    async fn find_sent(&self, message_id: &str, draft: Option<&str>) -> Result<Option<String>> {
        self.provider.find_sent(message_id, draft).await
    }
    async fn is_sent(&self, id: &str) -> Result<bool> {
        self.draft(id)?;
        self.provider.is_sent(id).await
    }
    async fn file_sent(&self, draft: &str) -> Result<()> {
        self.draft(draft)?;
        self.provider.file_sent(draft).await
    }
}
impl ChangeProvider for Guard<ImapChanger> {
    const MOST: usize = <ImapChanger as ChangeProvider>::MOST;
    async fn change(&self, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
        for id in ids {
            // Once it was seen to be one of ours, its old place may be empty after a move.
            if self.own.lock().contains(id) {
                continue;
            }
            if !self.is_own(&self.mail.header(id, Priority::Urgent).await?.subject) {
                return Err(refused());
            }
            self.own.lock().insert(id.clone());
        }
        self.provider.change(ids, add, remove).await
    }
    fn moved<E>(&self, tell: impl FnOnce(&[(String, String)]) -> std::result::Result<(), E>) -> std::result::Result<(), E> {
        self.provider.moved(tell)
    }
}

/// One copy of a test message in the local database.
struct Copy {
    id: i64,
    remote: String,
    thread: String,
    labels: Vec<String>,
}
impl Copy {
    fn is_in(&self, label: &str) -> bool {
        self.labels.iter().any(|l| l == label)
    }
}

struct Trial<'a> {
    st: Arc<Store>,
    account: i64,
    me: String,
    subject: String,
    patience: Patience,
    say: &'a mut dyn FnMut(Verdict, &str),
    fine: bool,
}
impl Trial<'_> {
    fn say(&mut self, ok: bool, what: &str) {
        self.fine &= ok;
        (self.say)(if ok { Verdict::Fine } else { Verdict::Bad }, what);
    }
    fn note(&mut self, what: &str) {
        (self.say)(Verdict::Note, what);
    }
    fn draft(&self, what: &str) -> Draft {
        Draft {
            from: Address::new("", &self.me),
            to: vec![Address::new("", &self.me)],
            subject: format!("{}· {what} ✓", self.subject),
            text: format!("InWatch sent this test message to its own account.\n\nPart checked: {what}.\nAccents: é ü ñ 日本語\n"),
            ..Draft::default()
        }
    }
    fn press(&self, d: &Draft, file: Option<&File>, after: Duration) -> std::result::Result<i64, Failed> {
        let id = self.st.new_draft(self.account, d)?;
        if let Some(f) = file {
            self.st.add_file(id, f)?;
        }
        self.st.send(id, now_ms() + after.as_millis() as i64)?;
        Ok(id)
    }
    /// Waits until InWatch knows what became of a message.
    async fn settled(&self, id: i64) -> std::result::Result<(State, String), Failed> {
        let begin = Instant::now();
        loop {
            let o = self.st.outgoing(id)?.ok_or("the record of a message disappeared")?;
            if matches!(o.state, State::Confirmed | State::Failed | State::Uncertain) || begin.elapsed() > self.patience.soon {
                let why = o.notice.map_or(String::new(), |n| format!(". {}", n.reason));
                return Ok((o.state, format!("{:?} after {:.1} s{why}", o.state, begin.elapsed().as_secs_f64())));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    async fn sent(&mut self, id: i64, what: &str) -> std::result::Result<(), Failed> {
        let (state, how) = self.settled(id).await?;
        self.say(state == State::Confirmed, &format!("{what}: {how}"));
        Ok(())
    }
    fn copies(&self, subject: &str) -> std::result::Result<Vec<Copy>, Failed> {
        Ok(self.st.with_reader(|db| {
            let mut labels = db.prepare("SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?")?;
            // A message whose header is being read again is still shown, as in the app.
            let mut q = db.prepare(
                "SELECT id, remote_id, coalesce(thread, ''), unread FROM message
                 WHERE account = ? AND subject = ? AND (stage > 0 OR date > 0) ORDER BY id",
            )?;
            let rows = q.query_map((self.account, subject), |r| {
                let mut l: Vec<String> = labels.query_map([r.get::<_, i64>(0)?], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                l.extend(r.get::<_, bool>(3)?.then(|| UNREAD.into()));
                Ok(Copy { id: r.get(0)?, remote: r.get(1)?, thread: r.get(2)?, labels: l })
            })?;
            rows.collect()
        })?)
    }
    async fn soon(&self, what: impl Fn(&Self) -> std::result::Result<bool, Failed>) -> std::result::Result<bool, Failed> {
        let begin = Instant::now();
        while !what(self)? {
            if begin.elapsed() > self.patience.soon {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(true)
    }
    async fn accepted(&self) -> std::result::Result<bool, Failed> {
        self.soon(|t| Ok(t.st.waiting_changes(t.account)?.count == 0)).await
    }
}

/// Runs the whole trial. The local copy has to be complete, and `sync` has to be running. Returns whether
/// everything went as expected.
pub async fn run(
    st: &Arc<Store>,
    account: i64,
    sync: &Engine<Imap>,
    patience: Patience,
    say: &mut dyn FnMut(Verdict, &str),
) -> std::result::Result<bool, Failed> {
    let mail = sync.provider().clone();
    let me = mail.shared.settings.address.clone();
    let subject = format!("{NAME}{:06x} ", now_ms() / 1000 % 0x100_0000);
    let sender = Guard::new(mail.sender(), &mail, &me, &subject);
    let changer = Guard::new(mail.changer(), &mail, &me, &subject);
    let (lose_sent, lose_draft) = (sender.lose_sent.clone(), sender.lose_draft.clone());
    let saved = sender.saved.clone();
    let outbox = Outbox::start(st.clone(), account, sender, patience.outbox.clone());
    let _changer = Changer::start(st.clone(), account, changer, patience.changes.clone());
    let mut t = Trial { st: st.clone(), account, me, subject, patience, say, fine: true };
    let now = Duration::ZERO;

    // Taken back first, so that any late copy has the whole trial to show up.
    let undone = t.draft("undo");
    let id = t.press(&undone, None, t.patience.soon)?;
    tokio::time::sleep(t.patience.late.min(Duration::from_secs(2))).await;
    let back = st.take_back(id)?;
    t.say(back == TakenBack::Done, "undo");

    let file = |name: &str, n: usize| File {
        name: name.into(),
        mime: "application/octet-stream".into(),
        content_id: None,
        data: (0..n).map(|i| (i * 31 % 251) as u8).collect(),
    };
    let (small, large) = (file("pr\u{fc}fung.bin", 300_000), file("large.bin", 4_000_000));
    let mut subjects = vec![];
    for (what, file) in [("plain text", None), ("attachment", Some(&small)), ("large attachment", Some(&large)), ("lost draft", None)] {
        lose_draft.store(what == "lost draft", SeqCst);
        let mut d = t.draft(what);
        d.html = file.map(|_| "<p>InWatch sent this <b>test message</b> to its own account.</p>".into());
        let id = t.press(&d, file, now)?;
        t.sent(id, what).await?;
        subjects.push((what, d.subject));
    }
    // The answer can only be made up for where the service files sent mail by itself.
    lose_sent.store(true, SeqCst);
    let d = t.draft("lost answer");
    let id = t.press(&d, None, now)?;
    let (state, how) = t.settled(id).await?;
    t.say(matches!(state, State::Confirmed | State::Uncertain), &format!("lost answer: {how}"));
    let files_sent = state == State::Confirmed;
    t.note(if files_sent {
        "this service puts sent mail into Sent by itself"
    } else {
        "after a lost answer only the person can say whether it was sent"
    });
    subjects.push(("lost answer", d.subject));

    let arrived = |t: &Trial, s: &str| Ok(t.copies(s)?.iter().any(|c| c.is_in("INBOX")));
    let first = subjects[0].1.clone();
    let ok = t.soon(|t| arrived(t, &first)).await?;
    t.say(ok, "the first message arrived");
    let Some(inbox) = t.copies(&first)?.into_iter().find(|c| c.is_in("INBOX")) else {
        return Err("nothing more can be checked without it".into());
    };
    if !files_sent {
        let ok = t.soon(|t| arrived(t, &subjects[4].1)).await?;
        t.say(ok, "lost answer: it arrived, so the person can tell InWatch that it was sent");
        t.say(st.mark_sent(id)?, "and does so");
    }
    let h = mail.header(&inbox.remote, Priority::Urgent).await?;
    let o = Original {
        from: h.from,
        reply_to: h.reply_to,
        to: h.to,
        subject: h.subject,
        message_id: h.message_id,
        references: h.references,
        thread: Some(h.thread),
    };
    let mut d = reply(&o, Reply::Sender, &st.senders(account)?);
    d.text = "InWatch sent this reply to its own account.".into();
    let id = t.press(&d, None, now)?;
    t.sent(id, "reply").await?;
    subjects.push(("reply", d.subject.clone()));

    for (what, s) in &subjects {
        let ok = t.soon(|t| Ok(arrived(t, s)? && t.copies(s)?.iter().any(|c| c.is_in("SENT")))).await?;
        t.say(ok, &format!("{what}: in the inbox and in Sent"));
    }
    tokio::time::sleep(t.patience.late).await;
    for (what, s) in &subjects {
        let l = t.copies(s)?;
        let n = |label| l.iter().filter(|c| c.is_in(label)).count();
        let (inbox, sent, all) = (n("INBOX"), n("SENT"), l.len());
        t.say((inbox, sent, all) == (1, 1, 2), &format!("{what}: once in each ({inbox}, {sent}, {all} in all)"));
    }
    let late = t.copies(&undone.subject)?.len();
    t.say(late == 0, "the message taken back was never sent");
    let l = t.copies(&d.subject)?;
    t.say(!l.is_empty() && l.iter().all(|c| c.thread == inbox.thread), "the reply is in the same conversation");
    for (n, file) in [(1, &small), (2, &large)] {
        let Some(m) = t.copies(&subjects[n].1)?.into_iter().find(|c| c.is_in("INBOX")) else { continue };
        t.soon(|t| Ok(!t.st.attachments(m.id)?.is_empty())).await?;
        let mut same = false;
        if let Some(a) = st.attachments(m.id)?.first() {
            sync.download_attachment(a.id).await?;
            same = a.name == file.name && st.attachment_data(a.id)?.is_some_and(|d| d == file.data);
        }
        t.say(same, &format!("{}: the file came back the same", subjects[n].0));
    }

    // One of them, moved and marked. The server is asked each time, not only the copy.
    let labels = async |t: &Trial<'_>| -> std::result::Result<Vec<String>, Failed> {
        let c = t.copies(&first)?.into_iter().find(|c| c.id == inbox.id).ok_or("the message is gone from the copy")?;
        let mut l = mail.header(&c.remote, Priority::Urgent).await?.labels;
        l.sort();
        Ok(l)
    };
    let before = labels(&t).await?;
    let read: (&[&str], &[&str]) = if before.iter().any(|l| l == UNREAD) { (&[], &[UNREAD]) } else { (&[UNREAD], &[]) };
    let steps: [(&str, &[&str], &[&str]); 5] = [
        ("flag", &["STARRED"], &[]),
        ("mark as read or unread", read.0, read.1),
        ("a category", &["category:InWatchTest"], &[]),
        ("archive", &["ARCHIVE"], &["INBOX"]),
        ("delete", &["TRASH"], &["INBOX"]),
    ];
    for (what, add, remove) in steps {
        let done = st.change(&[inbox.id], add, remove)?;
        let took = !done.is_empty() && t.accepted().await?;
        let l = labels(&t).await?;
        let ok = took && add.iter().all(|x| l.iter().any(|l| l == x)) && !remove.iter().any(|x| l.iter().any(|l| l == x));
        if what == "a category" && !ok {
            t.note("this service does not keep categories");
        } else {
            t.say(ok, what);
        }
        st.undo(&done)?;
        let ok = t.accepted().await? && labels(&t).await? == before;
        t.say(ok, &format!("{what}, undone"));
    }

    // Everything goes to the trash at the end.
    let mut all = vec![];
    for (_, s) in &subjects {
        all.extend(t.copies(s)?.into_iter().map(|c| c.id));
    }
    st.change(&all, &["TRASH"], &["INBOX", "SENT"])?;
    let ok = t.accepted().await?
        && t.soon(|t| {
            for (_, s) in &subjects {
                if t.copies(s)?.iter().any(|c| !c.is_in("TRASH")) {
                    return Ok(false);
                }
            }
            Ok(true)
        })
        .await?;
    t.say(ok, &format!("all {} test messages are in the trash", all.len()));

    // The outbox tidies up later. Here it ends now, so nothing may stay behind.
    drop(outbox);
    let (sender, saved) = (mail.sender(), saved.lock().clone());
    let mut tidy = true;
    for id in &saved {
        tidy &= sender.clear_drafts(id).await.is_ok() && sender.find_drafts(id).await.is_ok_and(|l| l.is_empty());
    }
    t.say(tidy, "no drafts are left");

    let has: Vec<&str> = {
        let s = mail.shared.slot(Lane::Check).await?;
        EXTENSIONS.into_iter().filter(|e| s.conn.can(e)).collect()
    };
    t.note(&format!("the server offers {}", if has.is_empty() { "no extensions".into() } else { has.join(" ") }));
    let few = mail.shared.memory.lock().few;
    t.note(&format!("connections: {}", ["as many as InWatch wanted", "at most four", "at most two", "only one"][few.min(3)]));
    let s = st.status(account)?;
    t.note(&format!(
        "problem with receiving: {}, last error: {}",
        s.problem.unwrap_or("none".into()),
        s.last_error.map_or("none".into(), |e| e.0)
    ));
    Ok(t.fine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::Settings;

    #[tokio::test]
    async fn only_the_tests_own_messages_get_through() {
        let me = "me@example.com";
        let mail = Imap::new(Settings { address: me.into(), ..Settings::default() }, String::new());
        let g = Guard::new(mail.sender(), &mail, me, "InWatch test 1 ");
        let raw = |from: &str, to: &str, subject: &str| {
            format!("From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <a@example.com>\r\n\r\nHello\r\n").into_bytes()
        };
        for (from, to, subject) in [
            (me, "other@example.com", "InWatch test 1 a"),
            (me, "me@example.com, other@example.com", "InWatch test 1 a"),
            ("other@example.com", me, "InWatch test 1 a"),
            (me, me, "Lunch"),
            (me, me, "InWatch test 2 a"),
        ] {
            assert_eq!(g.save_draft(&raw(from, to, subject), None).await, Err(refused()), "{to} {subject}");
        }
        for id in ["5.1.someone@example.com", "5.1.a@example.com"] {
            assert_eq!(g.send_draft(id).await, Err(refused()));
            assert_eq!(g.delete_draft(id).await, Err(refused()));
        }
        // This one is allowed, and then there is no server.
        let r = g.save_draft(&raw(me, me, "InWatch test 1 a"), None).await;
        assert!(r.is_err() && r != Err(refused()), "{r:?}");
        assert!(g.saved("<a@example.com>").is_ok());
    }
}
