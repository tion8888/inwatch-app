//! What the calendar window does, against a fake Google account.
use inwatch_bridge::*;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

struct Quiet;
impl Listener for Quiet {
    fn changed(&self) {}
}
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(30), "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_meeting_from_plan_to_answer() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mail = rt.block_on(fake_gmail::start(5));
    let calendars = rt.block_on(fake_calendar::start(fake_calendar::google::Google::new()));
    let me = fake_calendar::google::ME;
    calendars.lock().invite(
        me,
        "invite1",
        serde_json::json!({"summary": "Review", "description": "One\nTwo<script>x()</script>",
            "start": {"dateTime": "2027-03-10T15:00:00Z"}, "end": {"dateTime": "2027-03-10T16:00:00Z"}}),
    );
    let dir = std::env::temp_dir().join(format!("inwatch-bridge-calendar-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let servers = HashMap::from([(me.to_string(), mail.url.clone()), (format!("calendar:{me}"), calendars.url.clone())]);
    let core = Core::open(dir.join("mail.db").to_str().unwrap().into(), vec![1; 32], servers, Box::new(Quiet)).unwrap();
    let a = core.add_account("google".into(), me.into()).unwrap();
    let registration = format!(
        r#"{{"installed":{{"client_id":"app","client_secret":"public","auth_uri":"{0}/auth","token_uri":"{0}/token"}}}}"#,
        calendars.url
    );
    core.connect(a, registration, "refresh-1".into()).unwrap();
    until("the calendars", || !core.calendar_states().unwrap()[0].incomplete);

    // Someone suggests two hours later.
    let start = 1_804_690_800_000;
    let i = mail.lock().propose(&fake_gmail::proposals::NewTime {
        uid: "invite1@google.com".into(),
        title: "Review".into(),
        from: "Pat <pat@example.org>".into(),
        original: (start, start + 3_600_000),
        proposed: (start + 7_200_000, start + 10_800_000),
        note: "Later?".into(),
    });
    let every = || Query { account: None, label: None, focus: Focus::All, unread_only: false };
    let known = || {
        let l = core.conversations(every(), 0).unwrap();
        let ids: Vec<i64> = l.chunks(24).map(|c| i64::from_le_bytes(c[..8].try_into().unwrap())).collect();
        ids.into_iter().find_map(|m| core.proposal(m).unwrap())
    };
    until(&format!("proposal {i}"), || known().is_some());
    let p = known().unwrap();
    let at = |ms: i64| EventTime::Moment { at: ms, zone: "UTC".into() };
    assert_eq!((p.own, p.mine, p.by.as_str(), p.outcome), (false, false, "Pat", ProposalOutcome::Waiting));
    assert_eq!((p.original.unwrap().start, p.proposed.start), (at(start), at(start + 7_200_000)));

    let zone = || "America/New_York".to_string();
    let day = || core.calendar_events("2027-03-10".into(), "2027-03-11".into(), zone()).unwrap();
    let e = &day()[0];
    assert_eq!((e.fields.title.as_str(), e.notes_html.as_str()), ("Review", "One<br>Two"));
    assert_eq!(core.invitations(zone()).unwrap().len(), 1);
    core.answer_invitation(e.at.clone(), EventScope::One, InvitationAnswer::Accepted, String::new(), true).unwrap();
    assert!(core.invitations(zone()).unwrap().is_empty());

    let mut f = e.fields.clone();
    f.title = "Lunch".into();
    f.guests = vec![EventGuest {
        email: "pat@example.org".into(),
        name: String::new(),
        optional: true,
        resource: false,
        answer: InvitationAnswer::Waiting,
    }];
    let c = core.calendars().unwrap()[0].id;
    assert!(matches!(core.new_event(c, f.clone(), None), Err(CoreError::AskAboutGuests)));
    let at = core.new_event(c, f.clone(), Some(TellGuests::Everyone)).unwrap();
    let now = || core.event(at.clone(), zone()).unwrap().unwrap();
    assert_ne!(now().saved, EventSaved::Yes);
    // The same reference still works once the service has the event.
    until("the save", || now().saved == EventSaved::Yes);
    assert_eq!(core.event_conflicts(at.clone(), zone()).unwrap()[0].fields.title, "Review");
    assert!(core.want_dates("2030-01-01".into(), "2030-02-01".into(), zone()).unwrap());
    core.delete_event(at, EventScope::One, Some(TellGuests::Nobody)).unwrap();
    assert_eq!(day().len(), 1);
    until("everything saved", || core.unsaved_events().unwrap().is_empty());
    drop(core);
    let _ = std::fs::remove_dir_all(dir);
}
