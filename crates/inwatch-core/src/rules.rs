//! What a rule means, and how the rules here and at the mail service become the same. Nothing in this
//! file touches the database or the network, so it can be tested, and later proven, on its own.
use crate::text::{Term, fold};
use serde::{Deserialize, Serialize};

/// What a message must have. Different kinds of conditions must all fit. Inside one list, one is enough.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Conditions {
    pub from: Vec<String>,
    /// Anyone in To or Cc.
    pub to: Vec<String>,
    pub subject: Vec<String>,
    /// In the subject or the text.
    pub words: Vec<String>,
    pub with_files: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub name: String,
    pub enabled: bool,
    pub when: Conditions,
    /// Labels to put on and to take off, as in [`crate::store::Store::change`].
    pub add: Vec<String>,
    pub remove: Vec<String>,
    /// Later rules leave the message alone.
    pub stop: bool,
}

/// How a service compares text. InWatch does the same for its accounts, so that a preview is right and a
/// rule means the same wherever it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Whole words in this order. Gmail does this, and it also looks for words among the people.
    Words,
    /// These characters anywhere, also inside a word. Microsoft does this.
    Letters,
}

/// A message as rules see it. All text is folded, see [`fold`].
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub sender: String,
    pub recipients: String,
    pub subject: String,
    /// The text and whether there are attachments. Nothing until they have arrived.
    pub content: Option<(String, bool)>,
}

pub fn term(style: Style, s: &str) -> Option<Term> {
    match style {
        Style::Words => Term::phrase(s),
        Style::Letters => Some(fold(s).trim().to_string()).filter(|s| !s.is_empty()).map(Term::Part),
    }
}

/// Whether a message fits. Nothing if that depends on content that has not arrived.
pub fn fits(when: &Conditions, style: Style, m: &Facts) -> Option<bool> {
    let any =
        |l: &[String], places: &[&str]| l.is_empty() || l.iter().filter_map(|s| term(style, s)).any(|t| places.iter().any(|p| t.is_in(p)));
    if !any(&when.from, &[&m.sender]) || !any(&when.to, &[&m.recipients]) || !any(&when.subject, &[&m.subject]) {
        return Some(false);
    }
    let early: &[&str] = if style == Style::Words { &[&m.subject, &m.sender, &m.recipients] } else { &[&m.subject] };
    let words = any(&when.words, early);
    match &m.content {
        _ if words && !when.with_files => Some(true),
        None => None,
        Some((text, files)) => Some((words || any(&when.words, &[text])) && (*files || !when.with_files)),
    }
}

impl Rule {
    /// The same rule in the one form in which rules are compared.
    pub fn tidy(mut self) -> Self {
        let clean = |l: &mut Vec<String>| {
            for s in l.iter_mut() {
                *s = s.split_whitespace().collect::<Vec<_>>().join(" ");
            }
            l.retain(|s| !s.is_empty());
            l.sort();
            l.dedup();
        };
        let w = &mut self.when;
        [&mut w.from, &mut w.to, &mut w.subject, &mut w.words, &mut self.add, &mut self.remove].into_iter().for_each(clean);
        self.remove.retain(|l| !self.add.contains(l));
        self.name = self.name.trim().into();
        self
    }
    /// Why this cannot be a rule at all.
    pub fn problem(&self, style: Style) -> Option<&'static str> {
        let w = &self.when;
        let mut all = [&w.from, &w.to, &w.subject, &w.words].into_iter().flatten();
        if w == &Conditions::default() {
            // It would act on every message.
            Some("Choose at least one condition.")
        } else if self.add.is_empty() && self.remove.is_empty() {
            Some("Choose at least one action.")
        } else if all.any(|s| term(style, s).is_none()) {
            Some("A condition needs at least one letter or digit.")
        } else if [&w.from, &w.to, &w.subject, &w.words].iter().flat_map(|l| l.iter()).any(|s| s.contains('"')) {
            Some("A condition cannot contain quotation marks.")
        } else {
            None
        }
    }
    /// Whether two rules do the same, whatever they are called.
    pub fn same_effect(&self, o: &Rule) -> bool {
        (self.enabled, &self.when, &self.add, &self.remove, self.stop) == (o.enabled, &o.when, &o.add, &o.remove, o.stop)
    }
}

/// What a message's rules want done: labels to put on and to take off, the later rule winning. The second
/// value of each rule says whether InWatch acts for it. The service acts for the others, but they can still
/// stop those that follow. Nothing comes back while the content that decides it is missing.
pub fn decide<'a>(rules: impl IntoIterator<Item = (&'a Rule, bool)>, style: Style, m: &Facts) -> Option<Vec<(String, bool)>> {
    let mut out: Vec<(String, bool)> = vec![];
    for (r, here) in rules.into_iter().filter(|r| r.0.enabled) {
        if !here && !r.stop {
            continue;
        }
        if !fits(&r.when, style, m)? {
            continue;
        }
        if here {
            for (l, on) in r.remove.iter().map(|l| (l, false)).chain(r.add.iter().map(|l| (l, true))) {
                out.retain(|o| o.0 != *l);
                out.push((l.clone(), on));
            }
        }
        if r.stop {
            break;
        }
    }
    Some(out)
}

// ---- Keeping both sides the same ----

/// A rule as InWatch keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub id: i64,
    /// What the service should have. Nothing if the rule runs in InWatch, or is off where a service has no switch.
    pub wanted: Option<Rule>,
    /// What the service had when InWatch last looked. The rule is missing if InWatch cannot express it.
    pub remote: Option<(String, Option<Rule>)>,
    /// The service would not take it. It waits for the person to change it.
    pub refused: bool,
}
/// A rule at the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub id: String,
    /// What to show for it if the rule is missing.
    pub name: String,
    /// Missing if it does something that InWatch has no words for. It can still be shown and deleted.
    pub rule: Option<Rule>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// This rule at the service has no counterpart here yet.
    Import(Remote),
    /// The service already has what the local rule wants. An answer got lost, or someone made the same rule.
    Link { rule: i64, to: Remote },
    /// It was changed elsewhere.
    Follow { rule: i64, to: Remote },
    /// It was deleted elsewhere.
    Forget(i64),
    /// Make this at the service, and only then remove what was there before.
    Create { rule: i64, wanted: Rule },
    /// The rule no longer belongs at the service.
    Withdraw(i64),
    /// Delete this at the service.
    Delete(String),
}

/// What has to happen next. `leftover` are rules that InWatch has given up but that may still be at the service.
///
/// A change made here wins over one made elsewhere at the same time. Nothing at the service is deleted
/// unless it is in `leftover`.
pub fn plan(local: &[Local], remote: &[Remote], leftover: &[String]) -> Vec<Step> {
    let mut steps = vec![];
    // One that InWatch has given up is taken back if it is wanted again. Gmail would not make a second one.
    let mut free: Vec<&Remote> = remote.iter().filter(|r| !local.iter().any(|l| l.remote.as_ref().is_some_and(|x| x.0 == r.id))).collect();
    for l in local {
        let there = l.remote.as_ref().and_then(|(id, _)| remote.iter().find(|r| r.id == *id));
        let was = l.remote.as_ref().map(|(_, r)| r);
        let edited_here = was.is_some_and(|w| *w != l.wanted);
        match (&l.remote, there) {
            (Some(_), None) if !edited_here => {
                steps.push(Step::Forget(l.id));
                continue;
            }
            (Some((_, was)), Some(r)) if !edited_here => {
                if r.rule != *was {
                    steps.push(Step::Follow { rule: l.id, to: r.clone() });
                }
                continue;
            }
            _ => {}
        }
        match &l.wanted {
            None if l.remote.is_some() => steps.push(Step::Withdraw(l.id)),
            None => {}
            Some(_) if l.refused => {}
            Some(w) => match free.iter().position(|r| r.rule.as_ref().is_some_and(|r| r.same_effect(w))) {
                Some(i) => steps.push(Step::Link { rule: l.id, to: free.remove(i).clone() }),
                None => steps.push(Step::Create { rule: l.id, wanted: w.clone() }),
            },
        }
    }
    steps.extend(free.into_iter().filter(|r| !leftover.contains(&r.id)).map(|r| Step::Import(r.clone())));
    let back = |id: &String| steps.iter().any(|s| matches!(s, Step::Link { to, .. } if to.id == *id));
    let gone: Vec<Step> = leftover.iter().filter(|id| !back(id)).map(|id| Step::Delete(id.clone())).collect();
    steps.extend(gone);
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(l: &[&str]) -> Vec<String> {
        l.iter().map(|x| x.to_string()).collect()
    }
    fn rule(from: &str, add: &str) -> Rule {
        Rule {
            name: from.into(),
            enabled: true,
            when: Conditions { from: s(&[from]), ..Default::default() },
            add: s(&[add]),
            ..Default::default()
        }
    }

    #[test]
    fn kinds_must_all_fit_and_one_of_a_list_is_enough() {
        let m = Facts {
            sender: fold("Ana Müller <ana@acme.example>"),
            recipients: "me@example.com".into(),
            subject: fold("Quarterly Report"),
            content: Some((fold("The numbers are attached."), true)),
        };
        let fit = |c: Conditions, st| fits(&c, st, &m);
        for st in [Style::Words, Style::Letters] {
            assert_eq!(fit(Conditions { from: s(&["bob", "ANA"]), subject: s(&["report"]), ..Default::default() }, st), Some(true));
            assert_eq!(fit(Conditions { from: s(&["ana"]), subject: s(&["invoice"]), ..Default::default() }, st), Some(false));
            assert_eq!(fit(Conditions { words: s(&["the numbers"]), with_files: true, ..Default::default() }, st), Some(true));
            assert_eq!(fit(Conditions { words: s(&["quarterly"]), ..Default::default() }, st), Some(true), "also in the subject");
        }
        let part = || Conditions { subject: s(&["port"]), ..Default::default() };
        assert_eq!((fit(part(), Style::Words), fit(part(), Style::Letters)), (Some(false), Some(true)));
    }

    #[test]
    fn what_has_not_arrived_is_not_guessed() {
        let m = Facts { sender: "ana".into(), subject: "report".into(), ..Default::default() };
        let c = |from: &str, words: &str, with_files| Conditions { from: s(&[from]), words: s(&[words]), with_files, ..Default::default() };
        assert_eq!(fits(&c("ana", "budget", false), Style::Words, &m), None);
        assert_eq!(fits(&c("bob", "budget", false), Style::Words, &m), Some(false), "already certain");
        assert_eq!(fits(&c("ana", "report", false), Style::Words, &m), Some(true), "already certain");
        assert_eq!(fits(&c("ana", "report", true), Style::Words, &m), None);
    }

    #[test]
    fn later_rules_win_unless_an_earlier_one_stops_them() {
        let m = Facts { sender: "ana".into(), ..Default::default() };
        let r = |add: &str, remove: &str, stop| Rule { remove: s(&[remove]), stop, ..rule("ana", add) };
        let all = |l: &[(Rule, bool)]| decide(l.iter().map(|(r, h)| (r, *h)), Style::Words, &m);
        let (a, b) = (r("X", "INBOX", false), r("Y", "X", false));
        let on = |l: &str, on| (l.to_string(), on);
        assert_eq!(all(&[(a.clone(), true), (b.clone(), true)]), Some(vec![on("INBOX", false), on("X", false), on("Y", true)]));
        assert_eq!(all(&[(Rule { stop: true, ..a.clone() }, false), (b.clone(), true)]), Some(vec![]), "the service has stopped here");
        let late = Rule { when: Conditions { words: s(&["budget"]), ..Default::default() }, ..a.clone() };
        assert_eq!(all(&[(b.clone(), true), (late.clone(), true)]), None);
        assert!(all(&[(b.clone(), true), (late.clone(), false)]).is_some(), "the service decides that one");
        assert!(all(&[(b, true), (Rule { enabled: false, ..late }, true)]).is_some());
    }

    #[test]
    fn a_rule_needs_a_condition_and_an_action() {
        let ok = rule("ana", "X");
        assert_eq!(ok.problem(Style::Words), None);
        assert!(Rule { when: Conditions::default(), ..ok.clone() }.problem(Style::Words).is_some());
        assert!(Rule { add: vec![], ..ok.clone() }.problem(Style::Words).is_some());
        assert!(rule("...", "X").problem(Style::Words).is_some());
        assert!(rule("a\"b", "X").problem(Style::Words).is_some());
        let r = Rule { add: s(&["b", " a ", "b", ""]), remove: s(&["a", "c"]), ..ok }.tidy();
        assert_eq!((r.add, r.remove), (s(&["a", "b"]), s(&["c"])));
    }

    #[test]
    fn a_rule_that_is_wanted_again_is_taken_back() {
        let r = rule("a", "X");
        let there = Remote { id: "s1".into(), name: String::new(), rule: Some(r.clone()), enabled: true };
        let l = Local { id: 1, wanted: Some(r), remote: None, refused: false };
        assert_eq!(plan(&[l], std::slice::from_ref(&there), &["s1".into()]), [Step::Link { rule: 1, to: there }]);
    }

    /// A pretend service and database. Every way in which steps can be interrupted must end the same.
    #[test]
    fn both_sides_end_up_the_same_whatever_gets_lost() {
        let mut dice = 88_172_645_463_325_252_u64;
        let mut next = move |n: u64| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            dice % n
        };
        for _ in 0..3000 {
            let (mut local, mut remote, mut leftover): (Vec<Local>, Vec<Remote>, Vec<String>) = Default::default();
            let mut ids = 0;
            let pick = |n: u64| rule(["a", "b", "c", "d"][n as usize % 4], ["X", "Y"][n as usize / 4 % 2]);
            for round in 0..30 {
                // The person acts here and elsewhere, until halfway.
                if round < 15 {
                    ids += 1;
                    let r = pick(next(8));
                    match next(7) {
                        0 => local.push(Local { id: ids, wanted: Some(r), remote: None, refused: false }),
                        1 => remote.push(Remote { id: format!("s{ids}"), name: String::new(), rule: Some(r), enabled: true }),
                        2 => remote.push(Remote { id: format!("s{ids}"), name: "odd".into(), rule: None, enabled: true }),
                        3 if !local.is_empty() => {
                            let i = next(local.len() as u64) as usize;
                            local[i].wanted = (next(3) > 0).then_some(r);
                        }
                        4 if !local.is_empty() => {
                            let l = local.swap_remove(next(local.len() as u64) as usize);
                            leftover.extend(l.remote.map(|r| r.0));
                        }
                        5 if !remote.is_empty() => {
                            let i = next(remote.len() as u64) as usize;
                            remote[i].rule = Some(r);
                        }
                        6 if !remote.is_empty() => drop(remote.swap_remove(next(remote.len() as u64) as usize)),
                        _ => {}
                    }
                }
                let steps = plan(&local, &remote, &leftover);
                if round == 29 {
                    assert_eq!(steps, [], "it has to come to rest");
                }
                for step in steps {
                    let lost = round < 20 && next(4) == 0;
                    let at = |local: &[Local], id: i64| local.iter().position(|l| l.id == id).unwrap();
                    match step {
                        Step::Import(r) => {
                            ids += 1;
                            local.push(Local { id: ids, wanted: r.rule.clone(), remote: Some((r.id, r.rule)), refused: false });
                        }
                        Step::Link { rule, to } | Step::Follow { rule, to } => {
                            let i = at(&local, rule);
                            leftover.retain(|l| *l != to.id);
                            leftover.extend(local[i].remote.take().map(|r| r.0).filter(|r| *r != to.id));
                            local[i].wanted = to.rule.clone();
                            local[i].remote = Some((to.id, to.rule));
                        }
                        Step::Forget(id) => drop(local.remove(at(&local, id))),
                        Step::Create { rule, wanted } => {
                            ids += 1;
                            let id = format!("s{ids}");
                            remote.push(Remote { id: id.clone(), name: String::new(), rule: Some(wanted.clone()), enabled: true });
                            if lost {
                                break;
                            }
                            let i = at(&local, rule);
                            leftover.extend(local[i].remote.replace((id, Some(wanted))).map(|r| r.0));
                        }
                        Step::Withdraw(id) => {
                            let i = at(&local, id);
                            leftover.extend(local[i].remote.take().map(|r| r.0));
                        }
                        Step::Delete(id) => {
                            remote.retain(|r| r.id != id);
                            if lost {
                                break;
                            }
                            leftover.retain(|l| *l != id);
                        }
                    }
                }
            }
            let mut want: Vec<_> = local.iter().filter_map(|l| l.remote.clone()).collect();
            let mut have: Vec<_> = remote.iter().map(|r| (r.id.clone(), r.rule.clone())).collect();
            want.sort_by(|a, b| a.0.cmp(&b.0));
            have.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(want, have);
            assert!(local.iter().all(|l| l.remote.is_some() == l.wanted.is_some() || l.wanted.is_none()));
        }
    }
}
