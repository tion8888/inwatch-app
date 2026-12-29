//! Search, rules and snooze for the app.
use crate::{Change, Core, CoreError, Res, failed};
use inwatch_core::{
    links,
    rule_work::{Question, RuleRunner, Runs},
    rules, search,
    snooze::Alarm,
    store::Store,
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

/// Work that goes on in the background for all accounts.
pub(crate) struct Workers {
    _index: search::Indexer,
    _rules: RuleRunner,
    _alarm: Alarm,
}
impl Workers {
    /// Call it inside the Tokio runtime.
    pub fn start(st: &Arc<Store>) -> Self {
        Workers {
            _index: search::Indexer::start(st.clone(), Duration::from_secs(1)),
            _rules: RuleRunner::start(st.clone(), Duration::from_secs(1)),
            _alarm: Alarm::start(st.clone(), Duration::from_secs(10)),
        }
    }
}

// ---- Search ----

/// Everything given has to fit. Times are milliseconds since 1970.
#[derive(Clone, uniffi::Record)]
pub struct SearchQuery {
    /// Words and parts of words, and exact phrases in quotation marks.
    pub text: String,
    /// Nothing means every account.
    pub account: Option<i64>,
    /// Nothing means all mail except spam, trash and drafts.
    pub label: Option<String>,
    /// Parts of the sender's name or address.
    pub from: String,
    /// The same for anyone in To and Cc.
    pub to: String,
    /// From this moment on.
    pub since: Option<i64>,
    /// Up to but not including this moment.
    pub before: Option<i64>,
    pub with_files: bool,
    pub unread: bool,
    pub flagged: bool,
}
impl From<SearchQuery> for search::Search {
    fn from(q: SearchQuery) -> Self {
        let SearchQuery { text, account, label, from, to, since, before, with_files, unread, flagged } = q;
        search::Search { text, account, label, from, to, after: since, before, with_files, unread, flagged }
    }
}

/// A stretch of text. Highlight it if it is a hit.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Piece {
    pub text: String,
    pub hit: bool,
}
fn pieces(l: Vec<search::Piece>) -> Vec<Piece> {
    l.into_iter().map(|p| Piece { text: p.text, hit: p.hit }).collect()
}

#[derive(uniffi::Record)]
pub struct SearchHit {
    pub message: i64,
    pub account: i64,
    pub date: i64,
    /// The attachment in which something was found, if it is not in the message itself.
    pub file: Option<i64>,
    pub file_name: Option<String>,
    /// Counted from 1, where the file has pages.
    pub file_page: Option<u32>,
    pub excerpt: Vec<Piece>,
}

#[derive(uniffi::Record)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    /// Pass it to `search` for the next page. Nothing when there is no more.
    pub next: Option<i64>,
}

/// What a search in one account cannot find yet. For each kind, everything newer than its date is complete.
#[derive(uniffi::Record)]
pub struct Unsearched {
    pub account: i64,
    pub complete: bool,
    /// Messages of which nothing has arrived.
    pub unknown: i64,
    /// Messages found only by subject and people so far.
    pub without_text: i64,
    pub without_text_until: Option<i64>,
    /// How many of those are older than what stays on this device. Their text does not come by itself, so
    /// only the service can search it.
    #[uniffi(default = 0)]
    pub older: i64,
    pub to_index: i64,
    pub to_index_until: Option<i64>,
    /// Attachments that have not been read yet.
    pub files: i64,
    pub files_until: Option<i64>,
    /// Attachments whose text could not be read, or only in part.
    pub unreadable_files: i64,
}

#[derive(uniffi::Record)]
pub struct ServiceProblem {
    pub account: i64,
    pub reason: String,
}
#[derive(uniffi::Record)]
pub struct ServiceFound {
    /// Newest first. Their text may still be on its way.
    pub messages: Vec<i64>,
    pub problems: Vec<ServiceProblem>,
}

/// Marks what a search found in any other text, such as a subject or a name.
#[uniffi::export]
pub fn mark_hits(typed: String, text: String) -> Vec<Piece> {
    pieces(search::mark(&typed, &text))
}

/// A link whose text names another place than the one it opens.
#[derive(uniffi::Record)]
pub struct LinkMismatch {
    pub says: String,
    pub leads_to: String,
}
/// What to warn of before a link opens, going by its text and its address.
#[uniffi::export]
pub fn link_mismatch(text: String, address: String) -> Option<LinkMismatch> {
    links::mismatch(&text, &address).map(|m| LinkMismatch { says: m.says, leads_to: m.leads_to })
}

#[uniffi::export]
impl Core {
    /// A page of results, newest first, from what is on this computer. Call it away from the main thread.
    /// A newer call ends an older one that is still running, which then returns nothing.
    pub fn search(&self, query: SearchQuery, after: Option<i64>, most: u32) -> Res<Option<SearchPage>> {
        let ticket = self.searches.fetch_add(1, Ordering::Relaxed) + 1;
        let wanted = || self.searches.load(Ordering::Relaxed) == ticket;
        if !wanted() {
            return Ok(None);
        }
        let f = self.store.search(&query.into(), after, most as usize, wanted)?;
        if !wanted() {
            return Ok(None);
        }
        let hits = f.hits.into_iter().map(|h| {
            let (file, file_name, file_page) = h.file.map_or((None, None, None), |f| (Some(f.attachment), Some(f.name), f.page));
            SearchHit { message: h.message, account: h.account, date: h.date, file, file_name, file_page, excerpt: pieces(h.excerpt) }
        });
        Ok(Some(SearchPage { hits: hits.collect(), next: f.next }))
    }
    pub fn unsearched(&self, account: Option<i64>) -> Res<Vec<Unsearched>> {
        let l = self.store.unsearched(account)?.into_iter();
        Ok(l.map(|u| Unsearched {
            account: u.account,
            complete: u.is_complete(),
            unknown: u.unknown,
            without_text: u.without_text,
            without_text_until: u.without_text_until,
            older: u.older,
            to_index: u.to_index,
            to_index_until: u.to_index_until,
            files: u.files,
            files_until: u.files_until,
            unreadable_files: u.unreadable_files,
        })
        .collect())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Core {
    /// Lets the mail services search as well, for mail that is not complete on this computer yet. They find
    /// only whole words. The messages it returns can be shown like any others.
    pub async fn search_at_service(&self, query: SearchQuery, most: u32) -> Res<ServiceFound> {
        let q: search::Search = query.into();
        let sessions: Vec<_> = {
            let s = self.sessions.lock().unwrap();
            s.iter().filter(|(a, _)| q.account.is_none_or(|x| x == **a)).map(|(a, s)| (*a, s.clone())).collect()
        };
        let asked: Vec<_> = sessions
            .into_iter()
            .map(|(account, s)| {
                let q = q.clone();
                (account, self.runtime.spawn(async move { s.search(q, most as usize).await }))
            })
            .collect();
        let mut out = ServiceFound { messages: vec![], problems: vec![] };
        for (account, a) in asked {
            match a.await.map_err(failed)? {
                Ok(l) => out.messages.extend(l.unwrap_or_default()),
                Err(reason) => out.problems.push(ServiceProblem { account, reason }),
            }
        }
        let dates: std::collections::HashMap<i64, i64> =
            self.store.rows(&out.messages, None)?.into_iter().map(|r| (r.message, r.date)).collect();
        out.messages.sort_by_key(|m| std::cmp::Reverse(dates.get(m).copied()));
        out.messages.truncate(most as usize);
        Ok(out)
    }
}

// ---- Rules ----

/// A message has to fit every kind of condition that is not empty. Inside one list, one entry is enough.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct RuleConditions {
    pub from: Vec<String>,
    /// Anyone in To or Cc.
    pub to: Vec<String>,
    pub subject: Vec<String>,
    /// In the subject or the text.
    pub words: Vec<String>,
    pub with_files: bool,
}
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct MailRule {
    pub name: String,
    pub enabled: bool,
    pub when: RuleConditions,
    /// Labels to put on and to take off, the same as for `change`.
    pub add: Vec<String>,
    pub remove: Vec<String>,
    /// Later rules leave the message alone.
    pub stop: bool,
}
impl From<MailRule> for rules::Rule {
    fn from(r: MailRule) -> Self {
        let RuleConditions { from, to, subject, words, with_files } = r.when;
        let when = rules::Conditions { from, to, subject, words, with_files };
        rules::Rule { name: r.name, enabled: r.enabled, when, add: r.add, remove: r.remove, stop: r.stop }
    }
}
impl From<rules::Rule> for MailRule {
    fn from(r: rules::Rule) -> Self {
        let rules::Conditions { from, to, subject, words, with_files } = r.when;
        let when = RuleConditions { from, to, subject, words, with_files };
        MailRule { name: r.name, enabled: r.enabled, when, add: r.add, remove: r.remove, stop: r.stop }
    }
}
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum RuleRuns {
    /// At the mail service, also while InWatch is closed.
    AtService,
    /// In InWatch, only while it is open. The reason is written for the person.
    InInwatch { reason: String },
    /// It is off, or the service would not accept it.
    Nowhere,
}
impl From<Runs> for RuleRuns {
    fn from(r: Runs) -> Self {
        match r {
            Runs::AtService => RuleRuns::AtService,
            Runs::Here(reason) => RuleRuns::InInwatch { reason },
            Runs::Nowhere => RuleRuns::Nowhere,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Enum)]
pub enum RuleQuestion {
    None,
    /// The rule can be kept at the service or in InWatch.
    Where,
    /// The rule is at the service already, so it can only be changed there.
    There,
}
impl From<Question> for RuleQuestion {
    fn from(q: Question) -> Self {
        match q {
            Question::None => RuleQuestion::None,
            Question::Where => RuleQuestion::Where,
            Question::There => RuleQuestion::There,
        }
    }
}
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SavedRule {
    pub id: i64,
    pub account: i64,
    pub rule: MailRule,
    /// False for a rule made elsewhere that InWatch can only name and delete.
    pub editable: bool,
    pub runs: RuleRuns,
    pub problem: Option<String>,
}

#[uniffi::export]
impl Core {
    /// Includes the rules that were made at the mail service.
    pub fn rules(&self, account: i64) -> Res<Vec<SavedRule>> {
        let l = self.store.rules(account)?.into_iter();
        Ok(l.map(|r| SavedRule {
            id: r.id,
            account: r.account,
            rule: r.rule.into(),
            editable: r.editable,
            runs: r.runs.into(),
            problem: r.problem,
        })
        .collect())
    }
    /// Where a rule would run if it were saved now. An error says what is missing. It changes nothing.
    pub fn rule_place(&self, account: i64, rule: MailRule) -> Res<RuleRuns> {
        let place = self.store.rule_place(account, &rule.into())?;
        place.map(RuleRuns::from).map_err(|reason| CoreError::Correct { reason })
    }
    /// What to ask the person before `rule` takes the place of `id`, or before `id` is deleted if there is no
    /// rule. `answer_rules` takes the answer. Until then, saving a rule keeps it in InWatch, and one that is
    /// at the service cannot be changed.
    pub fn rule_question(&self, account: i64, id: Option<i64>, rule: Option<MailRule>) -> Res<RuleQuestion> {
        Ok(self.store.rule_question(account, id, rule.map(Into::into).as_ref())?.into())
    }
    /// Whether rules stay in InWatch only because the person has not agreed to keep them at the service.
    pub fn rules_held_back(&self, account: i64) -> Res<bool> {
        Ok(self.store.rules_held_back(account)?)
    }
    /// Whether rules of this account may be kept at the service. A yes stays.
    pub fn answer_rules(&self, account: i64, yes: bool) -> Res<()> {
        Ok(self.store.answer_rules(account, yes)?)
    }
    /// Why the rules at the mail service cannot be read or changed right now, if so.
    pub fn rules_problem(&self, account: i64) -> Res<Option<String>> {
        Ok(self.store.rules_problem(account)?)
    }
    /// Saves a new rule, or a changed one if there is an ID. It applies to mail that arrives from now on.
    pub fn save_rule(&self, id: Option<i64>, account: i64, rule: MailRule) -> Res<i64> {
        self.store.save_rule(id, account, rule.into())?.map_err(|reason| CoreError::Correct { reason })
    }
    pub fn delete_rule(&self, id: i64) -> Res<()> {
        self.store.delete_rule(id)?.map_err(|reason| CoreError::Correct { reason })
    }
    /// Messages in the inbox that a rule fits, newest first. It changes nothing. To apply the rule to them,
    /// pass them to `change`. Call it away from the main thread.
    pub fn rule_matches(&self, account: i64, rule: MailRule) -> Res<Vec<i64>> {
        Ok(self.store.rule_matches(account, &rule.into())?)
    }
}

// ---- Snooze ----

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Snoozed {
    pub message: i64,
    /// Milliseconds since 1970.
    pub until: i64,
}

#[uniffi::export]
impl Core {
    /// Takes messages out of the inbox until a moment, or changes that moment. Returns what to give `undo`.
    pub fn snooze(&self, messages: Vec<i64>, until: i64) -> Res<Vec<Change>> {
        let l = self.store.snooze(&messages, until)?.into_iter();
        Ok(l.map(|c| Change { message: c.message, label: c.label, on: c.on }).collect())
    }
    /// Brings snoozed messages back to the inbox now.
    pub fn wake(&self, messages: Vec<i64>) -> Res<()> {
        Ok(self.store.wake(&messages)?)
    }
    /// The next to come back first.
    pub fn snoozed(&self, account: Option<i64>) -> Res<Vec<Snoozed>> {
        Ok(self.store.snoozed(account)?.into_iter().map(|s| Snoozed { message: s.message, until: s.until }).collect())
    }
    /// Messages that came back to the inbox after this moment, with the moment for each. For notifications.
    pub fn woken(&self, since: i64) -> Res<Vec<Snoozed>> {
        Ok(self.store.woken(since)?.into_iter().map(|(message, until)| Snoozed { message, until }).collect())
    }
}
