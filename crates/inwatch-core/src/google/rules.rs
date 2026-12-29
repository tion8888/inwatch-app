//! Gmail's filters as rules.
use super::*;
use crate::rules::{Conditions, Remote, Rule};
use serde_json::json;

/// Reads, makes and deletes filters. It cannot touch mail.
pub struct GmailRules(Api);

impl Gmail {
    /// Works on the same account's filters, sharing its quota.
    pub fn rules(&self, tokens: Tokens) -> GmailRules {
        let Api { server, limit, deadline, .. } = &self.0;
        let tokens = tokens.needing(&[SCOPE_RULES]);
        GmailRules(Api { http: http_client(*deadline), server: server.clone(), tokens, limit: limit.clone(), deadline: *deadline })
    }
}

/// Labels that people make. Gmail writes its own in capitals.
fn is_own(label: &str) -> bool {
    label.bytes().any(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Why Gmail cannot run this rule itself.
pub(crate) fn refusal(r: &Rule) -> Option<&'static str> {
    if r.add.iter().filter(|l| is_own(l)).count() > 1 {
        Some("A Gmail filter can add only one label.")
    } else if r.add.iter().any(|l| l == "SPAM") {
        Some("A Gmail filter cannot mark mail as spam.")
    } else if r.add.iter().any(|l| l == UNREAD || l == "INBOX") {
        Some("A Gmail filter cannot do this.")
    } else if r.stop {
        Some("A Gmail filter cannot stop other rules.")
    } else {
        None
    }
}

fn one_of(l: &[String]) -> String {
    l.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(" OR ")
}
/// Understands `"a b" OR c`, with or without brackets around it. Everything else is more than a rule can say.
fn alternatives(s: &str) -> Option<Vec<String>> {
    let s = s.trim();
    let s = s.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or(s);
    let (mut out, mut rest) = (vec![], s.trim());
    loop {
        let after = if let Some(q) = rest.strip_prefix('"') {
            let (word, after) = q.split_once('"')?;
            out.push(word.to_string());
            after
        } else {
            let (word, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
            let plain = |c: char| c.is_alphanumeric() || "@._-+".contains(c);
            if word == "OR" || word == "AND" || !word.starts_with(|c: char| c.is_alphanumeric() || c == '@') || !word.chars().all(plain) {
                return None;
            }
            out.push(word.to_string());
            after
        };
        if after.trim().is_empty() {
            return Some(out);
        }
        rest = after.trim_start().strip_prefix("OR ")?.trim_start();
    }
}

fn filter(r: &Rule) -> Value {
    let mut criteria = serde_json::Map::new();
    let w = &r.when;
    for (name, l) in [("from", &w.from), ("to", &w.to), ("subject", &w.subject), ("query", &w.words)] {
        if !l.is_empty() {
            criteria.insert(name.into(), one_of(l).into());
        }
    }
    if w.with_files {
        criteria.insert("hasAttachment".into(), true.into());
    }
    json!({"criteria": criteria, "action": {"addLabelIds": r.add, "removeLabelIds": r.remove}})
}
fn rule(v: &Value) -> Option<Rule> {
    let mut r = Rule { enabled: true, ..Default::default() };
    let Conditions { from, to, subject, words, with_files } = &mut r.when;
    for (name, value) in v["criteria"].as_object()? {
        let list = match name.as_str() {
            "from" => &mut *from,
            "to" => to,
            "subject" => subject,
            "query" => words,
            "hasAttachment" => {
                *with_files = value.as_bool()?;
                continue;
            }
            "excludeChats" => continue, // Chats are no mail anyway.
            _ if value.as_str() == Some("") => continue,
            _ => return None,
        };
        if !value.as_str()?.is_empty() {
            *list = alternatives(value.as_str()?)?;
        }
    }
    for (name, value) in v["action"].as_object()? {
        match name.as_str() {
            "addLabelIds" => r.add = strings(value),
            "removeLabelIds" => r.remove = strings(value),
            _ => return None,
        }
    }
    let r = r.tidy();
    (r.problem(crate::rules::Style::Words).is_none() && refusal(&r).is_none()).then_some(r)
}
/// Gmail's filters have no names.
fn describe(v: &Value) -> String {
    let said = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "yes".into(),
        v => v.to_string(),
    };
    let all: Vec<String> = v["criteria"].as_object().into_iter().flatten().map(|(k, v)| format!("{k}: {}", said(v))).collect();
    all.join(", ")
}

impl RuleProvider for GmailRules {
    async fn rules(&self) -> Result<Vec<Remote>> {
        let v = self.0.get("settings/filters", &[], 1, Priority::Background, self.0.deadline).await?;
        let l = v["filter"].as_array().into_iter().flatten();
        Ok(l.filter_map(|f| Some(Remote { id: text(&f["id"])?, name: describe(f), rule: rule(f), enabled: true })).collect())
    }
    async fn create_rule(&self, r: &Rule, _: Option<&str>) -> Result<String> {
        let c = self.0.http.post(self.0.url("settings/filters")).json(&filter(r)).timeout(self.0.deadline);
        match self.0.run(c, 5, Priority::Urgent).await {
            Err(Error::Server(400 | 404)) | Err(Error::NotFound) => Err(Error::Refused(
                "Gmail does not accept this filter. The same filter may exist already, or a label in it is gone.".into(),
            )),
            Err(e) => Err(e),
            Ok(v) => text(&v["id"]).ok_or(Error::BadAnswer("no filter ID".into())),
        }
    }
    async fn delete_rule(&self, id: &str) -> Result<()> {
        let c = self.0.http.delete(self.0.url(&format!("settings/filters/{id}"))).timeout(self.0.deadline);
        self.0.run(c, 5, Priority::Urgent).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_comes_back_as_the_same_rule() {
        let s = |l: &[&str]| -> Vec<String> { l.iter().map(|x| x.to_string()).collect() };
        let r = Rule {
            enabled: true,
            when: Conditions {
                from: s(&["ana@acme.example", "bob smith"]),
                words: s(&["the (final) plan"]),
                with_files: true,
                ..Default::default()
            },
            add: s(&["Label_5", "STARRED"]),
            remove: s(&["INBOX", "UNREAD"]),
            ..Default::default()
        };
        assert_eq!(filter(&r)["criteria"]["from"], "\"ana@acme.example\" OR \"bob smith\"");
        assert_eq!(rule(&filter(&r)), Some(r));
    }

    #[test]
    fn what_a_rule_cannot_say_is_not_misread() {
        let f = |c: Value| rule(&json!({"criteria": c, "action": {"addLabelIds": ["TRASH"]}}));
        assert_eq!(f(json!({"from": "ana@acme.example"})).unwrap().when.from, ["ana@acme.example"]);
        assert_eq!(f(json!({"from": "(a@x.example OR b@x.example)", "query": ""})).unwrap().when.from, ["a@x.example", "b@x.example"]);
        for odd in [
            json!({"from": "ana bob"}),
            json!({"query": "-word"}),
            json!({"query": "list:x"}),
            json!({"query": "{a b}"}),
            json!({"query": "a OR"}),
            json!({"query": "\"open"}),
            json!({"from": "a", "negatedQuery": "b"}),
            json!({"from": "a", "size": 5}),
            json!({}),
        ] {
            assert_eq!(f(odd.clone()), None, "{odd}");
        }
        assert_eq!(rule(&json!({"criteria": {"from": "a"}, "action": {"forward": "x@example.com"}})), None);
    }
}
