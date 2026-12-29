//! Adding an account like one at iCloud or Fastmail: finding its servers, trying them, and a first day of
//! mail and calendar, all against servers on this computer.
use inwatch_bridge::*;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const ME: &str = "me@example.com";
const PASSWORD: &str = "app-password";

struct Quiet;
impl Listener for Quiet {
    fn changed(&self) {}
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

#[test]
fn an_account_with_servers_of_its_own() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mail = rt.block_on(fake_gmail::imap::start(100, fake_gmail::imap::Offers::ICLOUD));
    let calendars = rt.block_on(fake_calendar::start(fake_calendar::caldav::Caldav::new(fake_calendar::caldav::Offers::ICLOUD)));
    {
        let mut m = mail.lock();
        m.may_send = true;
        m.may_change = true;
        // Like iCloud, which wants only this part when reading mail.
        m.imap.as_mut().unwrap().name = Some("me".into());
    }
    let dir = std::env::temp_dir().join(format!("inwatch-bridge-servers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let core = Core::open(dir.join("mail.db").to_str().unwrap().into(), vec![1; 32], HashMap::new(), Box::new(Quiet)).unwrap();

    // Known services need no network.
    let Way::Servers { servers, service, password_help, confirm, .. } = core.find_servers("ana@icloud.com".into(), None).unwrap() else {
        panic!("iCloud is known")
    };
    assert_eq!((servers.receiving.host.as_str(), servers.receiving.protection), ("imap.mail.me.com", Protection::Tls));
    assert!(service.as_deref() == Some("iCloud") && password_help.unwrap().contains("separate password") && !confirm);
    assert_eq!(core.find_servers("ana@gmail.com".into(), None).unwrap(), Way::Google);

    let (reading, sending) = mail.url.trim_start_matches("imap://127.0.0.1:").split_once('/').unwrap();
    let at =
        |port: &str| MailServer { host: "127.0.0.1".into(), port: port.parse().unwrap(), protection: Protection::None, user: ME.into() };
    let servers = Servers {
        address: ME.into(),
        receiving: at(reading),
        sending: at(sending),
        calendars: Some(calendars.url.clone()),
        calendar_user: ME.into(),
        aliases: vec!["other@example.com".into()],
    };
    let t = core.try_servers(servers.clone(), "wrong".into());
    assert!(t.wrong_password && t.receiving_problem.is_some() && t.sending_problem.is_some() && t.calendar_problem.is_some());
    let elsewhere = MailServer { host: "192.0.2.1".into(), ..at("993") };
    let t = core.try_servers(Servers { receiving: elsewhere, calendars: None, ..servers.clone() }, PASSWORD.into());
    assert!(t.receiving_problem.unwrap().contains("without encryption") && t.sending_problem.is_none() && !t.wrong_password);
    let t = core.try_servers(servers, PASSWORD.into());
    assert_eq!((&t.receiving_problem, &t.sending_problem, &t.calendar_problem, t.calendars), (&None, &None, &None, Some(1)));
    assert_eq!((t.servers.receiving.user.as_str(), t.servers.sending.user.as_str()), ("me", ME), "the name was corrected");

    let registration = server_registration(t.servers.clone()).unwrap();
    assert_eq!(registered_servers(registration.clone()).unwrap(), t.servers);
    assert!(!registration.contains(PASSWORD));
    let a = core.add_account("imap".into(), ME.into()).unwrap();
    assert!(core.connect(a, "{}".into(), PASSWORD.into()).is_err());
    core.connect(a, registration, PASSWORD.into()).unwrap();
    until("all mail", || {
        let s = &core.accounts().unwrap()[0];
        s.complete && s.content_left == 0 && !core.calendar_states().unwrap()[0].incomplete
    });

    // Archive and undo, although the message gets another number each time.
    let inbox = || Query { account: None, label: Some("INBOX".into()), focus: Focus::All, unread_only: false };
    let list = first(&core.conversations(inbox(), 0).unwrap());
    let l = core.conversation_in(list[0], Some("INBOX".into())).unwrap();
    let back = core.change(l, vec!["ARCHIVE".into()], vec!["INBOX".into()]).unwrap();
    until("the server to hear of it", || core.accounts().unwrap()[0].changes_waiting == 0);
    assert!(!first(&core.conversations(inbox(), 0).unwrap()).contains(&list[0]));
    core.undo(back).unwrap();
    until("the server to hear of the undo", || core.accounts().unwrap()[0].changes_waiting == 0);
    assert_eq!(first(&core.conversations(inbox(), 0).unwrap()), list);

    // An event
    let zone = || "America/New_York".to_string();
    let c = core.calendars().unwrap().remove(0);
    assert!(c.always_tells);
    let when = |hour: i64| EventTime::Moment { at: 1_804_687_200_000 + hour * 3_600_000, zone: zone() };
    let fields = EventFields {
        title: "Lunch".into(),
        start: when(0),
        end: when(1),
        place: String::new(),
        notes: String::new(),
        guests: vec![],
        repeat: vec![],
        availability: Availability::Busy,
        private: false,
        reminders: None,
        online: false,
    };
    let at = core.new_event(c.id, fields, None).unwrap();
    until("the event to be saved", || core.event(at.clone(), zone()).unwrap().unwrap().saved == EventSaved::Yes);
    assert_eq!(calendars.lock().values("main", "SUMMARY"), ["Lunch"]);

    // Removing the account here leaves everything at the service.
    let there = mail.lock().live().count();
    let seen = core.only_here(a).unwrap().into_iter().map(|x| x.key).collect();
    core.clone().remove_account(a, seen).unwrap();
    until("the account to go", || core.accounts().unwrap().is_empty());
    assert_eq!((mail.lock().live().count(), calendars.lock().live("main").len()), (there, 1));
    drop(core);
    let _ = std::fs::remove_dir_all(dir);
}
