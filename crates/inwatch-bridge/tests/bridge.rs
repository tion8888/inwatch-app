//! What a window does, from the first sign-in to a sent message, against the fake server.
use inwatch_bridge::*;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const ME: &str = "someone@example.com";

struct Told(Arc<AtomicUsize>);
impl Listener for Told {
    fn changed(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn first(packed: &[u8]) -> Vec<i64> {
    packed.chunks(24).map(|c| i64::from_le_bytes(c[..8].try_into().unwrap())).collect()
}
fn inbox() -> Query {
    Query { account: None, label: Some("INBOX".into()), focus: Focus::All, unread_only: false }
}

#[test]
fn a_first_day() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(fake_gmail::start(300));
    {
        let mut m = server.lock();
        m.may_send = true;
        m.may_change = true;
        m.show_demo(ME);
    }
    let dir = std::env::temp_dir().join(format!("inwatch-bridge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mail.db").to_str().unwrap().to_string();
    let told = Arc::new(AtomicUsize::new(0));
    let registration = format!(
        r#"{{"installed":{{"client_id":"app","client_secret":"public","auth_uri":"{0}/auth","token_uri":"{0}/token"}}}}"#,
        server.url
    );
    let outside = HashMap::from([(ME.to_string(), "https://example.com".to_string())]);
    assert!(Core::open(path.clone(), vec![1; 32], outside, Box::new(Told(told.clone()))).is_err());

    let servers = HashMap::from([(ME.to_string(), server.url.clone())]);
    let core = Core::open(path.clone(), vec![1; 32], servers, Box::new(Told(told.clone()))).unwrap();
    let a = core.add_account("google".into(), ME.into()).unwrap();
    assert!(!core.accounts().unwrap()[0].connected);
    assert!(matches!(core.connect(a, "{}".into(), "refresh-3".into()), Err(CoreError::Correct { .. })));
    core.connect(a, registration, "refresh-3".into()).unwrap();
    until("all mail", || {
        let s = &core.accounts().unwrap()[0];
        s.complete && s.content_left == 0
    });
    assert!(told.load(Ordering::Relaxed) > 0, "the window was told");
    assert!(core.places().unwrap().iter().any(|p| p.label == "INBOX" && p.unread > 0));

    // Reading
    let list = first(&core.conversations(inbox(), 0).unwrap());
    assert_eq!(list[..5], first(&core.conversations(inbox(), 5).unwrap()));
    let rows = core.rows(list[..5].to_vec(), Some("INBOX".into())).unwrap();
    assert_eq!(rows.iter().map(|r| r.message).collect::<Vec<_>>(), list[..5]);
    let open = core.conversation(list[0]).unwrap();
    assert!(open.iter().all(|m| core.body(m.id).unwrap().is_some()));

    // Archive, then undo
    let l = core.conversation_in(list[0], Some("INBOX".into())).unwrap();
    let back = core.change(l.clone(), vec![], vec!["INBOX".into()]).unwrap();
    assert!(!first(&core.conversations(inbox(), 0).unwrap()).contains(&list[0]));
    until("the server to hear of it", || core.accounts().unwrap()[0].changes_waiting == 0);
    core.undo(back).unwrap();
    assert_eq!(first(&core.conversations(inbox(), 0).unwrap()), list);

    // Forward with files, change the time, send
    let with_file = open_with_file(&core, &first(&core.conversations(Query { label: None, ..inbox() }, 0).unwrap()));
    let d = core.answer(with_file, Answer::Forward).unwrap().unwrap();
    for _ in 0..2 {
        rt.block_on(core.copy_attachments(with_file, d, false)).unwrap();
    }
    let files = core.draft_files(d).unwrap();
    assert!(!files.is_empty());
    let mut names: Vec<_> = files.iter().map(|f| f.name.clone()).collect();
    names.dedup();
    assert_eq!(names.len(), files.len(), "nothing twice");
    assert_eq!(core.draft_file_data(files[0].id).unwrap().unwrap().len() as i64, files[0].size);
    let mut o = core.outgoing(d).unwrap().unwrap();
    assert!(o.draft.subject.starts_with("Fwd: ") && o.draft.to.is_empty() && o.draft.thread.is_none());
    assert!(matches!(core.send(d, 0), Err(CoreError::Correct { .. })), "nobody to send it to");
    o.draft.to = read_addresses("Pat Example <pat@example.com>".into());
    o.draft.text = "See below".into();
    assert!(core.save_draft(d, o.draft).unwrap());
    // Two different files with the same name, and one of them twice
    let reports = [&b"one"[..], b"two", b"two"];
    for r in reports {
        core.add_file(d, "report.pdf".into(), "application/pdf".into(), None, r.to_vec()).unwrap().unwrap();
    }
    let later = i64::MAX / 2;
    core.send(d, later).unwrap();
    assert!(matches!(core.outgoing(d).unwrap().unwrap().state, Sending::Queued));
    assert_eq!(server.lock().sent.len(), 0);
    assert!(core.reschedule(d, 0).unwrap());
    until("the message to be sent", || server.lock().sent.len() == 1);
    until("it to be confirmed", || matches!(core.outgoing(d).unwrap().unwrap().state, Sending::Confirmed));
    assert!(!core.reschedule(d, later).unwrap(), "too late for another time");
    assert!(core.set_aside().unwrap().is_empty());

    // Forwarding that message takes every file along, once
    let mut sent = 0;
    until("the sent message", || {
        let all = first(&core.conversations(Query { label: None, ..inbox() }, 0).unwrap());
        let found =
            all.iter().take(5).flat_map(|m| core.conversation(*m).unwrap()).find(|m| m.attachments.iter().any(|a| a.name == "report.pdf"));
        found.inspect(|m| sent = m.id).is_some()
    });
    let d = core.answer(sent, Answer::Forward).unwrap().unwrap();
    for _ in 0..2 {
        rt.block_on(core.copy_attachments(sent, d, false)).unwrap();
        let l = core.draft_files(d).unwrap();
        assert_eq!(l.len(), files.len() + 3);
        let l = l.iter().filter(|f| f.name == "report.pdf").map(|f| core.draft_file_data(f.id).unwrap().unwrap());
        assert_eq!(l.collect::<Vec<_>>(), reports);
    }

    drop(core);
    assert!(matches!(Core::open(path, vec![2; 32], HashMap::new(), Box::new(Told(told))), Err(CoreError::WrongKey)));
    let _ = std::fs::remove_dir_all(dir);
}

fn open_with_file(core: &Core, list: &[i64]) -> i64 {
    let of = |m: &i64| core.conversation(*m).unwrap().into_iter().find(|m| !m.attachments.is_empty()).map(|m| m.id);
    list.iter().find_map(of).expect("a message with a file")
}

struct Kept(Arc<std::sync::Mutex<Vec<(i64, String)>>>);
impl SecretKeeper for Kept {
    fn keep(&self, account: i64, secret: String) {
        self.0.lock().unwrap().push((account, secret));
    }
}

/// The same path for a Microsoft account: sign in, read, archive, undo and send.
#[test]
fn a_microsoft_account() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(fake_gmail::start_graph(300));
    {
        let mut m = server.lock();
        (m.may_send, m.may_change, m.renew_sign_in) = (true, true, true);
        m.address = ME.into();
    }
    let dir = std::env::temp_dir().join(format!("inwatch-bridge-ms-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mail.db").to_str().unwrap().to_string();
    let servers = HashMap::from([(ME.to_string(), server.url.clone())]);
    let core = Core::open(path, vec![1; 32], servers, Box::new(Told(Arc::default()))).unwrap();
    let kept: Arc<std::sync::Mutex<Vec<(i64, String)>>> = Arc::default();
    core.keep_secrets(Box::new(Kept(kept.clone())));
    assert!(microsoft_approval_link("app".into()).unwrap().contains("client_id=app"));
    assert!(matches!(core.sign_in_with_microsoft("not an id".into(), None), Err(CoreError::Correct { .. })));

    // The browser comes back with a code.
    let flow = core.sign_in_with_microsoft("app".into(), Some(server.url.clone())).unwrap();
    let url = reqwest::Url::parse(&flow.url()).unwrap();
    let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let back = format!("{}/?state={}&code=code-1", q["redirect_uri"].replace("localhost", "127.0.0.1"), q["state"]);
    let signed_in = rt.block_on(async {
        let (r, _) = tokio::join!(flow.finish(), reqwest::get(back));
        r.unwrap()
    });
    assert_eq!(signed_in.address, ME);

    // On a phone the system hands over the address that the browser came back to.
    let flow = core.sign_in_with_microsoft_on_phone("app".into(), "app.inwatch.ios".into(), Some(server.url.clone())).unwrap();
    let url = reqwest::Url::parse(&flow.url()).unwrap();
    let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let back = format!("{}?state={}&code=code-1", q["redirect_uri"], q["state"]);
    assert_eq!(rt.block_on(flow.finish_with(back.clone())).unwrap().address, ME);
    assert!(rt.block_on(flow.finish_with(back)).is_err());
    let google = |id: &str| core.sign_in_with_google_on_phone(id.into(), None);
    assert!(google("12-ab.apps.googleusercontent.com").unwrap().url().starts_with("https://accounts.google.com/"));
    assert!(google("12-ab.apps.googleusercontent.com").unwrap().url().contains("gmail.settings.basic"), "rules need it");
    assert!(matches!(google("12 ab"), Err(CoreError::Correct { .. })));

    let a = core.add_account("microsoft".into(), ME.into()).unwrap();
    core.connect(a, "app".into(), signed_in.secret).unwrap();
    until("all mail", || {
        let s = &core.accounts().unwrap()[0];
        s.complete && s.content_left == 0
    });
    until("the new sign-in", || kept.lock().unwrap().iter().any(|k| k.0 == a));
    let places = core.places().unwrap();
    let own = |l: &str| places.iter().find(|p| p.label == l).unwrap_or_else(|| panic!("no {l}")).own;
    assert!(own("Folder_1") && !own("INBOX") && !own("ARCHIVE") && !own("FOCUSED") && !own("category:Project 1"));

    let list = first(&core.conversations(inbox(), 0).unwrap());
    let part = |focus| first(&core.conversations(Query { focus, ..inbox() }, 0).unwrap()).len();
    assert!(part(Focus::Focused) > 0 && part(Focus::Other) > 0);
    assert_eq!(part(Focus::Focused) + part(Focus::Other), list.len());
    let l = core.conversation_in(list[0], Some("INBOX".into())).unwrap();
    let back = core.change(l, vec![], vec!["INBOX".into()]).unwrap();
    until("the server to hear of it", || core.accounts().unwrap()[0].changes_waiting == 0);
    assert!(server.lock().count("move") > 0);
    core.undo(back).unwrap();
    assert_eq!(first(&core.conversations(inbox(), 0).unwrap()), list);

    let d = core.answer(list[0], Answer::Sender).unwrap().unwrap();
    core.send(d, 0).unwrap();
    until("it to be confirmed", || matches!(core.outgoing(d).unwrap().unwrap().state, Sending::Confirmed));
    assert_eq!(server.lock().sent.len(), 1);
    drop(core);
    let _ = std::fs::remove_dir_all(dir);
}
