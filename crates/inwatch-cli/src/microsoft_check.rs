//! Checks a real Microsoft 365 account. `run` never sends or changes anything. `send` writes six messages
//! from the account to itself, and moves and flags one of those. It touches no other message.
//! It keeps its own database, so it never touches the one a trial is using. It prints no addresses.
use crate::{
    keychain,
    mac::{Res, check, open_with, secret, show},
    send_check::{Check, Lossy, bare},
};
use inwatch_core::{
    auth::{App, SignIn, Tokens},
    calendar::{self, check::ReadOnly, sync::CalendarEngine},
    changes::{self, Changer},
    compose::{File, Original, Reply, reply},
    microsoft::{Outlook, OutlookChanger, OutlookSender},
    outbox::{self, Outbox, TakenBack},
    provider::{ChangeProvider, MailProvider, Priority, UNREAD},
    store::{Store, now_ms},
    sync::{Config, Engine},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// With a key of its own, because the other one may belong to a copy that this one cannot read from.
fn open() -> Res<Arc<Store>> {
    open_with("microsoft-check-2.db", "microsoft-check-key")
}

fn tokens(app: App, address: &str, refresh: String) -> Tokens {
    let name = format!("microsoft:{address}");
    // Microsoft hands out a new lasting sign-in each time, and the old one ends after 90 days.
    let keep = move |new: &str| {
        if let Err(e) = keychain::save(&name, new.as_bytes()) {
            eprintln!("The renewed sign-in could not be saved: {e}");
        }
    };
    Tokens::new(app, refresh, Duration::from_secs(30)).keeping(keep)
}
fn outlook(app: App, address: &str, refresh: String) -> Outlook {
    Outlook::new(tokens(app, address, refresh))
}

/// The accounts that signed in for this check, for other checks.
pub fn addresses() -> Res<Vec<String>> {
    Ok(open()?.accounts()?.into_iter().filter(|a| a.1 == "microsoft").map(|a| a.2).collect())
}
pub fn saved_tokens(address: &str) -> Res<Tokens> {
    let app = App::microsoft(&String::from_utf8(secret("microsoft-app")?)?);
    Ok(tokens(app, address, String::from_utf8(secret(&format!("microsoft:{address}"))?)?))
}
pub fn saved(address: &str) -> Res<Outlook> {
    Ok(Outlook::new(saved_tokens(address)?))
}

pub async fn login(client_id: Option<&str>) -> Res<()> {
    let app = App::microsoft(client_id.ok_or("give the client ID of the Microsoft registration: login-microsoft <client ID>")?);
    // Before the person signs in, make sure that the result can be saved.
    let st = open()?;
    keychain::save("microsoft-app", app.client_id.as_bytes())?;
    let flow = SignIn::microsoft(app.clone()).await?;
    println!("Opening Microsoft sign-in in your browser. InWatch asks for everything the app will need, but this check only reads.");
    println!("If Microsoft says that an administrator has to approve InWatch, this link is for them:\n{}", app.microsoft_approval_link());
    std::process::Command::new("open").arg(&flow.url).status()?;
    let refresh = flow.finish(Duration::from_secs(600)).await?;
    let address = outlook(app.clone(), "new", refresh.clone()).graph().address().await?;
    keychain::save(&format!("microsoft:{address}"), refresh.as_bytes())?;
    let id = st.add_account("microsoft", &address)?;
    println!("Signed in. This is account {id} of the Microsoft check.");
    Ok(())
}

/// Downloads every header and the newest messages, then compares the copy with Microsoft.
pub async fn run() -> Res<()> {
    let st = open()?;
    let accounts = st.accounts()?;
    if accounts.is_empty() {
        return Err("no Microsoft account yet. Run login-microsoft first.".into());
    }
    let app = App::microsoft(&String::from_utf8(secret("microsoft-app")?)?);
    for (id, _, address) in accounts {
        let refresh = String::from_utf8(secret(&format!("microsoft:{address}"))?)?;
        let sync = Engine::start(st.clone(), id, outlook(app.clone(), &address, refresh), Config::default());
        let begin = Instant::now();
        let mut shown = Instant::now();
        while !(st.status(id)?.complete() && st.last_scan(id)?.is_some()) {
            tokio::select! {
                r = tokio::signal::ctrl_c() => return Ok(r?),
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            if shown.elapsed() > Duration::from_secs(30) {
                shown = Instant::now();
                show(&st, id)?;
                if let Some(why) = sync.provider().graph().last_refusal() {
                    println!("  last refusal by Microsoft: {}", why.replace(&address, "(address)"));
                }
            }
        }
        println!("Every header arrived after {} s.", begin.elapsed().as_secs());
        show(&st, id)?;
        check(&st, id, sync.provider()).await?;
        proposals(&st, id, &address).await?;
    }
    Ok(())
}

/// Counts the messages that propose another time for a meeting, and what came of them by the calendar,
/// which is only read. Prints numbers and nothing else.
async fn proposals(st: &Arc<Store>, id: i64, address: &str) -> Res<()> {
    let calendar = match crate::calendar_check::microsoft(address) {
        Ok(c) => Some(CalendarEngine::start(st.clone(), id, ReadOnly(c), calendar::sync::Config::default())),
        Err(_) => None, // Nobody signed in for the calendar check.
    };
    let begin = Instant::now();
    while calendar.is_some() && st.calendar_status(id)?.incomplete && begin.elapsed() < Duration::from_secs(120) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let named: Vec<i64> = st.with_reader(|db| {
        let q = "SELECT id FROM message WHERE account = ? AND subject LIKE 'New Time Proposed:%'";
        db.prepare(q)?.query_map([id], |r| r.get(0))?.collect()
    })?;
    let known: Vec<i64> = st.with_reader(|db| {
        let q = "SELECT p.message FROM proposal p JOIN message m ON m.id = p.message WHERE m.account = ? ORDER BY m.date DESC";
        db.prepare(q)?.query_map([id], |r| r.get(0))?.collect()
    })?;
    println!(
        "{} messages named as proposals, {} of them read, {} read in all.",
        named.len(),
        named.iter().filter(|m| known.contains(m)).count(),
        known.len()
    );
    for m in known {
        let nameless: bool = st.with_reader(|db| db.query_row("SELECT uid = '' FROM proposal WHERE message = ?", [m], |r| r.get(0)))?;
        if let Some(s) = st.proposal(m)? {
            println!(
                "  made here {}, original time known {}, meeting named {}, on the calendar {}, {:?}",
                s.own,
                s.original.is_some(),
                !nameless,
                s.now.is_some(),
                s.outcome
            );
        }
    }
    Ok(())
}

/// Finds out which forms of a list request Microsoft accepts. Prints counts, field names and Microsoft's
/// reasons, never anything from a message.
pub async fn probe() -> Res<()> {
    let st = open()?;
    let app = App::microsoft(&String::from_utf8(secret("microsoft-app")?)?);
    const SELECT: &str = "$select=parentFolderId,conversationId,receivedDateTime,from,sender,toRecipients,ccRecipients,replyTo,subject,bodyPreview,internetMessageId,isRead,flag,categories,inferenceClassification";
    const BOTH: &str = "$expand=singleValueExtendedProperties($filter=id%20eq%20'String%200x1039'%20or%20id%20eq%20'Integer%200x0E08')";
    const ONE: &str = "$expand=singleValueExtendedProperties($filter=id%20eq%20'Integer%200x0E08')";
    const ORDER: &str = "$orderby=receivedDateTime%20desc";
    let headers = "$select=id,internetMessageHeaders";
    let (delta, list) = ("me/mailFolders/inbox/messages/delta", "me/mailFolders/inbox/messages");
    let tries: Vec<(&str, String, u32)> = vec![
        ("changes, plain", delta.into(), 50),
        ("changes, only IDs", format!("{delta}?$select=id"), 500),
        ("changes, fields", format!("{delta}?{SELECT}"), 50),
        ("changes, fields, pages of 500", format!("{delta}?{SELECT}"), 500),
        ("changes, order", format!("{delta}?{ORDER}"), 50),
        ("changes, fields and order", format!("{delta}?{SELECT}&{ORDER}"), 500),
        ("changes, two properties", format!("{delta}?{BOTH}"), 50),
        ("changes, one property", format!("{delta}?{ONE}"), 50),
        ("changes, fields and properties", format!("{delta}?{SELECT}&{BOTH}"), 50),
        ("changes, properties and order", format!("{delta}?{BOTH}&{ORDER}"), 50),
        ("changes, everything", format!("{delta}?{SELECT}&{BOTH}&{ORDER}"), 50),
        ("changes, everything, pages of 500", format!("{delta}?{SELECT}&{BOTH}&{ORDER}"), 500),
        ("changes, internet headers", format!("{delta}?{headers}"), 50),
        ("list, fields and properties", format!("{list}?{SELECT}&{BOTH}&{ORDER}&$top=50"), 50),
        ("list, fields and properties, 500", format!("{list}?{SELECT}&{BOTH}&{ORDER}&$top=500"), 500),
        ("list, internet headers", format!("{list}?{headers}&$top=50"), 50),
        ("folders, changes", "me/mailFolders/delta?$select=displayName,parentFolderId,totalItemCount,unreadItemCount".into(), 500),
        ("folders, changes, plain", "me/mailFolders/delta".into(), 50),
        ("categories", "me/outlook/masterCategories".into(), 50),
    ];
    for (account, _, me) in st.accounts()? {
        println!("account {account} of the Microsoft check");
        let refresh = String::from_utf8(secret(&format!("microsoft:{me}"))?)?;
        let o = outlook(app.clone(), &me, refresh);
        let g = o.graph();
        for (what, path, size) in &tries {
            let begin = Instant::now();
            let r = g.get(path, Priority::Urgent).prefer(&format!("odata.maxpagesize={size}")).json().await;
            let ms = begin.elapsed().as_millis();
            match r {
                Ok(v) => {
                    let items = v["value"].as_array().cloned().unwrap_or_default();
                    let has = |k: &str| items.iter().filter(|i| !i[k].is_null()).count();
                    let next = if v["@odata.nextLink"].is_string() { "more" } else { "end" };
                    println!(
                        "  ok     {what}: {} items, {next}, {ms} ms. With properties {}, with internet headers {}, with subject {}",
                        items.len(),
                        has("singleValueExtendedProperties"),
                        has("internetMessageHeaders"),
                        has("subject")
                    );
                }
                Err(e) => {
                    let why = g.last_refusal().unwrap_or_default().replace(&me, "(address)");
                    println!("  no     {what}: {e}, {ms} ms. {why}");
                }
            }
        }
    }
    Ok(())
}

/// Sends the test messages and checks what became of them. Run the reading check first.
pub async fn send() -> Res<()> {
    let st = open()?;
    let app = App::microsoft(&String::from_utf8(secret("microsoft-app")?)?);
    let mut failed = false;
    for (account, _, me) in st.accounts()? {
        if !st.status(account)?.complete() {
            return Err("the copy is not complete yet. Run check-microsoft first.".into());
        }
        println!("account {account} of the Microsoft check");
        let refresh = String::from_utf8(secret(&format!("microsoft:{me}"))?)?;
        let t = || tokens(app.clone(), &me, refresh.clone());
        let reader = Outlook::new(t());
        if !reader.graph().address().await?.eq_ignore_ascii_case(&me) {
            return Err("the sign-in belongs to another account".into());
        }
        let parts = (reader.sender(t()), reader.changer(t()), reader.changer(t()));
        let tag = format!("{:06x}", now_ms() / 1000 % 0x100_0000);
        let mut c = Check { st: st.clone(), account, me: me.clone(), tag, failed: false };
        exercise(&mut c, reader, parts, Config::default()).await?;
        failed |= c.failed;
    }
    if failed { Err("something did not go as expected".into()) } else { Ok(()) }
}

/// A test message as it arrived in the local copy.
struct Found {
    id: i64,
    remote: String,
    message_id: String,
    thread: String,
    labels: Vec<String>,
}
impl Found {
    fn is_in(&self, label: &str) -> bool {
        self.labels.iter().any(|l| l == label)
    }
}

/// The copies of one test message. Finds messages only by a complete subject of this very run.
fn copies(c: &Check, subject: &str) -> Res<Vec<Found>> {
    if !subject.contains(&format!("InWatch test {} ", c.tag)) {
        return Err("that is not a test message".into());
    }
    let mut l = c.st.with_reader(|db| {
        db.prepare(
            "SELECT id, remote_id, coalesce(message_id, ''), coalesce(thread, ''), unread FROM message
             WHERE account = ? AND subject = ? AND stage > 0 ORDER BY id",
        )?
        .query_map((c.account, subject), |r| {
            let labels = if r.get(4)? { vec![UNREAD.to_string()] } else { vec![] };
            Ok(Found { id: r.get(0)?, remote: r.get(1)?, message_id: r.get(2)?, thread: r.get(3)?, labels })
        })?
        .collect::<Result<Vec<_>, _>>()
    })?;
    for f in &mut l {
        f.labels.extend(c.st.with_reader(|db| {
            db.prepare("SELECT l.remote_id FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?")?
                .query_map([f.id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        })?);
    }
    Ok(l)
}

/// Waits for something to become true. Returns whether it did.
async fn soon(what: impl Fn() -> Res<bool>) -> Res<bool> {
    let begin = Instant::now();
    while !what()? {
        if begin.elapsed() > Duration::from_secs(120) {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(true)
}

type Parts = (OutlookSender, OutlookChanger, OutlookChanger);
async fn exercise(c: &mut Check, reader: Outlook, (sender, changer, direct): Parts, cfg: Config) -> Res<()> {
    let st: Arc<Store> = c.st.clone();
    let sync = Engine::start(st.clone(), c.account, reader, cfg);
    let (lose_next, lose_draft) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let lossy = Lossy { sender, lose_next: lose_next.clone(), lose_draft: lose_draft.clone() };
    let _outbox = Outbox::start(st.clone(), c.account, lossy, outbox::Config::default());
    let _changer = Changer::start(st.clone(), c.account, changer, changes::Config::default());
    let now = Duration::ZERO;
    let mut want: Vec<(&str, String, String)> = vec![]; // What it is, its permanent ID and its subject.

    // Taken back first, so that any late copy has the whole check to show up.
    let undone = c.draft("undo");
    let id = c.press(&undone, None, Duration::from_secs(10))?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let back = st.take_back(id)?;
    c.say(back == TakenBack::Done, "undo");

    let first = c.draft("plain text");
    let id = c.press(&first, None, now)?;
    want.push(("plain text", c.sent(id, "plain text").await?, first.subject.clone()));

    let file = |name: &str, content_id: Option<&str>, n: usize| File {
        name: name.into(),
        mime: if content_id.is_some() { "image/png" } else { "application/octet-stream" }.into(),
        content_id: content_id.map(Into::into),
        data: (0..n).map(|i| (i * 31 % 251) as u8).collect(),
    };
    let small = file("pr\u{fc}fung.bin", None, 300_000);
    let mut d = c.draft("attachment");
    d.html = Some("<p>InWatch sent this <b>test message</b> to its own account.</p>".into());
    let id = c.press(&d, Some(&small), now)?;
    want.push(("attachment", c.sent(id, "attachment").await?, d.subject.clone()));

    let large = file("large.bin", None, 4_000_000);
    let d = c.draft("large attachment");
    let id = c.press(&d, Some(&large), now)?;
    want.push(("large attachment", c.sent(id, "large attachment, uploaded in pieces").await?, d.subject.clone()));

    lose_next.store(true, Ordering::SeqCst);
    let d = c.draft("lost answer");
    let id = c.press(&d, None, now)?;
    want.push(("lost answer", c.sent(id, "answer to sending lost, found again").await?, d.subject.clone()));

    lose_draft.store(true, Ordering::SeqCst);
    let d = c.draft("lost draft");
    let id = c.press(&d, None, now)?;
    want.push(("lost draft", c.sent(id, "answer to saving the draft lost, sent once").await?, d.subject.clone()));

    // Every copy that came in, and the reply to the first.
    let arrived = |c: &Check, s: &str| Ok(copies(c, s)?.iter().any(|f| f.is_in("INBOX")) && copies(c, s)?.iter().any(|f| f.is_in("SENT")));
    let ok = soon(|| arrived(c, &first.subject)).await?;
    c.say(ok, "the first message arrived in the inbox and in Sent");
    let Some(inbox) = copies(c, &first.subject)?.into_iter().find(|f| f.is_in("INBOX")) else {
        return Err("nothing more can be checked without it".into());
    };
    let h = sync.provider().header(&inbox.remote, Priority::Urgent).await?;
    let o = Original {
        from: h.from,
        reply_to: h.reply_to,
        to: h.to,
        subject: h.subject,
        message_id: h.message_id,
        references: h.references,
        thread: Some(h.thread),
    };
    let mut d = reply(&o, Reply::Sender, &st.senders(c.account)?);
    d.text = "InWatch sent this reply to its own account.".into();
    let id = c.press(&d, None, now)?;
    want.push(("reply", c.sent(id, "reply").await?, d.subject.clone()));

    for (what, id, subject) in &want {
        let ok = soon(|| arrived(c, subject)).await?;
        c.say(ok, &format!("{what}: arrived"));
        let l = copies(c, subject)?;
        if let Some(sent) = l.iter().find(|f| f.is_in("SENT")) {
            println!("         Microsoft kept our Message-ID: {}", bare(&sent.message_id) == bare(id));
        }
    }
    // Anything sent twice has had time to arrive.
    tokio::time::sleep(Duration::from_secs(30)).await;
    for (what, _, subject) in &want {
        let l = copies(c, subject)?;
        let n = |label| l.iter().filter(|f| f.is_in(label)).count();
        let (inbox, sent, all) = (n("INBOX"), n("SENT"), l.len());
        c.say((inbox, sent, all) == (1, 1, 2), &format!("{what}: once in the inbox and once in Sent ({inbox}, {sent}, {all} in all)"));
    }
    let late = copies(c, &undone.subject)?.len();
    c.say(late == 0, "the message taken back was never sent");
    let answer = copies(c, &want[5].2)?;
    c.say(!answer.is_empty() && answer.iter().all(|f| f.thread == inbox.thread), "the reply is in the same conversation");
    for (n, file) in [(1, &small), (2, &large)] {
        let Some(m) = copies(c, &want[n].2)?.into_iter().find(|f| f.is_in("INBOX")) else { continue };
        soon(|| Ok(!st.attachments(m.id)?.is_empty())).await?;
        let mut same = false;
        if let Some(a) = st.attachments(m.id)?.first() {
            sync.download_attachment(a.id).await?;
            same = a.name == file.name && st.attachment_data(a.id)?.is_some_and(|d| d == file.data);
        }
        c.say(same, &format!("{}: the file came back the same", want[n].0));
    }

    // One of our own messages, moved and marked. The server is asked each time, not only the copy.
    let (m, account) = (inbox, c.account);
    let before = sync.provider().header(&m.remote, Priority::Urgent).await?.labels;
    let steps: [(&str, &[&str], &[&str]); 4] = [
        ("flag", &["STARRED"], &[]),
        ("mark as read or unread", &[], &[UNREAD]),
        ("archive", &[], &["INBOX"]),
        ("delete", &["TRASH"], &[]),
    ];
    for (what, add, remove) in steps {
        let (add, remove) = if what.starts_with("mark") && !before.iter().any(|l| l == UNREAD) { (remove, add) } else { (add, remove) };
        let done = st.change(&[m.id], add, remove)?;
        let accepted = || Ok(st.waiting_changes(account)?.count == 0);
        let mut ok = !done.is_empty() && soon(accepted).await?;
        let l = sync.provider().header(&m.remote, Priority::Urgent).await?.labels;
        ok &= done.iter().filter(|d| d.label != "FOCUSED").all(|d| l.contains(&d.label) == d.on);
        c.say(ok, what);
        st.undo(&done)?;
        let mut ok = soon(accepted).await?;
        let (mut l, mut b) = (sync.provider().header(&m.remote, Priority::Urgent).await?.labels, before.clone());
        l.sort();
        b.sort();
        ok &= l == b;
        c.say(ok, &format!("{what}, undone"));
    }
    // After a lost answer, a message can be moved to the folder it is already in.
    for _ in 0..2 {
        let r = direct.change(std::slice::from_ref(&m.remote), &["INBOX".into()], &[]).await;
        c.say(r.is_ok(), &format!("move to the folder it is in: {r:?}"));
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    let l = copies(c, &first.subject)?;
    c.say(l.len() == 2 && l.iter().any(|f| f.id == m.id && f.is_in("INBOX")), "it is still there once");
    let s = st.status(c.account)?;
    println!("  sync problem: {}, last error: {}", s.problem.unwrap_or("none".into()), s.last_error.map_or("none".into(), |e| e.0));
    Ok(())
}

/// The check itself runs against the fake server first, so that a mistake in it cannot reach real mail.
#[cfg(test)]
#[tokio::test(flavor = "multi_thread")]
async fn the_check_works_on_the_fake_server() {
    use inwatch_core::{graph::Graph, store::Key};
    let s = fake_gmail::start_graph(10).await;
    {
        let mut m = s.lock();
        (m.may_send, m.may_change, m.faults.deliver_to_self) = (true, true, true);
    }
    let app = App { auth_url: format!("{}/auth", s.url), token_url: format!("{}/token", s.url), ..App::microsoft("id") };
    let t = || Tokens::new(app.clone(), "refresh-3".into(), Duration::from_secs(5));
    let reader = Outlook::with(Graph::at(&s.url, t(), Duration::from_secs(5), 1_000_000));
    let dir = std::env::temp_dir().join(format!("inwatch-microsoft-check-{}", now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let st = Arc::new(Store::open(&dir.join("a.db"), &Key([1; 32])).unwrap());
    let me = reader.graph().address().await.unwrap();
    let account = st.add_account("microsoft", &me).unwrap();
    let mut c = Check { st, account, me, tag: "fake".into(), failed: false };
    assert!(copies(&c, "Someone's own message").is_err());
    let parts = (reader.sender(t()), reader.changer(t()), reader.changer(t()));
    let r = exercise(&mut c, reader, parts, Config { poll: Duration::from_millis(200), ..Config::default() }).await;
    let _ = std::fs::remove_dir_all(&dir);
    r.unwrap();
    assert!(!c.failed);
    assert_eq!(s.lock().sent.len(), 6);
}
