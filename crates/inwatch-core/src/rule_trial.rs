//! Tries rules on a real account: makes three rules at the service, sends the account a few test messages,
//! looks at what the service did with them, and removes the rules and the messages again.
//!
//! Every rule asks for "InWatch rule test" in the subject, so none can fit other mail. [`OwnOnly`] neither
//! shows nor touches any other rule, whatever mistake there may be elsewhere. A run that was interrupted is
//! cleaned up by the next one.
use crate::{
    compose::{Address, Draft},
    provider::{Change, ChangeProvider, Error, Header, MailProvider, Position, Priority, Result, RuleProvider, SendProvider, UNREAD},
    rule_work::{Config, RuleSync, Runs},
    rules::{Conditions, Remote, Rule},
    store::{Store, now_ms},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const NAME: &str = "InWatch rule test";
/// What the test may do to a message. None of it throws anything away.
const ALLOWED: [&str; 4] = ["STARRED", "ARCHIVE", "INBOX", UNREAD];

/// Lets only the test's own rules through.
pub struct OwnOnly<R>(R);
impl<R: RuleProvider> OwnOnly<R> {
    pub fn new(rules: R) -> Self {
        OwnOnly(rules)
    }
    fn is_own(r: &Remote) -> bool {
        r.name.contains(NAME)
    }
    /// The rules that this test must leave as they are.
    async fn others(&self) -> Result<Vec<Remote>> {
        Ok(self.0.rules().await?.into_iter().filter(|r| !Self::is_own(r)).collect())
    }
}
impl<R: RuleProvider> RuleProvider for OwnOnly<R> {
    async fn rules(&self) -> Result<Vec<Remote>> {
        Ok(self.0.rules().await?.into_iter().filter(Self::is_own).collect())
    }
    async fn create_rule(&self, r: &Rule, instead_of: Option<&str>) -> Result<String> {
        let narrow = !r.when.subject.is_empty() && r.when.subject.iter().all(|s| s.starts_with(NAME));
        if !narrow || !r.add.iter().chain(&r.remove).all(|l| ALLOWED.contains(&l.as_str())) {
            return Err(Error::Refused("this test may only make rules for its own messages".into()));
        }
        self.0.create_rule(r, instead_of).await
    }
    async fn delete_rule(&self, id: &str) -> Result<()> {
        if self.0.rules().await?.iter().any(|r| r.id == id && !Self::is_own(r)) {
            return Err(Error::Refused("this test may only delete its own rules".into()));
        }
        self.0.delete_rule(id).await
    }
}

/// How long to wait for things. Real services need more time than fake ones.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    pub look_again: Duration,
    /// A new rule may need a moment until it works, and a message until the rules are done with it.
    pub settle: Duration,
    pub most: Duration,
}
impl Default for Patience {
    fn default() -> Self {
        Patience { look_again: Duration::from_secs(5), settle: Duration::from_secs(20), most: Duration::from_secs(180) }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// What was looked at, and whether it was as expected.
    pub checks: Vec<(bool, String)>,
    /// Why the test stopped early.
    pub stopped: Option<String>,
    /// Test rules the service still has after the cleanup. This has to be 0. `None` if it could not be asked.
    pub left_over: Option<usize>,
    /// How many other rules there are.
    pub others: usize,
    /// Whether the other rules are exactly as they were. `None` if the service could not be asked.
    pub others_same: Option<bool>,
}
impl Outcome {
    pub fn is_good(&self) -> bool {
        self.stopped.is_none() && self.left_over == Some(0) && self.others_same == Some(true) && self.checks.iter().all(|c| c.0)
    }
    fn say(&mut self, ok: bool, what: impl Into<String>) {
        self.checks.push((ok, what.into()));
    }
}

type Failed = Box<dyn std::error::Error + Send + Sync>;

/// The account under test. `look` is a second connection to its rules, for checking the first.
pub struct Account<M, S, C, R> {
    pub store: Arc<Store>,
    pub id: i64,
    pub address: String,
    pub mail: M,
    pub sender: S,
    pub changer: C,
    pub look: OwnOnly<R>,
}

/// Again and again while the connection is broken or the service is busy.
async fn asked<T>(wait: Patience, mut ask: impl AsyncFnMut() -> Result<T>) -> Result<T> {
    let begin = Instant::now();
    loop {
        match ask().await {
            Err(Error::Offline(_) | Error::NoAnswer | Error::RateLimited | Error::Server(500..)) if begin.elapsed() < wait.most => {
                tokio::time::sleep(wait.look_again).await;
            }
            r => return r,
        }
    }
}

/// Sends three messages from the account to itself. The store must be one of its own.
pub async fn run<M: MailProvider, S: SendProvider, C: ChangeProvider, R: RuleProvider>(
    a: Account<M, S, C, R>,
    rules: OwnOnly<R>,
    wait: Patience,
) -> std::result::Result<Outcome, Failed> {
    let mut out = Outcome::default();
    // Whoever starts this has agreed to it.
    a.store.answer_rules(a.id, true)?;
    if !remove_all(&a, wait).await? {
        return Err("rules of an earlier test could not be removed, so nothing new was made".into());
    }
    let before = asked(wait, async || a.look.others().await).await?;
    out.others = before.len();
    let mut mine = vec![];
    let r = steps(&a, rules, wait, &mut out, &mut mine).await;
    out.stopped = r.err().map(|e| e.to_string());
    let _ = remove_all(&a, wait).await;
    out.left_over = asked(wait, async || a.look.rules().await).await.ok().map(|l| l.len());
    out.others_same = asked(wait, async || a.look.others().await).await.ok().map(|l| l == before);
    if !mine.is_empty() {
        let r = asked(wait, async || a.changer.change(&mine, &["TRASH".into()], &[]).await).await;
        out.say(r.is_ok(), format!("the {} test messages are in the trash", mine.len()));
    }
    Ok(out)
}

/// Removes this test's rules here and at the service. Returns whether all are gone.
async fn remove_all<M, S, C, R: RuleProvider>(a: &Account<M, S, C, R>, wait: Patience) -> std::result::Result<bool, Failed> {
    for r in a.store.rules(a.id)? {
        a.store.delete_rule(r.id)??;
    }
    let left = asked(wait, async || {
        for r in a.look.rules().await? {
            match a.look.delete_rule(&r.id).await {
                Ok(()) | Err(Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        a.look.rules().await
    });
    Ok(left.await?.is_empty())
}

async fn steps<M: MailProvider, S: SendProvider, C: ChangeProvider, R: RuleProvider>(
    a: &Account<M, S, C, R>,
    rules: OwnOnly<R>,
    wait: Patience,
    out: &mut Outcome,
    mine: &mut Vec<String>,
) -> std::result::Result<(), Failed> {
    let microsoft = a.store.accounts()?.iter().any(|x| x.0 == a.id && x.1 == "microsoft");
    let tag = format!("{:06x}", now_ms() / 1000 % 0x100_0000);
    let named = |what: &str| format!("{NAME} {tag} {what}");
    let rule = |what: &str, subject: &[&str]| Rule {
        name: named(what),
        enabled: true,
        when: Conditions { subject: subject.iter().map(|s| named(s)).collect(), ..Default::default() },
        ..Default::default()
    };
    let read = Rule {
        add: if microsoft { vec![] } else { vec!["STARRED".into()] },
        remove: vec![UNREAD.into()],
        stop: microsoft,
        ..rule("marked", &["marked"])
    };
    // One of two subjects, and words in the text as well.
    let mut filed = Rule { remove: vec!["INBOX".into()], ..rule("filed", &["missing", "filed"]) };
    filed.when.words = vec![format!("kiwi {tag}")];
    // Changed later, so that it fits nothing any more.
    let edited = Rule { remove: vec!["INBOX".into()], ..rule("edited", &["other"]) };

    let quick = Config { every: wait.look_again, retry: wait.look_again, ..Config::default() };
    let _sync = RuleSync::start(a.store.clone(), a.id, rules, quick);
    let mut ids = vec![];
    for r in [&read, &filed, &edited] {
        ids.push(a.store.save_rule(None, a.id, r.clone())??);
    }
    there(a, wait, &ids).await?;
    out.say(true, "three rules were made at the service");
    let changed = Rule { when: Conditions { subject: vec![named("nothing")], ..Default::default() }, ..edited };
    a.store.save_rule(Some(ids[2]), a.id, changed)??;
    there(a, wait, &ids).await?;
    tokio::time::sleep(wait.settle).await;
    // By now InWatch has read them back. Had it misread one, it would have changed its own.
    let (here, remote) = (a.store.rules(a.id)?, asked(wait, async || a.look.rules().await).await?);
    out.say(remote.len() == 3, format!("a changed rule takes the place of the old one ({} rules)", remote.len()));
    for (r, what) in here.iter().zip(["marks", "files", "was changed"]) {
        let same = remote.iter().any(|x| x.rule.as_ref().is_some_and(|x| x.same_effect(&r.rule)));
        out.say(same && r.editable && r.runs == Runs::AtService, format!("the rule that {what} came back as it was made"));
    }
    let kept = here.first().is_some_and(|r| r.rule.when == read.when) && here.get(1).is_some_and(|r| r.rule.when.words == filed.when.words);
    out.say(kept, "InWatch still shows them as they were made");

    let mut at = now(&a.mail, wait).await?;
    for what in ["marked", "filed", "other"] {
        let me = || Address::new("", &a.address);
        let d = Draft {
            from: me(),
            to: vec![me()],
            subject: named(what),
            text: format!("InWatch sent this test message to its own account.\n\nkiwi {tag}\n"),
            ..Draft::default()
        };
        let raw = d.build(&[], &format!("{tag}.{what}@inwatch.invalid"), now_ms())?;
        // Never tried twice, so that there cannot be two of them.
        let draft = a.sender.save_draft(&raw, None).await?;
        a.sender.send_draft(&draft).await?;
    }
    let begin = Instant::now();
    let has = |h: &Header, l: &str| h.labels.iter().any(|x| x == l);
    // Microsoft keeps the sent copy apart. Gmail has one message for both.
    let arrived = |l: &[(String, Header)], what: &str| {
        let fits = |h: &Header| h.subject == named(what) && !(microsoft && has(h, "SENT"));
        l.iter().filter(|(_, h)| fits(h)).map(|(_, h)| h.clone()).collect::<Vec<_>>()
    };
    loop {
        tokio::time::sleep(wait.look_again).await;
        look(&a.mail, wait, &mut at, &named(""), mine).await?;
        let l = headers(&a.mail, wait, mine).await?;
        if ["marked", "filed", "other"].iter().all(|w| !arrived(&l, w).is_empty()) {
            break;
        }
        if begin.elapsed() > wait.most {
            return Err("not every test message arrived in time".into());
        }
    }
    out.say(true, format!("the three test messages arrived within {} s", begin.elapsed().as_secs()));
    tokio::time::sleep(wait.settle).await;
    look(&a.mail, wait, &mut at, &named(""), mine).await?;
    let l = headers(&a.mail, wait, mine).await?;
    let mut fits = |what: &str, meaning: &str, good: &dyn Fn(&Header) -> bool| {
        let all = arrived(&l, what);
        let ok = all.len() == 1 && good(&all[0]);
        let seen: Vec<_> = all.iter().map(|h| &h.labels).collect();
        out.say(ok, format!("{meaning}{}", if ok { String::new() } else { format!(". It has {seen:?}") }));
    };
    fits("marked", "the first rule marked its message, and left it in the inbox", &|h| {
        has(h, "INBOX") && !has(h, UNREAD) && (microsoft || has(h, "STARRED"))
    });
    fits("filed", "the second rule took its message out of the inbox", &|h| !has(h, "INBOX") && (!microsoft || has(h, "ARCHIVE")));
    fits("other", "the third message was left alone, also by the rule from before its change", &|h| {
        has(h, "INBOX") && has(h, UNREAD) && !has(h, "STARRED")
    });

    // InWatch itself has to remove them. The cleanup afterwards is only there in case it does not.
    for id in ids {
        a.store.delete_rule(id)??;
    }
    let begin = Instant::now();
    while !asked(wait, async || a.look.rules().await).await?.is_empty() {
        if begin.elapsed() > wait.most {
            return Err("InWatch did not remove the rules".into());
        }
        tokio::time::sleep(wait.look_again).await;
    }
    out.say(true, "InWatch removed its rules");
    Ok(())
}

/// Waits until the service has every rule.
async fn there<M, S, C, R>(a: &Account<M, S, C, R>, wait: Patience, ids: &[i64]) -> std::result::Result<(), Failed> {
    let begin = Instant::now();
    loop {
        let l = a.store.rules(a.id)?;
        if ids.iter().all(|i| l.iter().any(|r| r.id == *i && r.runs == Runs::AtService)) {
            return Ok(());
        }
        let why = l.iter().find_map(|r| r.problem.clone()).or(a.store.rules_problem(a.id)?);
        if begin.elapsed() > wait.most || l.iter().any(|r| r.problem.is_some()) {
            return Err(format!("the service does not have every rule: {}", why.unwrap_or("no reason given".into())).into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Where the list of changes ends now. At Microsoft that first takes a walk through every folder, after
/// which the first position is no longer good.
async fn now<M: MailProvider>(mail: &M, wait: Patience) -> std::result::Result<Position, Failed> {
    let mut at = asked(wait, async || mail.position().await).await?;
    let mut again = 3;
    loop {
        match asked(wait, async || mail.changes(&at).await).await {
            Ok(c) if c.more => at = c.next,
            Ok(c) => return Ok(c.next),
            Err(Error::PositionRejected) if again > 0 => {
                again -= 1;
                at = asked(wait, async || mail.position().await).await?;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Collects the test's own messages among the changes since `at`. A slow folder can end its first walk only
/// now, and then the position is void. The next one goes on from the same place, so nothing is missed.
async fn look<M: MailProvider>(
    mail: &M,
    wait: Patience,
    at: &mut Position,
    subject: &str,
    mine: &mut Vec<String>,
) -> std::result::Result<(), Failed> {
    let mut again = 3;
    loop {
        let c = match asked(wait, async || mail.changes(at).await).await {
            Err(Error::PositionRejected) if again > 0 => {
                again -= 1;
                *at = asked(wait, async || mail.position().await).await?;
                continue;
            }
            c => c?,
        };
        for i in c.items {
            let Change::Added(id) = i else { continue };
            if mine.contains(&id) {
                continue;
            }
            match asked(wait, async || mail.header(&id, Priority::Urgent).await).await {
                Ok(h) if h.subject.starts_with(subject.trim()) && !h.labels.iter().any(|l| l == "DRAFT") => mine.push(id),
                Ok(_) | Err(Error::NotFound) => {}
                Err(e) => return Err(e.into()),
            }
        }
        *at = c.next;
        if !c.more {
            return Ok(());
        }
    }
}
/// As the service has them now.
async fn headers<M: MailProvider>(mail: &M, wait: Patience, ids: &[String]) -> std::result::Result<Vec<(String, Header)>, Failed> {
    let mut out = vec![];
    for id in ids {
        match asked(wait, async || mail.header(id, Priority::Urgent).await).await {
            Ok(h) => out.push((id.clone(), h)),
            Err(Error::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}
