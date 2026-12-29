//! Gmail's filters and Outlook's inbox rules: made, listed, deleted, and applied to mail that arrives.
use super::*;
use crate::find::contains;

fn list(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|v| Some(v.as_str()?.to_string())).collect()
}
/// Gmail accepts words, phrases and OR in every field.
fn gmail_field(text: &str, field: &str) -> bool {
    field.split(" OR ").any(|w| contains(text, w.trim_matches('"')))
}

impl Mailbox {
    pub(crate) fn apply_rules(&mut self, i: u64) {
        if self.faults.idle_rules {
            return;
        }
        let raw = self.sent[self.mail[&i]].raw.clone();
        let body = mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .and_then(|m| Some(m.body_text(0)?.into_owned()))
            .unwrap_or_default();
        let (from, subject) = (header_of(&raw, "From"), decoded(&header_of(&raw, "Subject")));
        let to = format!("{} {}", header_of(&raw, "To"), header_of(&raw, "Cc"));
        let files = !self.files_of(i).is_empty();
        let everything = format!("{from} {to} {subject} {body}");
        let mut rules = self.rules.clone();
        rules.sort_by_key(|r| r["sequence"].as_i64());
        for r in rules {
            if self.microsoft {
                if r["isEnabled"] == false {
                    continue;
                }
                let any = |k: &str, text: &str| {
                    let l = list(&r["conditions"][k]);
                    l.is_empty() || l.iter().any(|w| text.to_lowercase().contains(&w.to_lowercase()))
                };
                if !any("senderContains", &from)
                    || !any("recipientContains", &to)
                    || !any("subjectContains", &subject)
                    || !any("bodyOrSubjectContains", &format!("{subject} {body}"))
                    || (r["conditions"]["hasAttachments"] == true && !files)
                {
                    continue;
                }
                let a = &r["actions"];
                if a["markAsRead"] == true {
                    self.set(i, "UNREAD", false);
                }
                for c in list(&a["assignCategories"]) {
                    let l = self.user_labels.iter().find(|l| *l.1 == c).map(|l| l.0.clone());
                    self.set(i, &l.expect("a category that exists"), true);
                }
                let to = if a["delete"] == true { Some("TRASH".into()) } else { a["moveToFolder"].as_str().and_then(|f| self.label_at(f)) };
                if let Some(to) = to {
                    self.set(i, "INBOX", false);
                    if to != "ARCHIVE" {
                        self.set(i, &to, true);
                    }
                }
                if a["stopProcessingRules"] == true {
                    break;
                }
            } else {
                let c = &r["criteria"];
                let fits = |k: &str, text: &str| c[k].as_str().is_none_or(|w| gmail_field(text, w));
                if !fits("from", &from) || !fits("to", &to) || !fits("subject", &subject) || !fits("query", &everything) {
                    continue;
                }
                if c["hasAttachment"] == true && !files {
                    continue;
                }
                list(&r["action"]["addLabelIds"]).iter().for_each(|l| self.set(i, l, true));
                list(&r["action"]["removeLabelIds"]).iter().for_each(|l| self.set(i, l, false));
            }
        }
    }
    fn set(&mut self, i: u64, label: &str, on: bool) {
        let l = self.labels.get_mut(&i).unwrap();
        if on {
            l.insert(label.into())
        } else {
            l.remove(label)
        };
    }
    /// A rule that someone makes elsewhere. Returns its ID.
    pub fn add_rule(&mut self, mut v: Value) -> String {
        let id = format!("rule-{}", self.next_rule);
        self.next_rule += 1;
        v["id"] = json!(id);
        self.rules.push(v);
        id
    }
    fn remove_rule(&mut self, id: &str) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| r["id"] != id);
        self.rules.len() < before
    }
}

pub(crate) async fn filters(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("filters", 1) {
        return quota();
    }
    // Without any, the real answer is empty.
    Json(if m.rules.is_empty() { json!({}) } else { json!({"filter": m.rules}) }).into_response()
}
pub(crate) async fn filter_new(State(s): State<Shared>, Json(v): Json<Value>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("filters.create", 5) {
        return quota();
    }
    let own = |l: &&String| l.starts_with("Label_");
    let (add, remove) = (list(&v["action"]["addLabelIds"]), list(&v["action"]["removeLabelIds"]));
    let known = ["from", "to", "subject", "query", "hasAttachment"];
    let bad = v["criteria"].as_object().is_none_or(|c| c.is_empty() || c.keys().any(|k| !known.contains(&k.as_str())))
        || add.len() + remove.len() == 0
        || add.iter().filter(own).count() > 1
        || add.iter().any(|l| ["SPAM", "INBOX", "UNREAD", "SENT", "DRAFT"].contains(&l.as_str()))
        || add.iter().chain(&remove).any(|l| !m.user_labels.contains_key(l));
    if bad {
        return err(400, "invalidArgument");
    }
    if m.rules.iter().any(|r| r["criteria"] == v["criteria"] && r["action"] == v["action"]) {
        return err(400, "failedPrecondition"); // Gmail says: Filter already exists
    }
    let id = m.add_rule(v);
    Json(m.rules.iter().find(|r| r["id"] == id.as_str()).unwrap().clone()).into_response()
}
pub(crate) async fn filter_delete(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("filters.delete", 5) {
        return quota();
    }
    if m.remove_rule(&id) { StatusCode::NO_CONTENT.into_response() } else { err(404, "notFound") }
}

pub(crate) async fn outlook_rules(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    m.charge("messageRules", 1);
    Json(json!({"value": m.rules})).into_response()
}
pub(crate) async fn outlook_rule_new(State(s): State<Shared>, Json(mut v): Json<Value>) -> Response {
    let mut m = s.lock().unwrap();
    m.charge("messageRules.create", 1);
    let within = |v: &Value, l: &[&str]| v.as_object().is_some_and(|o| o.keys().all(|k| l.contains(&k.as_str())));
    let conditions = ["senderContains", "recipientContains", "subjectContains", "bodyOrSubjectContains", "hasAttachments"];
    let actions = ["assignCategories", "moveToFolder", "delete", "markAsRead", "stopProcessingRules"];
    let bad = !within(&v, &["displayName", "sequence", "isEnabled", "conditions", "actions"])
        || !within(&v["conditions"], &conditions)
        || !within(&v["actions"], &actions)
        || v["actions"].as_object().unwrap().is_empty()
        || v["displayName"].as_str().is_none_or(str::is_empty)
        || v["sequence"].as_i64().is_none_or(|n| n < 1)
        || v["actions"]["moveToFolder"]
            .as_str()
            .is_some_and(|f| !f.starts_with("fid-") && !f.starts_with("Folder_") || m.label_at(f).is_none());
    if bad {
        return graph::err(400, "ErrorInvalidRequest");
    }
    v["hasError"] = json!(false);
    v["isReadOnly"] = json!(false);
    let id = m.add_rule(v);
    (StatusCode::CREATED, Json(m.rules.iter().find(|r| r["id"] == id.as_str()).unwrap().clone())).into_response()
}
pub(crate) async fn outlook_rule_delete(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    m.charge("messageRules.delete", 1);
    if m.remove_rule(&id) { StatusCode::NO_CONTENT.into_response() } else { graph::err(404, "ErrorItemNotFound") }
}
