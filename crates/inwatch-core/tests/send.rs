//! Sending, tested against every failure in docs/reliability.md with fake servers.
mod common;
use common::*;
use fake_gmail::Server;
use inwatch_core::{
    compose::{Address, Draft, File, Reply},
    outbox::{Config, Outbox, SendError, State, TakenBack},
    store::{Store, now_ms},
    sync::{self, Engine},
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const ME: &str = "me@example.com";

fn sender_with(s: &Server, refresh: &str) -> Sender {
    mail(s).sender(&s.url, refresh)
}
fn quick() -> Config {
    Config {
        retry: Duration::from_millis(20),
        retry_most: Duration::from_millis(200),
        settle: Duration::from_millis(1500) * SLOW,
        check: Duration::from_millis(500),
        parallel: 4,
    }
}
fn outbox(s: &Server, st: &Arc<Store>, a: i64) -> Outbox<Sender> {
    Outbox::start(st.clone(), a, sender_with(s, "refresh-2"), quick())
}
async fn server(k: Kind) -> Server {
    let s = k.start(100).await;
    s.lock().may_send = true;
    s
}
fn draft(subject: &str) -> Draft {
    Draft {
        from: Address::new("Me", ME),
        to: vec![Address::new("Someone", "someone@example.com")],
        subject: subject.into(),
        text: format!("Text of {subject}"),
        ..Draft::default()
    }
}
fn file() -> File {
    File {
        name: "notes.bin".into(),
        mime: "application/octet-stream".into(),
        content_id: None,
        data: (0..=255).cycle().take(70_000).collect(),
    }
}
/// Sent mail then shows up in Sent by itself, as at some services. Without that, IMAP cannot tell what was sent.
fn files_sent(s: &Server) {
    if let Some(i) = &mut s.lock().imap {
        i.offers.files_sent = true;
    }
}
/// Writes a message with an attachment and presses Send.
fn send(st: &Store, a: i64, subject: &str, at: i64) -> i64 {
    let id = st.new_draft(a, &draft(subject)).unwrap();
    st.add_file(id, &file()).unwrap().unwrap();
    st.send(id, at).unwrap();
    id
}
fn state(st: &Store, id: i64) -> State {
    st.outgoing(id).unwrap().unwrap().state
}
fn copies(s: &Server) -> HashMap<String, usize> {
    let mut n = HashMap::new();
    for x in &s.lock().sent {
        *n.entry(x.message_id.clone()).or_default() += 1;
    }
    n
}
/// With IMAP, only the person can know what happened when an answer was lost. This is a person who does.
/// Returns how many messages they were asked about.
fn decide(s: &Server, st: &Store, a: i64, unwanted: &[i64]) -> usize {
    let c = copies(s);
    let mut asked = 0;
    for o in st.outbox(a, now_ms()).unwrap().into_iter().filter(|o| o.state == State::Uncertain) {
        let id = o.id;
        asked += 1;
        if c.contains_key(&o.message_id.unwrap()) {
            st.mark_sent(id).unwrap();
        } else if unwanted.contains(&id) {
            st.take_back(id).unwrap();
        } else {
            st.send_again(id).unwrap();
        }
    }
    asked
}
/// Every message that was sent is in Sent once, even where InWatch has to put it there.
async fn filed(s: &Server) {
    if s.lock().imap.is_none() {
        return;
    }
    let mut all: Vec<String> = copies(s).into_keys().collect();
    all.sort();
    until("everything in Sent once", SOON, || {
        let mut there = s.lock().filed();
        there.sort();
        there == all
    })
    .await;
}
fn intact(st: &Store, id: i64, subject: &str) {
    assert_eq!(st.outgoing(id).unwrap().unwrap().draft, draft(subject));
    let f: Vec<_> = st.files(id).unwrap().into_iter().map(|f| f.1).collect();
    assert_eq!(f, [file()]);
}

/// Not a test by itself: the program that the next test kills.
#[tokio::test(flavor = "multi_thread")]
async fn worker() {
    let Some((k, url, db)) = Kind::from_worker() else { return };
    let st = Arc::new(Store::open(&db, &inwatch_core::store::Key(KEY)).unwrap());
    let a = st.add_account("google", ME).unwrap();
    let _o = Outbox::start(st, a, k.reader(&url, 1_000_000_000).sender(&url, "refresh-2"), quick());
    std::future::pending::<()>().await;
}

/// Kills the sending program 1,000 times, spread over the moments right after each kind of request.
async fn send_1_killed_a_thousand_times(k: Kind) {
    let lane = |lane: u64| async move {
        let (s, d) = (server(k).await, k.dir(&format!("kill{lane}")));
        let st = d.store();
        let a = st.add_account("google", ME).unwrap();
        let mut seen: HashMap<State, u64> = HashMap::new();
        let mut ids = vec![];
        for n in 0..125 {
            for _ in 0..2 {
                let id = st.new_draft(a, &draft(&format!("{lane}-{}", ids.len()))).unwrap();
                st.send(id, now_ms()).unwrap();
                ids.push(id);
            }
            let kind = ["drafts.create", "drafts.send", "header", "drafts.create", "drafts.send"][n % 5];
            let before = s.lock().count(kind);
            let c = k.worker("worker", &s, &d);
            let t = Instant::now();
            while s.lock().count(kind) <= before && t.elapsed() < Duration::from_millis(1500) * SLOW {
                tokio::time::sleep(Duration::from_micros(200)).await;
            }
            tokio::time::sleep(Duration::from_micros((n as u64 * 7919 + lane * 131) % 6000)).await;
            drop(c);
            for m in st.outbox(a, now_ms()).unwrap() {
                *seen.entry(m.state).or_default() += 1;
            }
        }
        let _o = outbox(&s, &st, a);
        let mut asked = 0;
        until("every message", SOON * 3, || {
            if k == Kind::Imap {
                asked += decide(&s, &st, a, &[]);
            }
            st.outbox(a, now_ms()).unwrap().is_empty()
        })
        .await;
        assert!(asked <= ids.len() / 5, "asked about {asked}");
        let c = copies(&s);
        assert_eq!((c.len(), c.values().max()), (ids.len(), Some(&1)), "lost or sent twice");
        until("no drafts left behind", SOON, || s.lock().draft_ids().is_empty()).await;
        filed(&s).await;
        seen
    };
    let mut seen: HashMap<State, u64> = HashMap::new();
    let lanes: Vec<_> = (0..8).map(|n| tokio::spawn(lane(n))).collect();
    for l in lanes {
        for (k, v) in l.await.unwrap() {
            *seen.entry(k).or_default() += v;
        }
    }
    println!("states at the moment of a kill: {seen:?}");
    for k in [State::Queued, State::Submitting, State::Accepted] {
        assert!(seen.get(&k).is_some_and(|n| *n >= 10), "{k:?} was hardly ever interrupted: {seen:?}");
    }
}

async fn send_2_a_lost_answer_leads_to_exactly_one_copy(k: Kind) {
    let (s, d) = (server(k).await, k.dir("s2"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    s.lock().faults.lose_send_answers = 3;
    s.lock().faults.lose_send_requests = 3;
    let _o = outbox(&s, &st, a);
    let ids: Vec<_> = (0..8).map(|n| send(&st, a, &format!("m{n}"), now_ms())).collect();
    if k == Kind::Imap {
        // Nothing can tell whether these six were sent. They must not go out twice, and the person is asked.
        let count = |x| ids.iter().filter(|i| state(&st, **i) == x).count();
        until("an answer for each", SOON, || (count(State::Confirmed), count(State::Uncertain)) == (2, 6)).await;
        let c = copies(&s);
        assert_eq!((c.len(), c.values().max()), (5, Some(&1)));
        return;
    }
    until("an empty outbox", SOON, || st.outbox(a, now_ms()).unwrap().is_empty()).await;
    assert!(ids.iter().all(|i| state(&st, *i) == State::Confirmed));
    let c = copies(&s);
    assert_eq!((c.len(), c.values().max()), (8, Some(&1)));
    // The attachment arrived whole, and the local copy of it is gone.
    let raw = s.lock().sent[0].raw.clone();
    assert!(raw.contains("notes.bin") && raw.len() > 70_000 && st.files(ids[0]).unwrap().is_empty());
}

async fn send_3_the_person_decides_when_the_server_cannot_say(k: Kind) {
    let (s, d) = (server(k).await, k.dir("s3"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    {
        files_sent(&s);
        let mut m = s.lock();
        m.faults.lose_send_answers = 3;
        m.faults.hide_sent = true;
    }
    let _o = outbox(&s, &st, a);
    let ids: Vec<_> = (0..3).map(|n| send(&st, a, &format!("m{n}"), now_ms())).collect();
    until("a question for the person", SOON, || ids.iter().all(|i| state(&st, *i) == State::Uncertain)).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(s.lock().sent.len(), 3, "sent again without asking");
    let n = st.outgoing(ids[0]).unwrap().unwrap().notice.unwrap();
    assert!(n.reason.contains("cannot say") && n.next_step.contains("Send Again"));
    intact(&st, ids[0], "m0");
    // The person's choices, and the answer turning up by itself.
    assert!(st.mark_sent(ids[0]).unwrap());
    assert!(st.send_again(ids[1]).unwrap());
    until("the second copy the person asked for", SOON, || s.lock().sent.len() == 4).await;
    assert_eq!(state(&st, ids[2]), State::Uncertain);
    s.lock().faults.hide_sent = false;
    until("the rest", SOON, || st.outbox(a, now_ms()).unwrap().is_empty()).await;
    assert_eq!(s.lock().sent.len(), 4);
}

async fn send_4_nothing_waits_silently(k: Kind) {
    let (s, d) = (server(k).await, k.dir("s4"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    s.lock().faults.hang_sending = true;
    let _o = outbox(&s, &st, a);
    let at = now_ms();
    let id = send(&st, a, "stuck", at);
    until("an attempt", SOON, || s.lock().count("drafts.send") >= 2).await;
    let notice = |ms| st.outbox(a, at + ms).unwrap()[0].notice.clone();
    assert_eq!(notice(1000), None);
    let n = notice(59_000).expect("a notice within 60 seconds");
    assert!(n.reason.contains("did not answer in time") && n.next_step.contains("keeps trying"), "{n:?}");
    // A message for later is not late yet.
    let later = send(&st, a, "later", at + 3_600_000);
    assert_eq!(st.outgoing(later).unwrap().unwrap().notice, None);
    s.lock().faults.hang_sending = false;
    until("the message", SOON, || state(&st, id) == State::Confirmed).await;
    assert_eq!(s.lock().sent.len(), 1);
    // A refusal is shown at once, with the server's reason.
    s.lock().faults.refuse_recipient = Some("someone@".into());
    let id = send(&st, a, "refused", now_ms());
    until("the refusal", SOON, || state(&st, id) == State::Failed).await;
    assert!(st.outgoing(id).unwrap().unwrap().notice.unwrap().reason.contains("Invalid To header"));
}

/// Waits for a message that must not wait for sync. If it is late, says where the time went.
async fn sent_promptly(s: &Server, st: &Store, id: i64) {
    let (start, before) = (Instant::now(), s.lock().requests.clone());
    let mut steps = vec![];
    while !state(st, id).is_sent() {
        let o = st.outgoing(id).unwrap().unwrap();
        let step = format!("{:?} {:?}", o.state, o.notice);
        if steps.last().is_none_or(|(_, last)| *last != step) {
            steps.push((start.elapsed(), step));
        }
        if start.elapsed() > Duration::from_secs(5) {
            let mut n = s.lock().requests.clone();
            n.iter_mut().for_each(|(k, n)| *n -= before.get(k).copied().unwrap_or(0));
            panic!("not sent after 5 seconds: {steps:?}, requests meanwhile: {n:?}, {:?}", st.send_status(1));
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn send_5_sending_never_waits_for_sync(k: Kind) {
    // Every sync request hangs during a first sync of 300,000 messages.
    let (s, d) = (k.start(300_000).await, k.dir("s5"));
    s.lock().may_send = true;
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    let reader = mail(&s);
    let _e = Engine::start(st.clone(), a, reader, sync::Config { poll: Duration::from_millis(50), ..Default::default() });
    // Filling so large a mailbox takes a while when every test runs at once.
    until("some messages", SOON * 3, || st.status(a).unwrap().messages > 5000).await;
    s.lock().faults.hang_reading = true;
    let _o = outbox(&s, &st, a);
    let id = send(&st, a, "during a hang", now_ms() + 500);
    sent_promptly(&s, &st, id).await;

    // Sync downloads as fast as the service allows, and sending shares that allowance.
    let (s, d) = (k.start(300_000).await, k.dir("s5b"));
    s.lock().may_send = true;
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    let reader = k.reader(&s.url, k.quota());
    let sender = reader.sender(&s.url, "refresh-2");
    let _e = Engine::start(st.clone(), a, reader, sync::Config { poll: Duration::from_millis(50), ..Default::default() });
    let _o = Outbox::start(st.clone(), a, sender, quick());
    tokio::time::sleep(Duration::from_secs(8)).await;
    let id = send(&st, a, "during a busy sync", now_ms() + 500);
    sent_promptly(&s, &st, id).await;
}

async fn send_6_receiving_and_sending_are_judged_separately(k: Kind) {
    let (s, d) = (server(k).await, k.dir("s6"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    let _e = Engine::start(st.clone(), a, mail(&s), sync::Config { poll: Duration::from_millis(50), ..Default::default() });
    let _o = outbox(&s, &st, a);
    until("both healthy", SOON, || st.send_status(a).unwrap().last_ok.is_some() && st.status(a).unwrap().last_ok.is_some()).await;
    assert_eq!(st.send_status(a).unwrap().problem, None);
    {
        let mut m = s.lock();
        m.faults.send_revoked = true;
    }
    // Noticed without sending anything.
    until("the sending problem", SOON, || st.send_status(a).unwrap().problem.is_some_and(|p| p.contains("Sign in again"))).await;
    let id = send(&st, a, "waits for the sign-in", now_ms());
    let n = st.outbox(a, now_ms() + 1).unwrap()[0].notice.clone().unwrap();
    assert!(n.reason.contains("Sign in again"), "{n:?}");
    let checked = st.status(a).unwrap().last_ok;
    until("receiving to go on", SOON, || st.status(a).unwrap().last_ok > checked).await;
    assert_eq!(st.status(a).unwrap().problem, None);
    s.lock().faults.send_revoked = false;
    until("the message", SOON, || state(&st, id) == State::Confirmed).await;
    assert_eq!(st.send_status(a).unwrap().problem, None);

    // A sign-in that may only read says so. A password always allows everything.
    if k == Kind::Imap {
        return;
    }
    let (d2, b) = (k.dir("s6b"), 1);
    let st = d2.store();
    st.add_account("google", ME).unwrap();
    let _o = Outbox::start(st.clone(), b, sender_with(&s, "refresh-1"), quick());
    until("the missing permission", SOON, || st.send_status(b).unwrap().problem.is_some_and(|p| p.contains("permission it needs"))).await;
}

async fn send_7_unsent_messages_stay_in_the_persons_hands(k: Kind) {
    let (s, d) = (server(k).await, k.dir("s7"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    // Bring one message at a time into every unsent state, then stop, as if offline.
    let mut made = 0;
    for action in ["take back", "discard", "copy"] {
        for want in [State::Queued, State::Submitting, State::Failed, State::Uncertain] {
            made += 1;
            let subject = format!("{action} {want:?}");
            {
                let mut m = s.lock();
                m.faults.hang_sending = want == State::Submitting;
                m.faults.refuse_recipient = (want == State::Failed).then(|| "someone@".into());
                m.faults.hide_sent = want == State::Uncertain;
                m.faults.lose_send_answers = u32::from(want == State::Uncertain);
            }
            let sent = s.lock().sent.len();
            let id = send(&st, a, &subject, now_ms() + if want == State::Queued { 3_600_000 } else { 0 });
            let o = outbox(&s, &st, a);
            until(&subject, SOON, || state(&st, id) == want).await;
            drop(o);
            intact(&st, id, &subject);
            s.lock().faults = Default::default();
            let maybe_sent = usize::from(want == State::Uncertain);
            match action {
                "copy" => {
                    let copy = st.copy_to_draft(id).unwrap().unwrap();
                    intact(&st, copy, &subject);
                    assert_eq!(state(&st, id), want);
                    st.discard(copy).unwrap();
                    st.discard(id).unwrap();
                }
                _ => {
                    let r = if action == "discard" { st.discard(id) } else { st.take_back(id) }.unwrap();
                    assert_eq!(r, if want == State::Submitting { TakenBack::Checking } else { TakenBack::Done }, "{subject}");
                    if want == State::Submitting {
                        assert!(st.outgoing(id).unwrap().unwrap().taking_back);
                    }
                }
            }
            // Back online: whatever is left on the server is cleaned up, and nothing more is sent.
            let _o = outbox(&s, &st, a);
            until("the end state", SOON, || {
                let o = st.outgoing(id).unwrap();
                if action == "take back" { o.is_some_and(|o| o.state == State::Draft) } else { o.is_none() }
            })
            .await;
            until("no drafts on the server", SOON, || s.lock().draft_ids().is_empty()).await;
            assert_eq!(s.lock().sent.len(), sent + maybe_sent, "{subject}");
            if action == "take back" {
                intact(&st, id, &subject);
            }
        }
    }
    assert_eq!(made, 12);
}

/// Too late to take back: the server had already sent it.
async fn taking_back_a_sent_message_says_so(k: Kind) {
    let (s, d) = (server(k).await, k.dir("late"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    files_sent(&s);
    s.lock().faults.lose_send_answers = 1;
    let _o = outbox(&s, &st, a);
    let id = send(&st, a, "m", now_ms());
    until("the send", SOON, || s.lock().sent.len() == 1).await;
    assert_eq!(st.take_back(id).unwrap(), TakenBack::Checking);
    until("the truth", SOON, || state(&st, id) == State::Confirmed).await;
    assert_eq!(st.take_back(id).unwrap(), TakenBack::AlreadySent);
    assert_eq!(s.lock().sent.len(), 1);
}

async fn undo_and_send_later(k: Kind) {
    let (s, d) = (server(k).await, k.dir("undo"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    let o = outbox(&s, &st, a);
    let undo_until = now_ms() + 3000 * i64::from(SLOW);
    let undone = send(&st, a, "undone", undo_until);
    let planned = now_ms() + 1000;
    let later = send(&st, a, "later", planned);
    assert_eq!(st.take_back(undone).unwrap(), TakenBack::Done);
    until("the planned message", SOON, || state(&st, later) == State::Confirmed).await;
    assert!(st.outgoing(later).unwrap().unwrap().accepted_at.unwrap() >= planned);
    tokio::time::sleep(Duration::from_millis((undo_until - now_ms()).max(0) as u64 + 300)).await;
    {
        let m = s.lock();
        assert_eq!((m.sent.len(), m.count("drafts.create")), (1, 1), "the undone message reached the server");
    }
    intact(&st, undone, "undone");
    // Due while InWatch was closed: sent at the next start, with a notice.
    drop(o);
    let missed = send(&st, a, "missed", now_ms() - 3_600_000);
    let _o = outbox(&s, &st, a);
    until("the missed message", SOON, || state(&st, missed) == State::Confirmed).await;
    assert!(st.outgoing(missed).unwrap().unwrap().notice.unwrap().reason.contains("later than planned"));
}

async fn aliases_and_replies(k: Kind) {
    let (s, d) = (server(k).await, k.dir("alias"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    let _e = Engine::start(st.clone(), a, mail(&s), sync::Config { poll: Duration::from_millis(50), ..Default::default() });
    let _o = outbox(&s, &st, a);
    until("the addresses", SOON, || st.identities(a).unwrap().len() == 2).await;
    let id = st.new_draft(a, &Draft { from: Address::new("", "unconfirmed@example.com"), ..draft("x") }).unwrap();
    assert!(matches!(st.send(id, now_ms()), Err(SendError::Correct(e)) if e.contains("cannot send from")));
    let id = st.new_draft(a, &Draft { from: Address::new("Support", "support@example.com"), ..draft("alias") }).unwrap();
    st.send(id, now_ms()).unwrap();
    until("the message", SOON, || state(&st, id) == State::Confirmed).await;
    assert!(s.lock().sent[0].raw.contains("<support@example.com>"));

    // A reply joins the conversation it answers, and that sent message syncs like any other.
    until("the headers", SOON, || st.status(a).unwrap().complete()).await;
    let (message, thread, permanent): (i64, String, String) = st
        .with_reader(|db| {
            db.query_row("SELECT id, thread, message_id FROM message WHERE message_id LIKE '<gen-%' LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
        })
        .unwrap();
    let id = st.reply_to(message, Reply::All).unwrap().unwrap();
    st.send(id, now_ms()).unwrap();
    until("the reply", SOON, || state(&st, id) == State::Confirmed).await;
    let raw = s.lock().sent[1].raw.clone();
    assert!(raw.contains(&format!("In-Reply-To: {permanent}")) && raw.contains("Subject: Re: "), "{raw}");
    // Gmail gave it this ID in place of ours.
    let mine = raw.lines().find_map(|l| l.strip_prefix("Message-ID: ")).unwrap().to_string();
    let in_thread = |db: &rusqlite::Connection| {
        db.query_row("SELECT count(*) FROM message WHERE message_id = ? AND thread = ?", [&mine, &thread], |r| r.get::<_, i64>(0))
    };
    until("the reply in its conversation", SOON, || st.with_reader(in_thread).unwrap() == 1).await;
    // The conversation is gone from the server by the time the next reply is sent.
    let id = st.reply_to(message, Reply::Sender).unwrap().unwrap();
    let i = permanent.trim_start_matches("<gen-").split('@').next().unwrap().parse().unwrap();
    s.lock().delete([i]);
    st.send(id, now_ms()).unwrap();
    until("the late reply", SOON, || state(&st, id) == State::Confirmed).await;

    // A header from before InWatch kept Reply-To is fetched again first.
    d.damage("UPDATE message SET reply_to = NULL");
    let other: i64 =
        st.with_reader(|db| db.query_row("SELECT max(id) FROM message WHERE message_id LIKE '<gen-%'", [], |r| r.get(0))).unwrap();
    assert_eq!(st.reply_to(other, Reply::Sender).unwrap(), None);
    until("the header again", SOON, || st.reply_to(other, Reply::Sender).unwrap().is_some()).await;
}

async fn a_thousand_sends_under_faults(k: Kind) {
    sends_under_faults(k, 1000).await;
}
async fn ten_thousand_sends_under_faults(k: Kind) {
    sends_under_faults(k, 10_000).await;
}
/// One request in five goes wrong, and some messages are taken back.
async fn sends_under_faults(k: Kind, total: usize) {
    let lane = move |lane: usize| async move {
        let (s, d) = (server(k).await, k.dir(&format!("many{lane}")));
        s.lock().faults.chaos = 20;
        let st = d.store();
        let a = st.add_account("google", ME).unwrap();
        // An answer lost with everything else working is settled well within this time.
        let cfg = Config { retry: Duration::from_millis(2), retry_most: Duration::from_millis(50), parallel: 16, ..quick() };
        let _o = Outbox::start(st.clone(), a, sender_with(&s, "refresh-2"), cfg);
        let mut ids = vec![];
        let mut taken = vec![];
        for n in 0..total / 8 {
            let id = st.new_draft(a, &draft(&format!("{lane}-{n}"))).unwrap();
            st.send(id, now_ms()).unwrap();
            ids.push(id);
            if n % 20 == 19 {
                let t = ids[n - n / 20 % 12];
                if st.take_back(t).unwrap() != TakenBack::AlreadySent {
                    taken.push(t);
                }
            }
        }
        let done = |i: &i64| {
            let x = state(&st, *i);
            matches!(x, State::Confirmed | State::Draft) || x == State::Uncertain && k != Kind::Imap
        };
        let mut asked = 0;
        until("every message", Duration::from_secs(2400), || {
            if k == Kind::Imap {
                asked += decide(&s, &st, a, &taken);
            }
            ids.iter().all(done)
        })
        .await;
        let c = copies(&s);
        let sent: HashMap<String, String> = s.lock().sent.iter().map(|x| (x.message_id.clone(), x.raw.clone())).collect();
        let (mut confirmed, mut back) = (0, 0);
        for (n, id) in ids.iter().enumerate() {
            let o = st.outgoing(*id).unwrap().unwrap();
            let subject = format!("Subject: {lane}-{n}\r\n");
            match o.state {
                State::Confirmed => {
                    assert_eq!(c.get(o.message_id.as_ref().unwrap()), Some(&1));
                    confirmed += 1;
                }
                State::Draft => {
                    assert!(taken.contains(id));
                    assert!(!sent.values().any(|r| r.contains(&subject)), "{subject} was sent after it was taken back");
                    back += 1;
                }
                x => panic!("{subject} ended as {x:?}"),
            }
        }
        assert_eq!(c.values().sum::<usize>(), confirmed);
        assert_eq!(s.lock().writes, Vec::<String>::new());
        until("no drafts left behind", SOON, || s.lock().draft_ids().is_empty()).await;
        filed(&s).await;
        (confirmed, back, asked)
    };
    let lanes: Vec<_> = (0..8).map(|n| tokio::spawn(lane(n))).collect();
    let (mut confirmed, mut back, mut asked) = (0, 0, 0);
    for l in lanes {
        let (c, b, q) = l.await.unwrap();
        asked += q;
        confirmed += c;
        back += b;
    }
    println!("the person was asked about {asked} of {total}");
    assert!(asked <= total / 5);
    println!("{confirmed} sent exactly once, {back} taken back and never sent");
    assert_eq!(confirmed + back, total);
}

/// Google may refuse to send more until a time it names, up to a day later. Messages then wait in the Outbox and
/// go out by themselves, once. Looking for an earlier one whose answer was lost does not wait for that.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_in_sending_holds_back_only_what_is_not_sent_yet() {
    let (s, d) = (server(Kind::Gmail).await, Dir::new("pause"));
    let st = d.store();
    let a = st.add_account("google", ME).unwrap();
    s.lock().faults.lose_send_answers = 1;
    let _o = outbox(&s, &st, a);
    let lost = send(&st, a, "lost", now_ms());
    until("a send without an answer", SOON, || s.lock().sent.len() == 1).await;
    let ends = now_ms() / 1000 + 28;
    s.lock().faults.no_sending_before = Some(ends as u64);
    let waits = send(&st, a, "waits", now_ms());
    let back = send(&st, a, "back", now_ms());
    until("the pause", SOON, || s.lock().count("drafts.send") > 1 && st.send_status(a).unwrap().problem.is_some()).await;
    until("the first one to be found", Duration::from_secs(8), || state(&st, lost) == State::Confirmed).await;
    until("one taken back", Duration::from_secs(2), || {
        st.take_back(back).unwrap();
        state(&st, back) == State::Draft
    })
    .await;
    let asked = s.lock().count("drafts.send");
    assert!(asked <= 3, "{asked} requests to send");
    // In the last 10 seconds it waits for its turn as a message that is being sent.
    assert!(now_ms() < ends * 1000 - 11_000, "too late to tell anything");
    // If the first try got no answer, it stays "being sent" until the server says otherwise.
    assert!(matches!(state(&st, waits), State::Queued | State::Submitting));
    assert_eq!(s.lock().sent.len(), 1);
    // Nobody does anything.
    until("the message that waited", SOON * 2, || state(&st, waits) == State::Confirmed).await;
    assert!(now_ms() >= ends * 1000);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let c = copies(&s);
    assert_eq!((c.len(), c.values().max()), (2, Some(&1)));
    assert_eq!(state(&st, back), State::Draft);
}

for_every_service! {
    send_1_killed_a_thousand_times,
    send_2_a_lost_answer_leads_to_exactly_one_copy,
    send_3_the_person_decides_when_the_server_cannot_say,
    send_4_nothing_waits_silently,
    send_5_sending_never_waits_for_sync,
    send_6_receiving_and_sending_are_judged_separately,
    send_7_unsent_messages_stay_in_the_persons_hands,
    taking_back_a_sent_message_says_so,
    undo_and_send_later,
    aliases_and_replies,
    a_thousand_sends_under_faults,
    #[ignore = "takes minutes, because every send is flushed to the disk itself"]
    ten_thousand_sends_under_faults,
}
