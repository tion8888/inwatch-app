//! Gmail. [`Gmail`] can only read, [`GmailSender`] can only send, and [`GmailChanger`] can only change labels.
use crate::{
    auth::{Tokens, http_client, upload_client},
    compose::MARK,
    limit::{Limiter, Refusal},
    provider::*,
    search::Search,
    text::pieces,
};
use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

pub(crate) mod rules;
pub use rules::GmailRules;

pub const SCOPE_READ_ONLY: &str = "https://www.googleapis.com/auth/gmail.readonly";
/// Lets InWatch write drafts and send them.
pub const SCOPE_SEND: &str = "https://www.googleapis.com/auth/gmail.compose";
/// Lets InWatch change mail as well, which includes sending.
pub const SCOPE_CHANGE: &str = "https://www.googleapis.com/auth/gmail.modify";
/// Lets InWatch read and change Gmail's filters.
pub const SCOPE_RULES: &str = "https://www.googleapis.com/auth/gmail.settings.basic";
const LIVE: &str = "https://gmail.googleapis.com";
/// Google's quota for one person, in units a minute.
const QUOTA: u32 = 6000;
const BASE64: GeneralPurpose =
    GeneralPurpose::new(&alphabet::URL_SAFE, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent));

/// Google's word for an API that nobody enabled for the app's registration.
pub(crate) const SWITCHED_OFF: &str = "accessNotConfigured";

/// Requests for one account, inside its quota.
pub(crate) struct Api {
    pub http: reqwest::Client,
    pub server: String,
    tokens: Tokens,
    limit: Arc<Limiter>,
    pub deadline: Duration,
}

impl Api {
    pub fn new(server: &str, tokens: Tokens, deadline: Duration, quota: u32) -> Self {
        Api { http: http_client(deadline), server: server.into(), tokens, limit: Arc::new(Limiter::new(quota)), deadline }
    }
    fn url(&self, path: &str) -> String {
        format!("{}/gmail/v1/users/me/{path}", self.server)
    }
    async fn get(&self, path: &str, query: &[(&str, &str)], units: u32, p: Priority, deadline: Duration) -> Result<Value> {
        self.run(self.http.get(self.url(path)).query(query).timeout(deadline), units, p).await
    }
    pub async fn run(&self, request: reqwest::RequestBuilder, units: u32, p: Priority) -> Result<Value> {
        self.go(request, units, p, false).await
    }
    /// `sends` is for the request that sends a message, and not for others that belong to sending.
    async fn go(&self, request: reqwest::RequestBuilder, units: u32, p: Priority, sends: bool) -> Result<Value> {
        let mut rejected: Option<String> = None;
        loop {
            let token = self.tokens.get(rejected.as_deref()).await?;
            if !(if sends { self.limit.acquire_to_send(units).await } else { self.limit.acquire(units, p).await }) {
                return Err(Error::RateLimited);
            }
            let r = request.try_clone().expect("the body is in memory").bearer_auth(&token);
            let r = r.send().await.map_err(connection)?;
            let status = r.status().as_u16();
            if r.status().is_success() {
                let body = r.bytes().await.map_err(connection)?;
                self.limit.accepted();
                if body.is_empty() {
                    return Ok(Value::Null);
                }
                return serde_json::from_slice(&body).map_err(|e| Error::BadAnswer(e.to_string()));
            }
            let wait = r.headers().get("retry-after").and_then(|h| h.to_str().ok()?.parse().ok()).map(Duration::from_secs);
            // By Google's clock, because the one of this computer may be wrong.
            let now = r.headers().get("date").and_then(|h| chrono::DateTime::parse_from_rfc2822(h.to_str().ok()?).ok());
            let now = now.map_or_else(crate::store::now_ms, |d| d.timestamp_millis());
            let body: Value = r.json().await.unwrap_or_default();
            let e = &body["error"];
            let off = e["details"].as_array().is_some_and(|l| l.iter().any(|d| d["reason"] == "SERVICE_DISABLED"));
            let given = e["errors"][0]["reason"].as_str().or(e["status"].as_str());
            let reason = if off { SWITCHED_OFF } else { given.unwrap_or("no reason given") };
            // Google names a time in the text when too much was sent.
            let wait = wait.or_else(|| retry_after(e["message"].as_str()?, now));
            let refusal = match wait {
                Some(d) if sends => Refusal::SendingFor(d),
                Some(d) => Refusal::For(d),
                None if status == 403 && reason != "dailyLimitExceeded" => Refusal::Quota,
                None => Refusal::Unknown,
            };
            return Err(match status {
                401 if rejected.is_none() => {
                    rejected = Some(token);
                    continue;
                }
                401 => Error::SignIn("the service rejected the sign-in".into()),
                429 => {
                    self.limit.refused(refusal);
                    Error::RateLimited
                }
                403 if reason.contains("LimitExceeded") || reason == "RESOURCE_EXHAUSTED" => {
                    self.limit.refused(refusal);
                    Error::RateLimited
                }
                403 => Error::Denied(reason.into()),
                404 => Error::NotFound,
                400 | 413 if p == Priority::Send => Error::Refused(e["message"].as_str().unwrap_or(reason).into()),
                _ => Error::Server(status),
            });
        }
    }
}

/// From "User-rate limit exceeded.  Retry after 2026-12-26T16:36:29.383Z".
fn retry_after(message: &str, now: i64) -> Option<Duration> {
    let at = message.split_once("etry after ")?.1.split_whitespace().next()?.trim_end_matches('.');
    let at = chrono::DateTime::parse_from_rfc3339(at).ok()?;
    u64::try_from(at.timestamp_millis() - now).ok().map(Duration::from_millis)
}

/// Reads mail. It has no way to change anything.
pub struct Gmail(Api);

impl Gmail {
    pub fn new(tokens: Tokens) -> Self {
        Self::at(LIVE, tokens, Duration::from_secs(30), QUOTA)
    }
    /// For tests against a local server.
    pub fn at(server: &str, tokens: Tokens, deadline: Duration, quota: u32) -> Self {
        Gmail(Api::new(server, tokens, deadline, quota))
    }
    /// Sends from the same account, sharing its quota but not its connections or sign-in.
    pub fn sender(&self, tokens: Tokens) -> GmailSender {
        let Api { server, limit, deadline, .. } = &self.0;
        let tokens = tokens.needing(&[SCOPE_SEND, SCOPE_CHANGE]);
        GmailSender(Api { http: upload_client(*deadline), server: server.clone(), tokens, limit: limit.clone(), deadline: *deadline })
    }
    /// Changes labels in the same account, sharing its quota.
    pub fn changer(&self, tokens: Tokens) -> GmailChanger {
        let Api { server, limit, deadline, .. } = &self.0;
        let tokens = tokens.needing(&[SCOPE_CHANGE]);
        GmailChanger(Api { http: http_client(*deadline), server: server.clone(), tokens, limit: limit.clone(), deadline: *deadline })
    }

    /// The address of the signed-in account.
    pub async fn address(&self) -> Result<String> {
        let v = self.get("profile", &[], 1, Priority::Urgent, self.0.deadline).await?;
        text(&v["emailAddress"]).ok_or(Error::BadAnswer("profile".into()))
    }
    async fn get(&self, path: &str, query: &[(&str, &str)], units: u32, p: Priority, deadline: Duration) -> Result<Value> {
        self.0.get(path, query, units, p, deadline).await
    }
}

/// Archives, deletes, flags and moves mail. In Gmail, all of these are label changes. It never erases anything.
pub struct GmailChanger(Api);

impl ChangeProvider for GmailChanger {
    const MOST: usize = 1000;
    async fn change(&self, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
        let body = serde_json::json!({"ids": ids, "addLabelIds": add, "removeLabelIds": remove});
        let r = self.0.http.post(self.0.url("messages/batchModify")).json(&body).timeout(self.0.deadline);
        match self.0.run(r, 50, Priority::Urgent).await {
            Err(Error::Server(400)) => Err(Error::Refused("this change is not possible".into())),
            r => r.map(drop),
        }
    }
}

/// Sends mail by saving a draft and then sending that draft. It changes nothing else.
pub struct GmailSender(Api);

/// How many of the newest drafts or sent messages to look through for one of ours.
const NEWEST: &str = "15";

/// A draft's ID and its conversation. The sent message gets a new ID but stays in that conversation.
fn split(draft: &str) -> (&str, Option<&str>) {
    draft.split_once('/').map_or((draft, None), |(d, t)| (d, Some(t)))
}
fn is_ours(message: &Value, id: &str) -> bool {
    header(&message["payload"], MARK).is_some_and(|m| m.trim() == id)
}

impl GmailSender {
    async fn message(&self, id: &str) -> Result<Option<Value>> {
        match self.get(&format!("messages/{id}"), &[("format", "metadata"), ("metadataHeaders", MARK)], 20).await {
            Ok(v) => Ok(Some(v)),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }
    async fn get(&self, path: &str, query: &[(&str, &str)], units: u32) -> Result<Value> {
        self.0.get(path, query, units, Priority::Send, self.0.deadline).await
    }
}

impl SendProvider for GmailSender {
    async fn identities(&self) -> Result<Vec<Identity>> {
        let v = self.get("settings/sendAs", &[], 1).await?;
        let l = v["sendAs"].as_array().ok_or(Error::BadAnswer("no addresses".into()))?;
        let s = |v: &Value| text(v).unwrap_or_default();
        Ok(l.iter()
            // An address the person never confirmed would be replaced without a word.
            .filter(|i| i["isPrimary"] == true || i["verificationStatus"].as_str().is_none_or(|v| v == "accepted"))
            .filter_map(|i| {
                Some(Identity {
                    address: text(&i["sendAsEmail"])?,
                    name: s(&i["displayName"]),
                    signature: s(&i["signature"]),
                    default: i["isDefault"] == true,
                })
            })
            .collect())
    }

    async fn save_draft(&self, raw: &[u8], thread: Option<&str>) -> Result<String> {
        let about = match thread {
            Some(t) => serde_json::json!({"message": {"threadId": t}}),
            None => serde_json::json!({}),
        };
        let mark = "inwatch-part-".to_string() + &crate::compose::new_message_id("").replace('@', "-");
        let mut body = format!(
            "--{mark}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{about}\r\n--{mark}\r\nContent-Type: message/rfc822\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(raw);
        body.extend_from_slice(format!("\r\n--{mark}--\r\n").as_bytes());
        // Allow for a slow connection: 50 KB a second.
        let deadline = self.0.deadline + Duration::from_millis(body.len() as u64 / 50);
        let r = self.0.http.post(format!("{}/upload/gmail/v1/users/me/drafts", self.0.server)).query(&[("uploadType", "multipart")]);
        let r = r.header("content-type", format!("multipart/related; boundary={mark}")).body(body).timeout(deadline);
        let v = self.0.run(r, 10, Priority::Send).await?;
        let id = text(&v["id"]).ok_or(Error::BadAnswer("no draft ID".into()))?;
        Ok(text(&v["message"]["threadId"]).map_or(id.clone(), |t| format!("{id}/{t}")))
    }

    async fn send_draft(&self, draft: &str) -> Result<String> {
        let r = self.0.http.post(self.0.url("drafts/send")).json(&serde_json::json!({"id": split(draft).0})).timeout(self.0.deadline * 2);
        let v = self.0.go(r, 100, Priority::Send, true).await?;
        text(&v["id"]).ok_or(Error::BadAnswer("no message ID".into()))
    }

    async fn draft_exists(&self, draft: &str) -> Result<bool> {
        match self.get(&format!("drafts/{}", split(draft).0), &[("format", "minimal")], 20).await {
            Ok(_) => Ok(true),
            Err(Error::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn delete_draft(&self, draft: &str) -> Result<()> {
        let r = self.0.http.delete(self.0.url(&format!("drafts/{}", split(draft).0))).timeout(self.0.deadline);
        self.0.run(r, 10, Priority::Send).await.map(drop)
    }

    async fn find_drafts(&self, message_id: &str) -> Result<Vec<String>> {
        let v = self.get("drafts", &[("maxResults", NEWEST)], 5).await?;
        let mut found = vec![];
        for d in v["drafts"].as_array().into_iter().flatten() {
            let (Some(id), Some(m)) = (text(&d["id"]), text(&d["message"]["id"])) else { continue };
            if let Some(v) = self.message(&m).await?.filter(|v| is_ours(v, message_id)) {
                found.push(text(&v["threadId"]).map_or(id.clone(), |t| format!("{id}/{t}")));
            }
        }
        Ok(found)
    }

    async fn find_sent(&self, message_id: &str, draft: Option<&str>) -> Result<Option<String>> {
        let ours = |v: &Value| is_ours(v, message_id) && strings(&v["labelIds"]).iter().any(|l| l == "SENT");
        if let Some(t) = draft.and_then(|d| split(d).1) {
            match self.get(&format!("threads/{t}"), &[("format", "metadata"), ("metadataHeaders", MARK)], 40).await {
                Ok(v) => {
                    if let Some(m) = v["messages"].as_array().into_iter().flatten().find(|m| ours(m)) {
                        return Ok(text(&m["id"]));
                    }
                }
                Err(Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        // In case it ended up in another conversation.
        let v = self.get("messages", &[("labelIds", "SENT"), ("includeSpamTrash", "true"), ("maxResults", NEWEST)], 5).await?;
        for m in v["messages"].as_array().into_iter().flatten().filter_map(|m| text(&m["id"])) {
            if self.message(&m).await?.is_some_and(|v| ours(&v)) {
                return Ok(Some(m));
            }
        }
        Ok(None)
    }

    async fn is_sent(&self, id: &str) -> Result<bool> {
        match self.get(&format!("messages/{id}"), &[("format", "minimal")], 20).await {
            Ok(v) => Ok(strings(&v["labelIds"]).iter().any(|l| l == "SENT")),
            Err(Error::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

pub(crate) fn connection(e: reqwest::Error) -> Error {
    if e.is_connect() {
        Error::Offline(root(&e.without_url()))
    } else {
        // Timed out, or cut off part way.
        Error::NoAnswer
    }
}
fn root(e: &dyn std::error::Error) -> String {
    let mut e = e;
    while let Some(s) = e.source() {
        e = s;
    }
    e.to_string()
}
fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}
fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(text).collect()
}
fn header<'a>(part: &'a Value, name: &str) -> Option<&'a str> {
    part["headers"].as_array()?.iter().find(|h| h["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))?["value"].as_str()
}

impl MailProvider for Gmail {
    fn resting(&self) -> Option<bool> {
        Some(self.0.limit.is_resting())
    }
    async fn position(&self) -> Result<Position> {
        let v = self.get("profile", &[], 1, Priority::Urgent, self.0.deadline).await?;
        v["historyId"].as_str().and_then(Position::new).ok_or(Error::BadAnswer("no history ID".into()))
    }

    async fn labels(&self) -> Result<Vec<Label>> {
        let v = self.get("labels", &[], 1, Priority::Urgent, self.0.deadline).await?;
        let l = v["labels"].as_array().ok_or(Error::BadAnswer("no labels".into()))?;
        Ok(l.iter().filter_map(|l| Some(Label { id: text(&l["id"])?, name: text(&l["name"])? })).collect())
    }

    async fn list(&self, label: Option<&str>, page: Option<&str>) -> Result<Page> {
        // Google leaves out spam and trash unless asked, but reports changes to them.
        let mut q = vec![("maxResults", "500"), ("includeSpamTrash", "true")];
        q.extend(label.map(|l| ("labelIds", l)));
        q.extend(page.map(|p| ("pageToken", p)));
        // Listing is cheap, and everything else depends on it, so downloads must not hold it up.
        let p = if label.is_none() { Priority::Urgent } else { Priority::Recent };
        let v = match self.get("messages", &q, 5, p, self.0.deadline).await {
            Err(Error::Server(400)) if page.is_some() => return Err(Error::PositionRejected),
            // The label was deleted meanwhile, so nothing carries it.
            Err(Error::Server(400) | Error::NotFound) if label.is_some() => return Ok(Page::default()),
            r => r?,
        };
        let ids = v["messages"].as_array().into_iter().flatten().filter_map(|m| text(&m["id"])).collect();
        Ok(Page { ids, next: text(&v["nextPageToken"]).filter(|t| !t.is_empty()) })
    }

    async fn changes(&self, since: &Position) -> Result<Changes> {
        let q = [("startHistoryId", since.as_str()), ("maxResults", "500")];
        let v = match self.get("history", &q, 2, Priority::Urgent, self.0.deadline).await {
            Err(Error::NotFound | Error::Server(400)) => return Err(Error::PositionRejected),
            r => r?,
        };
        let records = v["history"].as_array().map(Vec::as_slice).unwrap_or_default();
        let more = v["nextPageToken"].is_string();
        let mut items = vec![];
        for r in records {
            let each =
                |k: &str| r[k].as_array().into_iter().flatten().filter_map(|m| Some((text(&m["message"]["id"])?, strings(&m["labelIds"]))));
            items.extend(each("messagesAdded").map(|(id, _)| Change::Added(id)));
            items.extend(each("labelsAdded").map(|(id, l)| Change::LabelsAdded(id, l)));
            items.extend(each("labelsRemoved").map(|(id, l)| Change::LabelsRemoved(id, l)));
            items.extend(each("messagesDeleted").map(|(id, _)| Change::Deleted(id)));
        }
        // Part way through, the last record is itself a valid position to continue from.
        let next = if more { records.last().map(|r| &r["id"]) } else { Some(&v["historyId"]) };
        let next = next.and_then(Value::as_str).and_then(Position::new).ok_or(Error::BadAnswer("no history ID".into()))?;
        Ok(Changes { items, next, more })
    }

    async fn header(&self, id: &str, p: Priority) -> Result<Header> {
        let v = self.get(&format!("messages/{id}"), &[("format", "metadata")], 20, p, self.0.deadline).await?;
        let h = |n: &str| header(&v["payload"], n).unwrap_or("").to_string();
        let mut to = h("To");
        if let Some(cc) = header(&v["payload"], "Cc") {
            to = if to.is_empty() { cc.into() } else { format!("{to}, {cc}") };
        }
        Ok(Header {
            thread: text(&v["threadId"]).ok_or(Error::BadAnswer("no thread".into()))?,
            labels: strings(&v["labelIds"]),
            date: v["internalDate"].as_str().and_then(|d| d.parse().ok()).ok_or(Error::BadAnswer("no date".into()))?,
            from: h("From"),
            to,
            subject: h("Subject"),
            snippet: text(&v["snippet"]).unwrap_or_default(),
            message_id: h("Message-ID"),
            reply_to: h("Reply-To"),
            references: h("References"),
            size: v["sizeEstimate"].as_i64().unwrap_or(0),
        })
    }

    async fn content(&self, id: &str, p: Priority) -> Result<Content> {
        let v = self.get(&format!("messages/{id}"), &[("format", "full")], 60, p, self.0.deadline * 2).await?;
        let mut c = Content::default();
        collect(&v["payload"], &mut c)?;
        Ok(c)
    }

    async fn attachment(&self, message: &str, id: &str, p: Priority) -> Result<Vec<u8>> {
        // The connection may be slow, but it may not go quiet for longer than the deadline.
        let v = self.get(&format!("messages/{message}/attachments/{id}"), &[], 20, p, self.0.deadline * 20).await?;
        let d = v["data"].as_str().ok_or(Error::BadAnswer("no attachment data".into()))?;
        BASE64.decode(d).map_err(|_| Error::BadAnswer("damaged attachment data".into()))
    }

    async fn search(&self, q: &Search, most: usize) -> Result<Option<Vec<String>>> {
        let (words, most) = (search_words(q), most.min(500).to_string());
        let mut query = vec![("q", words.as_str()), ("maxResults", &most)];
        query.extend(q.label.as_deref().filter(|l| *l != UNREAD).map(|l| ("labelIds", l)));
        // Google leaves these out otherwise, even when asked for them by label.
        query.extend(q.label.as_deref().filter(|l| ["SPAM", "TRASH"].contains(l)).map(|_| ("includeSpamTrash", "true")));
        let v = self.get("messages", &query, 5, Priority::Urgent, self.0.deadline).await?;
        Ok(Some(v["messages"].as_array().into_iter().flatten().filter_map(|m| text(&m["id"])).collect()))
    }

    fn waiting_for_quota(&self) -> bool {
        self.0.limit.is_waiting()
    }
}

/// A search in Gmail's own words. Everything typed is quoted, so that it can only mean itself.
fn search_words(q: &Search) -> String {
    let typed = |s: &str| pieces(s).into_iter().map(|(p, _)| format!("\"{p}\"")).collect::<Vec<_>>().join(" ");
    let mut out = vec![typed(&q.text)];
    out.extend(Some(typed(&q.from)).filter(|f| !f.is_empty()).map(|f| format!("from:({f})")));
    out.extend(Some(typed(&q.to)).filter(|t| !t.is_empty()).map(|t| format!("to:({t})")));
    out.extend(q.after.map(|a| format!("after:{}", a.div_euclid(1000))));
    out.extend(q.before.map(|b| format!("before:{}", b.div_euclid(1000) + 1)));
    let marks = [(q.with_files, "has:attachment"), (q.unread, "is:unread"), (q.flagged, "is:starred")];
    out.extend(marks.iter().filter(|m| m.0).map(|m| m.1.to_string()));
    out.retain(|s| !s.is_empty());
    out.join(" ")
}

/// Walks the parts of a message, gathering readable text and attachments.
fn collect(part: &Value, c: &mut Content) -> Result<()> {
    let body = &part["body"];
    let mime = part["mimeType"].as_str().unwrap_or("application/octet-stream").to_ascii_lowercase();
    let name = part["filename"].as_str().unwrap_or("");
    let data = body["data"].as_str().map(|d| BASE64.decode(d)).transpose().map_err(|_| Error::BadAnswer("damaged message text".into()))?;
    let children = part["parts"].as_array();
    let disposition = header(part, "Content-Disposition").unwrap_or("").trim_start().to_ascii_lowercase();
    let readable = mime == "text/plain" || mime == "text/html";
    if !name.is_empty()
        || body["attachmentId"].is_string()
        || disposition.starts_with("attachment")
        || (!readable && data.is_some() && children.is_none())
    {
        c.attachments.push(Attachment {
            part: part["partId"].as_str().unwrap_or("").into(),
            remote_id: text(&body["attachmentId"]),
            name: name.into(),
            mime,
            content_id: header(part, "Content-ID").map(|i| i.trim_matches(['<', '>', ' ']).into()),
            size: body["size"].as_i64().unwrap_or(0),
            data,
        });
        return Ok(()); // An attached message keeps its own parts to itself.
    }
    if let Some(d) = data.filter(|_| readable) {
        let s = decode(&d, header(part, "Content-Type").unwrap_or(""));
        let into = if mime == "text/plain" { &mut c.text } else { &mut c.html };
        match into {
            Some(t) => {
                t.push('\n');
                t.push_str(&s);
            }
            None => *into = Some(s),
        }
    }
    for p in children.into_iter().flatten() {
        collect(p, c)?;
    }
    Ok(())
}

/// Uses UTF-8 when the bytes are valid, else the character set the part names.
fn decode(d: &[u8], content_type: &str) -> String {
    let named = content_type
        .to_ascii_lowercase()
        .split("charset=")
        .nth(1)
        .and_then(|s| encoding_rs::Encoding::for_label(s.trim_start_matches('"').split(['"', ';', ' ']).next()?.as_bytes()));
    match (std::str::from_utf8(d), named) {
        // This one is made of plain ASCII bytes, so it always looks like valid UTF-8.
        (Ok(_), Some(e)) if e == encoding_rs::ISO_2022_JP => e.decode(d).0.into_owned(),
        (Ok(s), _) => s.into(),
        (Err(_), e) => e.unwrap_or(encoding_rs::WINDOWS_1252).decode(d).0.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_in_the_text_is_kept() {
        let now = 1_800_000_000_000;
        let at = chrono::DateTime::from_timestamp_millis(now + 90_000).unwrap().to_rfc3339();
        let wait = retry_after(&format!("User-rate limit exceeded.  Retry after {at}"), now).unwrap();
        assert_eq!(wait.as_secs(), 90);
        for none in ["User-rate limit exceeded", "Retry after a while", "Retry after 2015-06-14T23:36:29.383Z", "Retry after "] {
            assert_eq!(retry_after(none, now), None, "{none}");
        }
    }
    use serde_json::json;

    #[test]
    fn reads_nested_messages_and_character_sets() {
        let b = |d: &[u8]| BASE64.encode(d);
        let v = json!({"mimeType": "multipart/mixed", "partId": "", "parts": [
            {"partId": "0", "mimeType": "multipart/alternative", "parts": [
                {"partId": "0.0", "mimeType": "text/plain", "headers": [{"name": "content-type", "value": "text/plain; charset=\"windows-1252\""}], "body": {"data": b(b"caf\xe9")}},
                {"partId": "0.1", "mimeType": "text/html", "body": {"data": b("<p>caf\u{e9}</p>".as_bytes())}}]},
            {"partId": "1", "mimeType": "text/plain", "filename": "notes.txt", "body": {"attachmentId": "A", "size": 9}},
            {"partId": "2", "mimeType": "text/plain", "headers": [{"name": "Content-Type", "value": "text/plain; charset=iso-2022-jp"}], "body": {"data": b(b"\x1b$B$3$s\x1b(B")}},
            {"partId": "3", "mimeType": "image/png", "headers": [{"name": "Content-ID", "value": "<x@y>"}], "body": {"data": "AAEC", "size": 3}}
        ]});
        let mut c = Content::default();
        collect(&v, &mut c).unwrap();
        assert_eq!(c.text.as_deref(), Some("caf\u{e9}\n\u{3053}\u{3093}"));
        assert_eq!(c.html.as_deref(), Some("<p>caf\u{e9}</p>"));
        assert_eq!(c.attachments.len(), 2);
        assert_eq!((c.attachments[0].name.as_str(), c.attachments[0].part.as_str()), ("notes.txt", "1"));
        assert_eq!((c.attachments[1].content_id.as_deref(), c.attachments[1].data.as_deref()), (Some("x@y"), Some(&[0u8, 1, 2][..])));
    }

    #[test]
    fn connections_prefer_post_quantum_keys() {
        let p = rustls::crypto::aws_lc_rs::default_provider();
        assert_eq!(p.kx_groups[0].name(), rustls::NamedGroup::X25519MLKEM768);
    }
}
