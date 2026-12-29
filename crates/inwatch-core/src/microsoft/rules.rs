//! Outlook's inbox rules as rules.
use super::*;
use crate::rules::{Conditions, Remote, Rule};

/// Reads, makes and deletes inbox rules. It cannot touch mail.
pub struct OutlookRules {
    /// Knows which folder is which.
    mail: Outlook,
}
impl Outlook {
    /// Works on the same mailbox's rules, sharing its limits.
    pub fn rules(&self, tokens: Tokens) -> OutlookRules {
        OutlookRules { mail: Outlook::with(self.graph.beside(tokens.needing(SETTINGS))) }
    }
}

const RULES: &str = "me/mailFolders/inbox/messageRules";

/// Why Microsoft cannot run this rule itself.
pub(crate) fn refusal(r: &Rule) -> Option<&'static str> {
    let taken: Vec<&str> = r.remove.iter().map(String::as_str).filter(|l| *l != UNREAD && *l != INBOX).collect();
    if r.add.iter().any(|l| l == FLAGGED) {
        Some("Outlook rules cannot flag mail.")
    } else if r.add.iter().any(|l| [UNREAD, FOCUSED, INBOX].contains(&l.as_str())) || !taken.is_empty() {
        Some("Outlook rules cannot do this.")
    } else if r.add.iter().filter(|l| is_folder(l)).count() > 1 {
        Some("A message can be moved to only one folder.")
    } else {
        None
    }
}
/// Leaving the inbox and arriving somewhere else are one step here.
pub(crate) fn tidy(mut r: Rule) -> Rule {
    let moves = r.add.iter().any(|l| is_folder(l));
    if r.remove.iter().any(|l| l == INBOX) {
        r.remove.retain(|l| l != INBOX);
        if !moves {
            r.add.push(ARCHIVE.into());
        }
    }
    r.tidy()
}

fn conditions(w: &Conditions) -> Value {
    let mut c = serde_json::Map::new();
    let kinds =
        [("senderContains", &w.from), ("recipientContains", &w.to), ("subjectContains", &w.subject), ("bodyOrSubjectContains", &w.words)];
    for (name, l) in kinds {
        if !l.is_empty() {
            c.insert(name.into(), json!(l));
        }
    }
    if w.with_files {
        c.insert("hasAttachments".into(), json!(true));
    }
    Value::Object(c)
}
/// `folder` gives the ID of one of the folders that every mailbox has.
fn actions(r: &Rule, folder: impl Fn(&str) -> Option<String>) -> Result<Value> {
    let mut a = serde_json::Map::new();
    let categories: Vec<&str> = r.add.iter().filter_map(|l| l.strip_prefix(CATEGORY)).collect();
    if !categories.is_empty() {
        a.insert("assignCategories".into(), json!(categories));
    }
    match r.add.iter().find(|l| is_folder(l)) {
        Some(l) if l == "TRASH" => drop(a.insert("delete".into(), json!(true))),
        Some(l) => {
            let known = WELL_KNOWN.iter().any(|w| w.1 == l);
            let id = if known { folder(l) } else { Some(l.clone()) };
            a.insert("moveToFolder".into(), json!(id.ok_or(Error::Refused("This mailbox does not have that folder.".into()))?));
        }
        None => {}
    }
    if r.remove.iter().any(|l| l == UNREAD) {
        a.insert("markAsRead".into(), json!(true));
    }
    if r.stop {
        a.insert("stopProcessingRules".into(), json!(true));
    }
    Ok(Value::Object(a))
}
fn is_nothing(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => true,
        Value::Array(l) => l.is_empty(),
        Value::Object(o) => o.values().all(is_nothing),
        Value::String(s) => s.is_empty(),
        Value::Bool(true) | Value::Number(_) => false,
    }
}
fn rule(v: &Value, label: impl Fn(&str) -> String) -> Option<Rule> {
    if !is_nothing(&v["exceptions"]) || v["isReadOnly"] == true || v["hasError"] == true {
        return None;
    }
    let strings = |v: &Value| -> Option<Vec<String>> { v.as_array()?.iter().map(text).collect() };
    let addresses = |v: &Value| -> Option<Vec<String>> { v.as_array()?.iter().map(|a| text(&a["emailAddress"]["address"])).collect() };
    let mut r = Rule { name: text(&v["displayName"]).unwrap_or_default(), enabled: v["isEnabled"] != false, ..Default::default() };
    for (name, value) in v["conditions"].as_object()?.iter().filter(|c| !is_nothing(c.1)) {
        let (list, new) = match name.as_str() {
            "senderContains" => (&mut r.when.from, strings(value)?),
            "fromAddresses" => (&mut r.when.from, addresses(value)?),
            "recipientContains" => (&mut r.when.to, strings(value)?),
            "sentToAddresses" => (&mut r.when.to, addresses(value)?),
            "subjectContains" => (&mut r.when.subject, strings(value)?),
            "bodyOrSubjectContains" => (&mut r.when.words, strings(value)?),
            "hasAttachments" => {
                r.when.with_files = true;
                continue;
            }
            name if name.starts_with('@') => continue,
            _ => return None,
        };
        if !list.is_empty() {
            return None; // Two different conditions about the same people must both fit.
        }
        *list = new;
    }
    for (name, value) in v["actions"].as_object()?.iter().filter(|a| !is_nothing(a.1)) {
        match name.as_str() {
            "assignCategories" => r.add.extend(strings(value)?.iter().map(|c| format!("{CATEGORY}{c}"))),
            "moveToFolder" => r.add.push(label(value.as_str()?)),
            "delete" => r.add.push("TRASH".into()),
            "markAsRead" => r.remove.push(UNREAD.into()),
            "stopProcessingRules" => r.stop = true,
            name if name.starts_with('@') => {}
            _ => return None,
        }
    }
    let r = tidy(r);
    (r.problem(crate::rules::Style::Letters).is_none() && refusal(&r).is_none()).then_some(r)
}

impl OutlookRules {
    async fn list(&self) -> Result<Vec<Value>> {
        let (mut out, mut path) = (vec![], RULES.to_string());
        loop {
            let v = self.mail.graph.get(&path, Priority::Background).json().await?;
            out.extend(list(&v["value"]).cloned());
            match v["@odata.nextLink"].as_str() {
                Some(next) if next != path => path = next.into(),
                _ => return Ok(out),
            }
        }
    }
}
impl RuleProvider for OutlookRules {
    async fn rules(&self) -> Result<Vec<Remote>> {
        let known = self.mail.known().await?;
        let label = |id: &str| known.get(id).map_or(id.to_string(), |l| l.to_string());
        let mut l = self.list().await?;
        l.sort_by_key(|r| r["sequence"].as_i64());
        let one = |r: &Value| {
            let name = text(&r["displayName"]).unwrap_or_default();
            Some(Remote { id: text(&r["id"])?, name, rule: rule(r, label), enabled: r["isEnabled"] != false })
        };
        Ok(l.iter().filter_map(one).collect())
    }
    async fn create_rule(&self, r: &Rule, instead_of: Option<&str>) -> Result<String> {
        let known = self.mail.known().await?;
        let now = self.list().await?;
        let place = |r: &Value| r["sequence"].as_i64().unwrap_or(0);
        let old = now.iter().find(|x| instead_of.is_some() && x["id"].as_str() == instead_of).map(place);
        let place = old.unwrap_or_else(|| now.iter().map(place).max().unwrap_or(0) + 1);
        let folder = |l: &str| known.iter().find(|k| *k.1 == l).map(|k| k.0.clone());
        let body = json!({
            "displayName": if r.name.is_empty() { "InWatch" } else { &r.name },
            "sequence": place,
            "isEnabled": r.enabled,
            "conditions": conditions(&r.when),
            "actions": actions(r, folder)?,
        });
        match self.mail.graph.call(Method::POST, RULES, Priority::Urgent).json_body(&body).json().await {
            Err(Error::Server(400 | 422)) | Err(Error::NotFound) => {
                Err(Error::Refused("Outlook does not accept this rule. A folder in it may be gone.".into()))
            }
            Err(e) => Err(e),
            Ok(v) => text(&v["id"]).ok_or(Error::BadAnswer("no rule ID".into())),
        }
    }
    async fn delete_rule(&self, id: &str) -> Result<()> {
        self.mail.graph.call(Method::DELETE, &format!("{RULES}/{id}"), Priority::Urgent).json().await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_comes_back_the_same() {
        let s = |l: &[&str]| -> Vec<String> { l.iter().map(|x| x.to_string()).collect() };
        let there = |r: &Rule| {
            let a = actions(r, |l| Some(format!("id-{l}"))).unwrap();
            rule(&json!({"displayName": r.name, "isEnabled": r.enabled, "conditions": conditions(&r.when), "actions": a}), |id| {
                id.strip_prefix("id-").unwrap_or(id).to_string()
            })
        };
        for (add, remove) in
            [(s(&["F1", "category:Red"]), s(&[UNREAD])), (s(&["TRASH"]), vec![]), (vec![], s(&[INBOX])), (s(&["F1"]), s(&[INBOX]))]
        {
            let when = Conditions { from: s(&["a"]), to: s(&["b"]), subject: s(&["c"]), words: s(&["d", "e"]), with_files: true };
            let r = tidy(Rule { name: "Mine".into(), enabled: false, when, add, remove, stop: true });
            assert_eq!(there(&r), Some(r));
        }
        assert_eq!(tidy(Rule { remove: s(&[INBOX]), ..Default::default() }).add, [ARCHIVE]);
    }

    #[test]
    fn what_a_rule_cannot_say_is_not_misread() {
        let read = |v: Value| rule(&v, str::to_string);
        let good = json!({"displayName": "x", "isEnabled": true, "conditions": {"fromAddresses": [{"emailAddress": {"address": "a@x.example"}}], "isSigned": false},
            "actions": {"moveToFolder": "F1", "stopProcessingRules": true}, "exceptions": null});
        let r = read(good.clone()).unwrap();
        assert_eq!((r.when.from, r.add, r.stop), (vec!["a@x.example".to_string()], vec!["F1".to_string()], true));
        for (part, name, value) in [
            ("conditions", "isSigned", json!(true)),
            ("conditions", "senderContains", json!(["b"])),
            ("actions", "forwardTo", json!([{"emailAddress": {"address": "b@x.example"}}])),
            ("actions", "permanentDelete", json!(true)),
        ] {
            let mut v = good.clone();
            v[part][name] = value;
            assert_eq!(read(v), None, "{name}");
        }
        let mut v = good;
        v["exceptions"] = json!({"subjectContains": ["b"]});
        assert_eq!(read(v), None);
    }
}
