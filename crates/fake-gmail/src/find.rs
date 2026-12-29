//! Mail that a test writes itself, and searching at the server in the way both services do it: whole
//! words only, in the subject, the people, the text and the names of files.
use super::*;

/// One part of a search, as `name:value`. The name is empty for plain words.
type Part = (String, String);

/// Splits `word "a phrase" from:("x" "y") after:5 received>=2026-01-01`.
fn parts(q: &str) -> Vec<Part> {
    let (mut out, mut name, mut value, mut quoted, mut group) = (vec![], String::new(), String::new(), false, false);
    let mut end = |name: &str, value: &mut String| {
        if !value.is_empty() && value != "AND" {
            out.push((name.to_string(), std::mem::take(value)));
        }
        value.clear();
    };
    for c in q.chars() {
        match c {
            '"' => {
                end(&name, &mut value);
                quoted = !quoted;
                if !quoted && !group {
                    name.clear();
                }
            }
            _ if quoted => value.push(c),
            '(' => group = true,
            ' ' | ')' => {
                end(&name, &mut value);
                group = group && c != ')';
                if !group {
                    name.clear();
                }
            }
            ':' if name.is_empty() => name = std::mem::take(&mut value),
            _ => value.push(c),
        }
    }
    end(&name, &mut value);
    out
}
fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(Into::into).collect()
}
pub(crate) fn contains(text: &str, phrase: &str) -> bool {
    let (t, p) = (words(text), words(phrase));
    !p.is_empty() && t.windows(p.len()).any(|w| w == p)
}

impl Mailbox {
    /// A new message in the inbox, written out in full. Returns its number.
    pub fn receive(&mut self, raw: &str) -> u64 {
        let i = self.total;
        self.total += 1;
        self.labels.insert(i, BTreeSet::from(["INBOX".into(), "UNREAD".into()]));
        self.mail.insert(i, self.sent.len());
        self.threads.insert(i, id_of(i));
        self.sent.push(Sent { message_id: header_of(raw, "Message-ID"), raw: raw.into(), index: i, at: Instant::now(), files: vec![] });
        self.arrived.insert(i);
        self.keep_raw(i, raw);
        if self.on_time {
            self.times.insert(i, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64);
        }
        self.apply_rules(i);
        self.log("messagesAdded", i, None, None);
        i
    }
    /// The text of a message that a test wrote, and whether it is HTML.
    pub(crate) fn written_body(&self, i: u64) -> Option<(&'static str, String)> {
        let s = self.arrived.contains(&i).then(|| &self.sent[self.mail[&i]])?;
        let m = mail_parser::MessageParser::default().parse(s.raw.as_bytes())?;
        let html = header_of(&s.raw, "Content-Type").contains("text/html");
        Some(if html { ("html", m.body_html(0)?.into()) } else { ("text", m.body_text(0)?.into()) })
    }

    pub(crate) fn answers(&self, i: u64, q: &str) -> bool {
        let g = self.message(i, true);
        let h = |n: &str| {
            let all = g["payload"]["headers"].as_array().unwrap();
            all.iter().find(|h| h["name"] == n).and_then(|h| h["value"].as_str()).unwrap_or("").to_string()
        };
        let secs = g["internalDate"].as_str().unwrap().parse::<i64>().unwrap() / 1000;
        let files = self.files_of(i);
        let body = self.written_body(i).map_or_else(|| format!("Body of message {i}."), |b| b.1);
        let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
        let text = [h("Subject"), h("From"), h("To"), body, names.join(" ")].join("\n ");
        let l = self.labels_of(i);
        parts(q).iter().all(|(name, v)| match name.as_str() {
            "" => {
                let day = graph::rfc3339(secs as u64)[..10].to_string();
                match (v.strip_prefix("received>="), v.strip_prefix("received<=")) {
                    (Some(d), _) => day.as_str() >= d,
                    (_, Some(d)) => day.as_str() <= d,
                    _ => contains(&text, v),
                }
            }
            "from" => contains(&h("From"), v),
            "to" => contains(&format!("{} {}", h("To"), h("Cc")), v),
            "after" => secs >= v.parse().unwrap(),
            "before" => secs < v.parse().unwrap(),
            "has" | "hasAttachments" => !files.is_empty(),
            "is" => l.contains(if v == "unread" { "UNREAD" } else { "STARRED" }),
            other => panic!("the server does not know {other}"),
        })
    }
}
