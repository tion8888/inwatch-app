//! Checks sending against real Gmail. Each account writes only to itself, about five messages.
//! It keeps its own database, so it never touches the one a trial is using. It prints no addresses.
use crate::mac::{Res, app, open_at, secret};
use inwatch_core::{
    auth::{SignIn, Tokens},
    compose::{Address, Draft, File, Original, Reply, reply},
    google::{Gmail, GmailSender, SCOPE_READ_ONLY, SCOPE_SEND},
    outbox::{Config, Outbox, State, TakenBack},
    provider::{Change, Error, Header, Identity, MailProvider, Priority, Result, SendProvider},
    store::{Store, now_ms},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const DB: &str = "send-check.db";
const DEADLINE: Duration = Duration::from_secs(30);

pub async fn login() -> Res<()> {
    let app = app(None)?;
    let flow = SignIn::start(app.clone(), &[SCOPE_READ_ONLY, SCOPE_SEND]).await?;
    println!("Opening Google sign-in in your browser. InWatch asks to read mail and to send it.");
    std::process::Command::new("open").arg(&flow.url).status()?;
    let refresh = flow.finish(Duration::from_secs(600)).await?;
    let g = Gmail::new(Tokens::new(app.clone(), refresh.clone(), DEADLINE));
    let address = g.address().await?;
    if secret(&format!("google:{address}")).is_err() {
        return Err("that account is not one of the accounts in the trial, so nothing was saved".into());
    }
    g.sender(Tokens::new(app, refresh.clone(), DEADLINE)).identities().await?;
    crate::keychain::save(&format!("google-send:{address}"), refresh.as_bytes())?;
    let id = open_at(DB)?.add_account("google", &address)?;
    println!("Signed in for the sending check. This is account {id} of the check.");
    Ok(())
}

/// Passes everything on to the service, but can lose an answer, as a dropped connection would.
pub struct Lossy<S> {
    pub sender: S,
    /// Loses the next answer to a send.
    pub lose_next: Arc<AtomicBool>,
    /// Loses the next answer to saving a draft.
    pub lose_draft: Arc<AtomicBool>,
}
impl<S: SendProvider> SendProvider for Lossy<S> {
    async fn identities(&self) -> Result<Vec<Identity>> {
        self.sender.identities().await
    }
    async fn save_draft(&self, raw: &[u8], thread: Option<&str>) -> Result<String> {
        let r = self.sender.save_draft(raw, thread).await;
        if r.is_ok() && self.lose_draft.swap(false, Ordering::SeqCst) {
            return Err(Error::NoAnswer);
        }
        r
    }
    async fn send_draft(&self, draft: &str) -> Result<String> {
        let r = self.sender.send_draft(draft).await;
        if r.is_ok() && self.lose_next.swap(false, Ordering::SeqCst) {
            return Err(Error::NoAnswer);
        }
        r
    }
    async fn draft_exists(&self, draft: &str) -> Result<bool> {
        self.sender.draft_exists(draft).await
    }
    async fn delete_draft(&self, draft: &str) -> Result<()> {
        self.sender.delete_draft(draft).await
    }
    async fn find_drafts(&self, message_id: &str) -> Result<Vec<String>> {
        self.sender.find_drafts(message_id).await
    }
    async fn clear_drafts(&self, message_id: &str) -> Result<()> {
        self.sender.clear_drafts(message_id).await
    }
    async fn find_sent(&self, message_id: &str, draft: Option<&str>) -> Result<Option<String>> {
        self.sender.find_sent(message_id, draft).await
    }
    async fn is_sent(&self, id: &str) -> Result<bool> {
        self.sender.is_sent(id).await
    }
}

/// The trial shares Google's limit with this check, so ask again when told to slow down.
async fn patient<T, F: Future<Output = Result<T>>>(mut f: impl FnMut() -> F) -> Result<T> {
    let begin = Instant::now();
    loop {
        match f().await {
            Err(Error::RateLimited | Error::NoAnswer | Error::Offline(_) | Error::Server(_)) if begin.elapsed().as_secs() < 180 => {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            r => return r,
        }
    }
}

pub struct Check {
    pub st: Arc<Store>,
    pub account: i64,
    pub me: String,
    pub tag: String,
    pub failed: bool,
}
impl Check {
    pub fn say(&mut self, ok: bool, what: &str) {
        self.failed |= !ok;
        println!("  {} {what}", if ok { "ok    " } else { "FAILED" });
    }
    pub fn draft(&self, what: &str) -> Draft {
        Draft {
            from: Address::new("", &self.me),
            to: vec![Address::new("", &self.me)],
            subject: format!("InWatch test {} · {what} ✓", self.tag),
            text: format!("InWatch sent this test message to its own account.\n\nPart checked: {what}.\nAccents: é ü ñ 日本語\n"),
            ..Draft::default()
        }
    }
    /// The only place that sends. It refuses every recipient but the account itself.
    pub fn press(&self, d: &Draft, file: Option<&File>, after: Duration) -> Res<i64> {
        if d.recipients().count() != 1 || !d.recipients().all(|r| r.address.eq_ignore_ascii_case(&self.me)) {
            return Err("a test message was not addressed to the account itself, so it was not sent".into());
        }
        let id = self.st.new_draft(self.account, d)?;
        if let Some(f) = file {
            self.st.add_file(id, f)?;
        }
        self.st.send(id, now_ms() + after.as_millis() as i64)?;
        Ok(id)
    }
    /// Waits until the message is seen in Sent. Returns its permanent ID.
    pub async fn sent(&mut self, id: i64, what: &str) -> Res<String> {
        let begin = Instant::now();
        loop {
            let o = self.st.outgoing(id)?.ok_or("the record of a message disappeared")?;
            let over = matches!(o.state, State::Failed | State::Uncertain) || begin.elapsed() > Duration::from_secs(300);
            if o.state == State::Confirmed || over {
                let why = o.notice.map_or(String::new(), |n| format!(". {}", n.reason));
                self.say(!over, &format!("{what}: {:?} after {:.1} s{why}", o.state, begin.elapsed().as_secs_f64()));
                return Ok(o.message_id.unwrap_or_default());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Gmail replaces the ID, so this mostly goes by the subject, which is unique.
fn is(h: &Header, id: &str, subject: &str) -> bool {
    bare(&h.message_id) == bare(id) || h.subject == subject
}
pub fn bare(id: &str) -> &str {
    id.trim().trim_start_matches('<').trim_end_matches('>')
}

/// `only_lost` sends just one message from each account: the one whose answer is lost.
pub async fn run(only_lost: bool) -> Res<()> {
    let st = open_at(DB)?;
    let mut failed = false;
    for (account, _, me) in st.accounts()? {
        println!("account {account} of the check");
        let refresh = String::from_utf8(secret(&format!("google-send:{me}"))?)?;
        let tag = format!("{:06x}", now_ms() / 1000 % 0x100_0000);
        let mut c = Check { st: st.clone(), account, me, tag, failed: false };
        let tokens = || -> Res<Tokens> { Ok(Tokens::new(app(None)?, refresh.clone(), DEADLINE)) };
        let g = Gmail::new(tokens()?);
        let sender = g.sender(tokens()?);
        if only_lost {
            lost(&mut c, &g, [sender, g.sender(tokens()?)]).await?
        } else {
            one(&mut c, &g, [sender, g.sender(tokens()?)]).await?
        }
        failed |= c.failed;
    }
    if failed { Err("something did not go as expected".into()) } else { Ok(()) }
}

/// The connection drops after Gmail took the message. InWatch has to find it again and never send a second one.
async fn lost(c: &mut Check, g: &Gmail, [sender, look]: [GmailSender; 2]) -> Res<()> {
    let before = patient(|| g.position()).await?;
    let lossy = Lossy { sender, lose_next: Arc::new(AtomicBool::new(true)), lose_draft: Arc::default() };
    let _outbox = Outbox::start(c.st.clone(), c.account, lossy, Config::default());
    let d = c.draft("lost answer");
    let id = c.press(&d, None, Duration::ZERO)?;
    let id = c.sent(id, "answer lost, found again").await?;
    tokio::time::sleep(Duration::from_secs(30)).await;
    let all = added(g, &before).await?;
    let copies: Vec<_> = all.iter().filter(|(_, h)| h.subject == d.subject).collect();
    c.say(copies.len() == 1, &format!("exactly one copy ({})", copies.len()));
    let found = patient(|| look.find_sent(&id, None)).await?;
    c.say(found.is_some() && found.as_ref() == copies.first().map(|(r, _)| r), "InWatch recognizes it in Sent");
    Ok(())
}

async fn one(c: &mut Check, g: &Gmail, [sender, look]: [GmailSender; 2]) -> Res<()> {
    if !g.address().await?.eq_ignore_ascii_case(&c.me) {
        return Err("the sign-in belongs to another account".into());
    }
    let before = patient(|| g.position()).await?;
    let mine = patient(|| sender.identities()).await?;
    let lose_next = Arc::new(AtomicBool::new(false));
    let lossy = Lossy { sender, lose_next: lose_next.clone(), lose_draft: Arc::default() };
    let _outbox = Outbox::start(c.st.clone(), c.account, lossy, Config::default());
    let now = Duration::ZERO;
    let mut want: Vec<(String, String)> = vec![]; // Permanent ID and subject.

    // Taken back first, so that any late copy has the whole check to show up.
    let undone = c.draft("undo");
    let id = c.press(&undone, None, Duration::from_secs(10))?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let back = c.st.take_back(id)?;
    c.say(back == TakenBack::Done, "undo");

    let first = c.draft("plain text");
    let id = c.press(&first, None, now)?;
    let first_id = c.sent(id, "plain text").await?;
    want.push((first_id.clone(), first.subject.clone()));

    let file = File {
        name: "prüfung.bin".into(),
        mime: "application/octet-stream".into(),
        content_id: None,
        data: (0..=255).cycle().take(300_000).collect(),
    };
    let mut d = c.draft("attachment");
    d.html = Some("<p>InWatch sent this <b>test message</b> to its own account.</p>".into());
    let id = c.press(&d, Some(&file), now)?;
    want.push((c.sent(id, "attachment").await?, d.subject.clone()));

    lose_next.store(true, Ordering::SeqCst);
    let d = c.draft("lost answer");
    let id = c.press(&d, None, now)?;
    want.push((c.sent(id, "answer lost, found again").await?, d.subject.clone()));

    let headers = added(g, &before).await?;
    if let Some((_, h)) = headers.iter().find(|(_, h)| is(h, &first_id, &first.subject)) {
        let o = Original {
            from: h.from.clone(),
            reply_to: h.reply_to.clone(),
            to: h.to.clone(),
            subject: h.subject.clone(),
            message_id: h.message_id.clone(),
            references: h.references.clone(),
            thread: Some(h.thread.clone()),
        };
        let mut d = reply(&o, Reply::Sender, &mine);
        d.text = "InWatch sent this reply to its own account.".into();
        let id = c.press(&d, None, now)?;
        want.push((c.sent(id, "reply").await?, d.subject.clone()));
    } else {
        c.say(false, "reply: the first message was not found");
    }

    let alias = mine.iter().find(|i| !i.address.eq_ignore_ascii_case(&c.me)).cloned();
    if let Some(a) = &alias {
        let mut d = c.draft("alias");
        d.from = Address::new(&a.name, &a.address);
        let id = c.press(&d, None, now)?;
        want.push((c.sent(id, "alias").await?, d.subject.clone()));
    } else {
        println!("  this account has no other address to send from");
    }

    // Anything sent twice has had time to arrive.
    tokio::time::sleep(Duration::from_secs(30)).await;
    let all = added(g, &before).await?;
    c.say(!all.iter().any(|(_, h)| h.subject == undone.subject), "the message taken back was never sent");
    for (id, subject) in &want {
        let copies: Vec<_> = all.iter().filter(|(_, h)| is(h, id, subject)).collect();
        c.say(copies.len() == 1, &format!("exactly one copy ({})", copies.len()));
        let Some((remote, h)) = copies.first() else { continue };
        c.say(patient(|| look.find_sent(id, None)).await?.as_ref() == Some(remote), "InWatch recognizes it in Sent");
        c.say(h.subject == *subject, "the subject came back the same");
        c.say(h.labels.iter().any(|l| l == "SENT"), "it is in Sent");
        println!("         also in the inbox: {}", h.labels.iter().any(|l| l == "INBOX"));
        if subject.contains("attachment") {
            let content = patient(|| g.content(remote, Priority::Urgent)).await?;
            let same = match content.attachments.first() {
                Some(a) if a.name == file.name => match (&a.data, &a.remote_id) {
                    (Some(data), _) => *data == file.data,
                    (None, Some(r)) => patient(|| g.attachment(remote, r, Priority::Urgent)).await? == file.data,
                    _ => false,
                },
                _ => false,
            };
            c.say(same, "the attachment came back the same");
        }
        if subject.contains("alias") {
            let from = alias.as_ref().map(|a| a.address.to_lowercase()).unwrap_or_default();
            c.say(h.from.to_lowercase().contains(&from), "it comes from the other address");
        }
    }
    let thread = |(id, s): &(String, String)| all.iter().find(|(_, h)| is(h, id, s)).map(|(_, h)| h.thread.clone());
    let answer = want.iter().find(|(_, s)| *s != first.subject && s.ends_with(&first.subject)).and_then(thread);
    c.say(answer.is_some() && answer == thread(&want[0]), "the reply is in the same conversation");
    Ok(())
}

/// Messages that appeared since a position, without drafts.
async fn added(g: &Gmail, since: &inwatch_core::provider::Position) -> Res<Vec<(String, Header)>> {
    let (mut at, mut ids) = (since.clone(), vec![]);
    loop {
        let c = patient(|| g.changes(&at)).await?;
        for i in c.items {
            if let Change::Added(id) = i
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        at = c.next;
        if !c.more {
            break;
        }
    }
    let mut out = vec![];
    for id in ids {
        match patient(|| g.header(&id, Priority::Urgent)).await {
            Ok(h) if !h.labels.iter().any(|l| l == "DRAFT") => out.push((id, h)),
            Ok(_) | Err(Error::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}

/// The check itself runs against the fake server first, so that a mistake in it cannot reach real mail.
#[cfg(test)]
#[tokio::test(flavor = "multi_thread")]
async fn the_check_works_on_the_fake_server() {
    let s = fake_gmail::start(10).await;
    s.lock().may_send = true;
    let app = inwatch_core::auth::App {
        client_id: "id".into(),
        client_secret: None,
        auth_url: format!("{}/auth", s.url),
        token_url: format!("{}/token", s.url),
    };
    let tokens = || Tokens::new(app.clone(), "refresh-2".into(), DEADLINE);
    let g = Gmail::at(&s.url, tokens(), DEADLINE, 1_000_000);
    let sender = g.sender(tokens());
    let me = g.address().await.unwrap();
    let dir = std::env::temp_dir().join(format!("inwatch-send-check-{}", now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let st = Arc::new(Store::open(&dir.join("a.db"), &inwatch_core::store::Key([1; 32])).unwrap());
    let account = st.add_account("google", &me).unwrap();
    let mut c = Check { st, account, me, tag: "fake".into(), failed: false };
    let mut other = c.draft("someone else");
    other.to[0].address = "someone@example.org".into();
    assert!(c.press(&other, None, Duration::ZERO).is_err());
    let r = one(&mut c, &g, [sender, g.sender(tokens())]).await;
    let _ = std::fs::remove_dir_all(&dir);
    r.unwrap();
    assert!(!c.failed);
}
