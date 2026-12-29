//! Rules in the database, their copies at the mail service, and the rules that InWatch runs itself.
//!
//! A rule runs at the service wherever the service can express it, so it also works while InWatch is
//! closed. InWatch runs the others, and also a new rule until the service has confirmed that it has it.
//! What rules mean is in [`crate::rules`].
use crate::{
    google, microsoft,
    provider::{Error, RuleProvider},
    rules::{Facts, Local, Remote, Rule, Step, Style, decide, fits, plan, term},
    store::{Result, Store, StoreError, now_ms},
    sync::StopOnDrop,
    text::{Term, fold, readable},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{sync::Arc, time::Duration};

pub(crate) const TABLES: &str = "
-- A rebuild must never touch these four.
CREATE TABLE rule(
    id INTEGER PRIMARY KEY AUTOINCREMENT, account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE,
    rule TEXT NOT NULL,
    foreign_rule INTEGER NOT NULL DEFAULT 0,  -- it does something InWatch cannot express, so only its name is known
    remote_id TEXT, remote TEXT,              -- its copy at the service, and what that said when it was last seen
    refused TEXT,                             -- what the service would not accept
    problem TEXT,
    here INTEGER NOT NULL DEFAULT 0,          -- InWatch runs it
    starts INTEGER NOT NULL DEFAULT 0,        -- InWatch runs it on messages from this moment on
    UNIQUE(account, remote_id)) STRICT;
-- Copies at the service that InWatch still has to delete.
CREATE TABLE rule_leftover(
    account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, remote_id TEXT NOT NULL,
    PRIMARY KEY(account, remote_id)) STRICT, WITHOUT ROWID;
CREATE TABLE rule_service(
    account INTEGER PRIMARY KEY REFERENCES account ON DELETE CASCADE,
    denied INTEGER NOT NULL DEFAULT 0, problem TEXT, last_ok INTEGER) STRICT;
-- Messages that InWatch's own rules have dealt with. Each gets only one turn, even after a rebuild.
CREATE TABLE rule_done(
    account INTEGER NOT NULL REFERENCES account ON DELETE CASCADE, remote_id TEXT NOT NULL,
    PRIMARY KEY(account, remote_id)) STRICT, WITHOUT ROWID;
CREATE TABLE rule_todo(message INTEGER PRIMARY KEY REFERENCES message ON DELETE CASCADE) STRICT;
CREATE TRIGGER rule_arrival AFTER INSERT ON membership
    WHEN EXISTS(SELECT 1 FROM rule WHERE here = 1) AND EXISTS(
        SELECT 1 FROM label l JOIN message m ON m.id = new.message WHERE l.id = new.label AND l.remote_id = 'INBOX'
            AND EXISTS(SELECT 1 FROM rule r WHERE r.here = 1 AND r.account = l.account AND r.starts <= m.date)
            AND NOT EXISTS(SELECT 1 FROM rule_done d WHERE d.account = m.account AND d.remote_id = m.remote_id))
    BEGIN INSERT OR IGNORE INTO rule_todo VALUES(new.message); END;
";

/// Whether InWatch may keep rules at a service that asks for care. Empty until the person has answered.
pub(crate) const ASKING: &str = "ALTER TABLE rule_service ADD COLUMN agreed INTEGER;";

/// What the person has to be asked before a rule is saved or deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    None,
    /// The rule can go to the service or stay in InWatch.
    Where,
    /// The rule is at the service already, so it can only be changed there.
    There,
}

/// Where a rule does its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runs {
    /// Also while InWatch is closed.
    AtService,
    /// Only while InWatch is open, for this reason.
    Here(String),
    /// It is off, or the service would not accept it.
    Nowhere,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRule {
    pub id: i64,
    pub account: i64,
    pub rule: Rule,
    /// False for a rule that does something InWatch cannot express. It can only be deleted.
    pub editable: bool,
    pub runs: Runs,
    pub problem: Option<String>,
}

const NOT_ALLOWED: &str = "InWatch has no permission to change rules at the mail service. Sign in again to give it.";
const NOT_AGREED: &str = "InWatch keeps rules at Microsoft only after you allow it.";
const NOT_YET: &str = "The mail service does not have this rule yet.";

/// What the services differ in.
struct Service {
    style: Style,
    /// Why the service cannot run a rule.
    refusal: fn(&Rule) -> Option<&'static str>,
    tidy: fn(Rule) -> Rule,
    /// Its rules have a name and can be switched off.
    full: bool,
    /// Changing rules there can cost the person other rules: Microsoft says that its own tools remove some
    /// that Outlook for Windows keeps. So InWatch changes nothing there before the person agrees.
    asks: bool,
}
fn service(provider: &str) -> Service {
    match provider {
        "google" => Service { style: Style::Words, refusal: google::rules::refusal, tidy: Rule::tidy, full: false, asks: false },
        "microsoft" => {
            Service { style: Style::Letters, refusal: microsoft::rules::refusal, tidy: microsoft::rules::tidy, full: true, asks: true }
        }
        _ => Service {
            style: Style::Letters,
            refusal: |_| Some("This mail service has no rules of its own that InWatch can use."),
            tidy: Rule::tidy,
            full: false,
            asks: false,
        },
    }
}
impl Service {
    /// Whether InWatch may change rules there.
    fn open(&self, agreed: Option<bool>) -> bool {
        !self.asks || agreed == Some(true)
    }
    /// What the service should have for this rule.
    fn wanted(&self, r: &Rule) -> Option<Rule> {
        match (self.refusal)(r) {
            Some(_) => None,
            None if self.full => Some(r.clone()),
            None => r.enabled.then(|| Rule { name: String::new(), ..r.clone() }),
        }
    }
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("plain data")
}

/// One row of the table.
struct Row {
    id: i64,
    rule: Rule,
    strange: bool,
    remote_id: Option<String>,
    remote: Option<Rule>,
    refused: Option<Rule>,
    problem: Option<String>,
    here: bool,
}
fn rows(db: &Connection, account: i64) -> rusqlite::Result<Vec<Row>> {
    let read = |s: Option<String>| s.and_then(|s| serde_json::from_str(&s).ok());
    let mut s = db.prepare_cached(
        "SELECT id, rule, foreign_rule, remote_id, remote, refused, problem, here FROM rule WHERE account = ? ORDER BY id",
    )?;
    s.query_map([account], |r| {
        Ok(Row {
            id: r.get(0)?,
            rule: read(r.get(1)?).unwrap_or_default(),
            strange: r.get(2)?,
            remote_id: r.get(3)?,
            remote: read(r.get(4)?),
            refused: read(r.get(5)?),
            problem: r.get(6)?,
            here: r.get(7)?,
        })
    })?
    .collect()
}
fn provider_of(db: &Connection, account: i64) -> rusqlite::Result<String> {
    db.prepare_cached("SELECT provider FROM account WHERE id = ?")?.query_row([account], |r| r.get(0))
}
fn is_denied(db: &Connection, account: i64) -> rusqlite::Result<bool> {
    let q = "SELECT EXISTS(SELECT 1 FROM rule_service WHERE account = ? AND denied = 1)";
    db.prepare_cached(q)?.query_row([account], |r| r.get(0))
}

fn agreed(db: &Connection, account: i64) -> rusqlite::Result<Option<bool>> {
    let q = "SELECT agreed FROM rule_service WHERE account = ?";
    Ok(db.prepare_cached(q)?.query_row([account], |r| r.get(0)).optional()?.flatten())
}
fn is_there(db: &Connection, rule: i64) -> rusqlite::Result<bool> {
    let q = "SELECT EXISTS(SELECT 1 FROM rule WHERE id = ? AND remote_id IS NOT NULL)";
    db.prepare_cached(q)?.query_row([rule], |r| r.get(0))
}

/// Some services date mail in whole seconds.
fn this_second() -> i64 {
    now_ms() / 1000 * 1000
}

/// Decides again which rules InWatch runs. Every change to the table ends with this.
fn settle(tx: &Transaction, account: i64) -> Result<()> {
    let s = service(&provider_of(tx, account)?);
    for r in rows(tx, account)? {
        let wanted = s.wanted(&r.rule);
        let there = r.remote_id.is_some() && r.remote == wanted;
        let refused = wanted.is_some() && r.refused == wanted;
        let here = r.rule.enabled && !r.strange && !refused && !(wanted.is_some() && there);
        if here != r.here {
            tx.prepare_cached("UPDATE rule SET here = ?1, starts = CASE WHEN ?1 THEN ?2 ELSE starts END WHERE id = ?3")?
                .execute(params![here, this_second(), r.id])?;
        }
    }
    Ok(())
}
fn leave(tx: &Transaction, account: i64, remote_id: Option<&str>) -> Result<()> {
    if let Some(r) = remote_id {
        tx.prepare_cached("INSERT OR IGNORE INTO rule_leftover VALUES(?, ?)")?.execute(params![account, r])?;
    }
    Ok(())
}

impl Store {
    /// The rules of one account, in the order in which they apply.
    pub fn rules(&self, account: i64) -> Result<Vec<SavedRule>> {
        let db = self.r();
        let s = service(&provider_of(&db, account)?);
        let waits = match () {
            () if is_denied(&db, account)? => NOT_ALLOWED,
            () if !s.open(agreed(&db, account)?) => NOT_AGREED,
            () => NOT_YET,
        };
        let runs = |r: &Row| {
            if r.here {
                let why = (s.refusal)(&r.rule).unwrap_or(waits);
                Runs::Here(why.into())
            } else if r.rule.enabled && r.remote_id.is_some() {
                Runs::AtService
            } else {
                Runs::Nowhere
            }
        };
        let l = rows(&db, account)?.into_iter();
        Ok(l.map(|r| SavedRule { id: r.id, account, runs: runs(&r), editable: !r.strange, problem: r.problem, rule: r.rule }).collect())
    }

    /// Saves a new rule, or a changed one. It works from this moment on. The error is for the person to correct.
    pub fn save_rule(&self, id: Option<i64>, account: i64, rule: Rule) -> Result<std::result::Result<i64, String>> {
        let mut db = self.w();
        let tx = db.transaction()?;
        let s = service(&provider_of(&tx, account)?);
        let rule = (s.tidy)(rule);
        if let Some(p) = rule.problem(s.style) {
            return Ok(Err(p.into()));
        }
        let id = match id {
            Some(id) if is_there(&tx, id)? && !s.open(agreed(&tx, account)?) => return Ok(Err(NOT_AGREED.into())),
            Some(id) => {
                // Text changed under a running rule must not reach back to older mail.
                let n = tx.execute(
                    "UPDATE rule SET rule = ?1, refused = NULL, problem = NULL, starts = ?2 WHERE id = ?3 AND account = ?4 AND foreign_rule = 0",
                    params![json(&rule), this_second(), id, account],
                )?;
                if n == 0 {
                    return Ok(Err("This rule was deleted, or InWatch cannot change it.".into()));
                }
                id
            }
            None => {
                tx.execute("INSERT INTO rule(account, rule) VALUES(?, ?)", params![account, json(&rule)])?;
                tx.last_insert_rowid()
            }
        };
        settle(&tx, account)?;
        tx.commit()?;
        drop(db);
        self.rules_changed.send_replace(());
        Ok(Ok(id))
    }
    /// Where a rule would run if it were saved now, or why it cannot be saved. It changes nothing.
    pub fn rule_place(&self, account: i64, rule: &Rule) -> Result<std::result::Result<Runs, String>> {
        let db = self.r();
        let s = service(&provider_of(&db, account)?);
        let rule = (s.tidy)(rule.clone());
        if let Some(p) = rule.problem(s.style) {
            return Ok(Err(p.into()));
        }
        Ok(Ok(match (s.refusal)(&rule) {
            _ if !rule.enabled => Runs::Nowhere,
            Some(why) => Runs::Here(why.into()),
            None if is_denied(&db, account)? => Runs::Here(NOT_ALLOWED.into()),
            None if !s.open(agreed(&db, account)?) => Runs::Here(NOT_AGREED.into()),
            None => Runs::AtService,
        }))
    }
    /// What to ask before saving `rule` in place of `id`, or before deleting `id` if there is no rule.
    pub fn rule_question(&self, account: i64, id: Option<i64>, rule: Option<&Rule>) -> Result<Question> {
        let db = self.r();
        let s = service(&provider_of(&db, account)?);
        let agreed = agreed(&db, account)?;
        if s.open(agreed) {
            return Ok(Question::None);
        }
        if let Some(id) = id
            && is_there(&db, id)?
        {
            return Ok(Question::There);
        }
        let could = rule.is_some_and(|r| s.wanted(&(s.tidy)(r.clone())).is_some());
        Ok(if could && agreed.is_none() && !is_denied(&db, account)? { Question::Where } else { Question::None })
    }
    /// Whether rules stay in InWatch only because the person has not agreed to keep them at the service.
    pub fn rules_held_back(&self, account: i64) -> Result<bool> {
        let db = self.r();
        let s = service(&provider_of(&db, account)?);
        if s.open(agreed(&db, account)?) || is_denied(&db, account)? {
            return Ok(false);
        }
        Ok(rows(&db, account)?.iter().any(|r| r.remote_id.is_none() && s.wanted(&r.rule).is_some()))
    }
    /// The person's answer for this account. A yes stays, because rules are at the service from then on.
    pub fn answer_rules(&self, account: i64, yes: bool) -> Result<()> {
        let q = "INSERT INTO rule_service(account, agreed) VALUES(?1, ?2)
            ON CONFLICT(account) DO UPDATE SET agreed = max(coalesce(agreed, 0), ?2)";
        self.w().execute(q, params![account, yes])?;
        self.rules_changed.send_replace(());
        Ok(())
    }
    /// The error is for the person: a rule at the service needs their yes first.
    pub fn delete_rule(&self, id: i64) -> Result<std::result::Result<(), String>> {
        let mut db = self.w();
        let tx = db.transaction()?;
        let account: Option<i64> = tx.query_row("SELECT account FROM rule WHERE id = ?", [id], |r| r.get(0)).optional()?;
        if let Some(a) = account
            && is_there(&tx, id)?
            && !service(&provider_of(&tx, a)?).open(agreed(&tx, a)?)
        {
            return Ok(Err(NOT_AGREED.into()));
        }
        let old: Option<(i64, Option<String>)> =
            tx.query_row("DELETE FROM rule WHERE id = ? RETURNING account, remote_id", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if let Some((account, remote)) = old {
            leave(&tx, account, remote.as_deref())?;
        }
        tx.commit()?;
        drop(db);
        self.rules_changed.send_replace(());
        Ok(Ok(()))
    }
    /// Why the service's rules cannot be read or changed right now, if so.
    pub fn rules_problem(&self, account: i64) -> Result<Option<String>> {
        let q = "SELECT CASE WHEN denied THEN ?2 ELSE problem END FROM rule_service WHERE account = ?1";
        Ok(self.r().prepare_cached(q)?.query_row(params![account, NOT_ALLOWED], |r| r.get(0)).optional()?.flatten())
    }

    /// Messages in the inbox that a rule fits, newest first. To apply the rule to them, pass them to
    /// [`Store::change`], which can be undone.
    pub fn rule_matches(&self, account: i64, rule: &Rule) -> Result<Vec<i64>> {
        let db = self.s();
        let s = service(&provider_of(&db, account)?);
        let rule = (s.tidy)(rule.clone());
        if rule.problem(s.style).is_some() {
            return Ok(vec![]);
        }
        let mut all: Vec<i64> = db
            .prepare_cached(
                "SELECT x.message FROM label l CROSS JOIN membership x ON x.label = l.id
                 WHERE l.account = ?1 AND l.remote_id = 'INBOX' AND NOT EXISTS(SELECT 1 FROM membership y JOIN label a ON a.id = y.label
                    WHERE y.message = x.message AND a.remote_id IN ('SPAM', 'TRASH')) ORDER BY x.date DESC, x.message DESC",
            )?
            .query_map([account], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if let Some(some) = suggested(&db, account, &rule, s.style)? {
            all.retain(|m| some.contains(m));
        }
        let mut out = vec![];
        for m in all {
            // Without its text a message is not certain to fit, so it is left alone.
            if facts(&db, m)?.is_some_and(|f| fits(&rule.when, s.style, &f) == Some(true)) {
                out.push(m);
            }
        }
        Ok(out)
    }

    // ---- For the worker that talks to the service ----

    fn rule_plan(&self, account: i64, remote: &[Remote]) -> Result<Vec<Step>> {
        let db = self.w_sync();
        let s = service(&provider_of(&db, account)?);
        let local: Vec<Local> = rows(&db, account)?
            .into_iter()
            .map(|r| {
                let wanted = if r.strange { None } else { s.wanted(&r.rule) };
                Local { id: r.id, refused: wanted.is_some() && r.refused == wanted, wanted, remote: r.remote_id.map(|id| (id, r.remote)) }
            })
            .collect();
        let leftover: Vec<String> = db
            .prepare_cached("SELECT remote_id FROM rule_leftover WHERE account = ?")?
            .query_map([account], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut steps = plan(&local, remote, &leftover);
        if !s.open(agreed(&db, account)?) {
            // Rules made there still show up here.
            steps.retain(|s| !matches!(s, Step::Create { .. } | Step::Withdraw(_) | Step::Delete(_)));
        }
        Ok(steps)
    }
    fn rule_write<T>(&self, account: i64, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut db = self.w_sync();
        let tx = db.transaction()?;
        let out = f(&tx)?;
        settle(&tx, account)?;
        tx.commit()?;
        Ok(out)
    }
    /// Takes over what the service says. `rule` is the one that it belongs to.
    fn rule_follow(&self, account: i64, rule: Option<i64>, to: &Remote) -> Result<()> {
        self.rule_write(account, |tx| {
            let old: Option<(Option<String>, String)> = tx
                .query_row("SELECT remote_id, rule FROM rule WHERE id = ?", [rule], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if rule.is_some() && old.is_none() {
                return Ok(()); // Deleted here a moment ago. The next look finds it at the service.
            }
            tx.execute("DELETE FROM rule_leftover WHERE account = ? AND remote_id = ?", params![account, to.id])?;
            let named: Option<Rule> = old.as_ref().and_then(|o| serde_json::from_str(&o.1).ok());
            let mut now = to.rule.clone().unwrap_or(Rule { name: to.name.clone(), enabled: to.enabled, ..Default::default() });
            if now.name.is_empty() {
                now.name = named.map(|r| r.name).unwrap_or_default();
            }
            let (strange, remote) = (to.rule.is_none(), to.rule.as_ref().map(json));
            match rule {
                Some(id) => {
                    let old = old.and_then(|o| o.0).filter(|o| *o != to.id);
                    leave(tx, account, old.as_deref())?;
                    let q = "UPDATE rule SET rule = ?, foreign_rule = ?, remote_id = ?, remote = ?, refused = NULL, problem = NULL WHERE id = ?";
                    tx.execute(q, params![json(&now), strange, to.id, remote, id])?;
                }
                None => {
                    let q = "INSERT OR IGNORE INTO rule(account, rule, foreign_rule, remote_id, remote) VALUES(?, ?, ?, ?, ?)";
                    tx.execute(q, params![account, json(&now), strange, to.id, remote])?;
                }
            }
            Ok(())
        })
    }
    fn rule_created(&self, account: i64, rule: i64, sent: &Rule, id: &str) -> Result<()> {
        self.rule_write(account, |tx| {
            let old: Option<Option<String>> = tx.query_row("SELECT remote_id FROM rule WHERE id = ?", [rule], |r| r.get(0)).optional()?;
            match old {
                // It was deleted here while the service was making it.
                None => leave(tx, account, Some(id)),
                Some(old) => {
                    leave(tx, account, old.as_deref())?;
                    let q = "UPDATE rule SET remote_id = ?, remote = ?, refused = NULL, problem = NULL WHERE id = ?";
                    tx.execute(q, params![id, json(sent), rule])?;
                    Ok(())
                }
            }
        })
    }
    fn rule_service_state(&self, account: i64, e: Option<&Error>) -> Result<()> {
        self.rule_write(account, |tx| {
            let denied = matches!(e, Some(Error::Denied(_) | Error::SignIn(_)));
            tx.execute(
                "INSERT INTO rule_service(account, denied, problem, last_ok) VALUES(?1, ?2, ?3, CASE WHEN ?3 IS NULL THEN ?4 END)
                 ON CONFLICT(account) DO UPDATE SET problem = ?3, last_ok = coalesce(excluded.last_ok, last_ok),
                    denied = CASE WHEN ?2 OR ?3 IS NULL THEN ?2 ELSE denied END",
                params![account, denied, e.map(|e| e.to_string()), now_ms()],
            )?;
            Ok(())
        })
    }

    // ---- For the worker that runs rules here ----

    /// Gives waiting messages their turn. Returns how many had it.
    pub fn run_rules(&self) -> Result<usize> {
        let waiting: Vec<(i64, i64, String, i64)> = {
            let db = self.w_sync();
            // Those without their text go last, so that they cannot hold up the others.
            let mut s = db.prepare_cached(
                "SELECT m.id, m.account, m.remote_id, m.date FROM rule_todo t CROSS JOIN message m ON m.id = t.message
                 WHERE m.stage > 0 ORDER BY m.stage DESC, m.id LIMIT 200",
            )?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let mut done = 0;
        type Known = (i64, Style, Vec<(Row, i64)>);
        let mut known: Option<Known> = None;
        for (message, account, remote_id, date) in waiting {
            let wanted = {
                let db = self.w_sync();
                if known.as_ref().is_none_or(|k| k.0 != account) {
                    let mut l = vec![];
                    for r in rows(&db, account)?.into_iter().filter(|r| !r.strange) {
                        let starts = db.prepare_cached("SELECT starts FROM rule WHERE id = ?")?.query_row([r.id], |x| x.get(0))?;
                        l.push((r, starts));
                    }
                    known = Some((account, service(&provider_of(&db, account)?).style, l));
                }
                let (_, style, l) = known.as_ref().expect("just set");
                let q = "SELECT total(l.remote_id = 'INBOX') > 0 AND total(l.remote_id IN ('SPAM', 'TRASH')) = 0
                    FROM membership x JOIN label l ON l.id = x.label WHERE x.message = ?";
                if !db.prepare_cached(q)?.query_row([message], |r| r.get(0))? {
                    Some(vec![]) // Someone was faster.
                } else if let Some(f) = facts(&db, message)? {
                    decide(l.iter().map(|(r, starts)| (&r.rule, r.here && *starts <= date)), *style, &f)
                } else {
                    Some(vec![])
                }
            };
            let Some(wanted) = wanted else { continue };
            let pick = |on: bool| wanted.iter().filter(|w| w.1 == on).map(|w| w.0.as_str()).collect::<Vec<_>>();
            if !wanted.is_empty() {
                self.change(&[message], &pick(true), &pick(false))?;
            }
            let mut db = self.w_sync();
            let tx = db.transaction()?;
            // The rule may have moved it, which can give it another ID.
            tx.prepare_cached("INSERT OR IGNORE INTO rule_done SELECT ?1, coalesce((SELECT remote_id FROM message WHERE id = ?3), ?2)")?
                .execute(params![account, remote_id, message])?;
            tx.prepare_cached("DELETE FROM rule_todo WHERE message = ?")?.execute([message])?;
            tx.commit()?;
            done += 1;
        }
        Ok(done)
    }
}

fn facts(db: &Connection, message: i64) -> rusqlite::Result<Option<Facts>> {
    let q = "SELECT coalesce(m.sender, ''), coalesce(m.recipients, ''), coalesce(m.subject, ''), m.stage = 2, c.text, c.html,
            EXISTS(SELECT 1 FROM attachment a WHERE a.message = m.id AND (a.content_id IS NULL OR a.mime NOT LIKE 'image/%'))
        FROM message m LEFT JOIN content c ON c.message = m.id WHERE m.id = ?";
    db.prepare_cached(q)?
        .query_row([message], |r| {
            let (text, html): (Option<String>, Option<String>) = (r.get(4)?, r.get(5)?);
            let content = r.get::<_, bool>(3)?.then(|| fold(&readable(text.as_deref(), html.as_deref())));
            Ok(Facts {
                sender: fold(&r.get::<_, String>(0)?),
                recipients: fold(&r.get::<_, String>(1)?),
                subject: fold(&r.get::<_, String>(2)?),
                content: content.map(|c| Ok::<_, rusqlite::Error>((c, r.get(6)?))).transpose()?,
            })
        })
        .optional()
}

/// The only messages that can fit a rule, from the search index. Nothing if the index cannot help.
fn suggested(db: &Connection, account: i64, r: &Rule, style: Style) -> Result<Option<std::collections::HashSet<i64>>> {
    let waiting: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM search_todo WHERE account = ?)", [account], |r| r.get(0))?;
    let w = &r.when;
    let Some(l) = [&w.from, &w.to, &w.subject, &w.words].into_iter().find(|l| !l.is_empty()) else { return Ok(None) };
    let terms: Vec<Term> = l.iter().filter_map(|s| term(style, s)).collect();
    if waiting {
        return Ok(None);
    }
    crate::search::holding_any(db, &terms)
}

#[derive(Clone, Debug)]
pub struct Config {
    /// How often to look for rules that were changed elsewhere.
    pub every: Duration,
    /// First wait after a failed attempt. It doubles each time.
    pub retry: Duration,
    pub retry_most: Duration,
}
impl Default for Config {
    fn default() -> Self {
        Config { every: Duration::from_secs(600), retry: Duration::from_secs(5), retry_most: Duration::from_secs(600) }
    }
}

/// Keeps one account's rules the same here and at the service. Dropping it stops the work, which continues next time.
pub struct RuleSync {
    _job: StopOnDrop,
}
impl RuleSync {
    pub fn start<R: RuleProvider>(store: Arc<Store>, account: i64, provider: R, cfg: Config) -> Self {
        let p = Arc::new(provider);
        RuleSync {
            _job: StopOnDrop(tokio::spawn(async move {
                loop {
                    // Ends only by crashing. Everything it needs to continue is in the database.
                    let mut h = StopOnDrop(tokio::spawn(keep_same(store.clone(), account, p.clone(), cfg.clone())));
                    let _ = (&mut h.0).await;
                    tokio::time::sleep(cfg.retry).await;
                }
            })),
        }
    }
}

async fn keep_same<R: RuleProvider>(st: Arc<Store>, account: i64, p: Arc<R>, cfg: Config) {
    let mut changed = st.rules_changed.subscribe();
    let mut wait = cfg.retry;
    loop {
        changed.mark_unchanged();
        let r = one_round(&st, account, &*p).await;
        let _ = st.rule_service_state(account, r.as_ref().err());
        let pause = match r {
            Ok(true) => continue,
            Ok(false) | Err(Error::Denied(_) | Error::SignIn(_)) => {
                wait = cfg.retry;
                cfg.every
            }
            Err(_) => {
                let now = wait;
                wait = (wait * 2).min(cfg.retry_most);
                now
            }
        };
        tokio::select! {
            _ = changed.changed() => {}
            () = tokio::time::sleep(pause) => {}
        }
    }
}

/// Compares once and does what is missing. Returns whether it did anything, so that another look is due.
async fn one_round<R: RuleProvider>(st: &Store, account: i64, p: &R) -> std::result::Result<bool, Error> {
    let db = |e: StoreError| Error::Offline(e.to_string());
    let remote = p.rules().await?;
    let steps = st.rule_plan(account, &remote).map_err(db)?;
    let any = !steps.is_empty();
    for step in steps {
        match step {
            Step::Import(r) => st.rule_follow(account, None, &r).map_err(db)?,
            Step::Link { rule, to } | Step::Follow { rule, to } => st.rule_follow(account, Some(rule), &to).map_err(db)?,
            Step::Forget(id) => {
                st.rule_write(account, |tx| Ok(tx.execute("DELETE FROM rule WHERE id = ?", [id]).map(drop)?)).map_err(db)?;
            }
            Step::Withdraw(id) => {
                let f = |tx: &Transaction| {
                    let q = "SELECT remote_id FROM rule WHERE id = ?";
                    let old: Option<String> = tx.query_row(q, [id], |r| r.get(0)).optional()?.flatten();
                    leave(tx, account, old.as_deref())?;
                    tx.execute("UPDATE rule SET remote_id = NULL, remote = NULL WHERE id = ?", [id])?;
                    Ok(())
                };
                st.rule_write(account, f).map_err(db)?;
            }
            Step::Create { rule, wanted } => {
                let old = st.rule_remote_id(rule).map_err(db)?;
                match p.create_rule(&wanted, old.as_deref()).await {
                    Ok(id) => st.rule_created(account, rule, &wanted, &id).map_err(db)?,
                    Err(Error::Refused(why)) => {
                        let f = |tx: &Transaction| {
                            tx.execute("UPDATE rule SET refused = ?, problem = ? WHERE id = ?", params![json(&wanted), why, rule])?;
                            Ok(())
                        };
                        st.rule_write(account, f).map_err(db)?;
                    }
                    Err(e) => return Err(e),
                }
            }
            Step::Delete(id) => {
                match p.delete_rule(&id).await {
                    Ok(()) | Err(Error::NotFound) => {}
                    Err(e) => return Err(e),
                }
                let q = "DELETE FROM rule_leftover WHERE account = ? AND remote_id = ?";
                st.rule_write(account, |tx| Ok(tx.execute(q, params![account, id]).map(drop)?)).map_err(db)?;
            }
        }
    }
    Ok(any)
}
impl Store {
    fn rule_remote_id(&self, rule: i64) -> Result<Option<String>> {
        Ok(self.w_sync().query_row("SELECT remote_id FROM rule WHERE id = ?", [rule], |r| r.get(0)).optional()?.flatten())
    }
}

/// Runs InWatch's own rules for all accounts. Dropping it stops the work, which continues next time.
pub struct RuleRunner {
    _job: StopOnDrop,
}
impl RuleRunner {
    /// `pause` is the wait between looks for new messages.
    pub fn start(store: Arc<Store>, pause: Duration) -> Self {
        RuleRunner {
            _job: StopOnDrop(tokio::spawn(async move {
                loop {
                    let st = store.clone();
                    let _ = tokio::task::spawn_blocking(move || st.run_rules()).await;
                    tokio::time::sleep(pause).await;
                }
            })),
        }
    }
}
