//! The parts of the Microsoft Graph API that InWatch uses, for the same generated mailbox.
//!
//! In Exchange a message is in exactly one folder. Here that follows from its labels, see
//! [`Mailbox::folder_of`]. The `Label_` labels become categories, and `Folder_` ones become folders.
use super::*;
use axum::{
    http::{HeaderMap, Method},
    routing::{patch, put},
};

/// Microsoft's name, our label. The folder's ID is different again.
const WELL_KNOWN: [(&str, &str); 7] = [
    ("inbox", "INBOX"),
    ("sentitems", "SENT"),
    ("drafts", "DRAFT"),
    ("deleteditems", "TRASH"),
    ("junkemail", "SPAM"),
    ("archive", "ARCHIVE"),
    ("outbox", "OUTBOX"),
];
const ROOT: &str = "fid-root";

pub fn routes() -> Router<Shared> {
    let m = "/v1.0/me/messages/{id}";
    Router::new()
        .route("/v1.0/me", get(me))
        .route("/v1.0/me/outlook/masterCategories", get(categories))
        .route("/v1.0/me/mailFolders/delta", get(folders_delta))
        .route("/v1.0/me/mailFolders/{id}", get(folder))
        .route("/v1.0/me/mailFolders/{id}/messages", get(find))
        .route("/v1.0/me/mailFolders/{id}/messages/delta", get(delta))
        .route("/v1.0/me/mailFolders/inbox/messageRules", get(rules::outlook_rules).merge(post(rules::outlook_rule_new)))
        .route("/v1.0/me/mailFolders/inbox/messageRules/{id}", axum::routing::delete(rules::outlook_rule_delete))
        .route("/v1.0/me/messages", get(search_all).merge(post(create)))
        .route(m, get(message).merge(patch(update)))
        .route(&format!("{m}/send"), post(send))
        .route(&format!("{m}/move"), post(relocate))
        .route(&format!("{m}/permanentDelete"), post(remove))
        .route(&format!("{m}/attachments"), get(attachments).merge(post(attach)))
        .route(&format!("{m}/attachments/createUploadSession"), post(upload_begin))
        .route(&format!("{m}/attachments/{{a}}/$value"), get(attachment))
        .route("/upload/{n}", put(upload))
}

const MESSAGE: &str = "id categories receivedDateTime sentDateTime createdDateTime lastModifiedDateTime changeKey hasAttachments \
    internetMessageId internetMessageHeaders subject body bodyPreview uniqueBody importance parentFolderId sender from toRecipients \
    ccRecipients bccRecipients replyTo conversationId conversationIndex isDeliveryReceiptRequested isReadReceiptRequested isRead \
    isDraft webLink inferenceClassification flag";
const FOLDER: &str = "id displayName parentFolderId childFolderCount unreadItemCount totalItemCount isHidden";
const ATTACHMENT: &str = "id name contentType size isInline lastModifiedDateTime microsoft.graph.fileAttachment/contentId \
    microsoft.graph.fileAttachment/contentBytes";
/// What can be changed on any message, and what only on a draft.
const CHANGEABLE: &str =
    "categories flag importance inferenceClassification isDeliveryReceiptRequested isRead isReadReceiptRequested from sender";
const ON_DRAFTS: &str = "bccRecipients body ccRecipients internetMessageId replyTo subject toRecipients singleValueExtendedProperties";

/// Refuses what the real service refuses: options that this address does not have, and unknown properties.
#[allow(clippy::result_large_err)]
fn allow(q: &HashMap<String, String>, options: &str, properties: &str) -> Result<(), Response> {
    let has = |l: &str, x: &str| l.split_whitespace().any(|o| o == x);
    if let Some(o) = q.keys().find(|o| !has(options, o)) {
        return Err(err(400, &format!("Query option '{o}' is not allowed here")));
    }
    let select = q.get("$select").map_or("", String::as_str);
    if let Some(p) = select.split(',').find(|p| !p.is_empty() && !has(properties, p)) {
        return Err(err(400, &format!("Could not find a property named '{p}'")));
    }
    match q.get("$top").map(|t| t.parse::<u32>()) {
        Some(Err(_) | Ok(0 | 1001..)) => Err(err(400, "Invalid value for $top")),
        _ => Ok(()),
    }
}
/// Leaves only what was asked for. Extended properties never come without asking.
fn pick(mut v: Value, select: &str, expand: &str) -> Value {
    let expand = expand.to_ascii_lowercase();
    if let Some(l) = v["singleValueExtendedProperties"].as_array_mut() {
        l.retain(|p| expand.contains(&p["id"].as_str().unwrap().split("0x").nth(1).unwrap().to_ascii_lowercase()));
    }
    let wanted: Vec<&str> = select.split(',').filter(|s| !s.is_empty()).map(|s| s.rsplit('/').next().unwrap()).collect();
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| match k.as_str() {
            "singleValueExtendedProperties" => !expand.is_empty(),
            k => k == "id" || k.starts_with('@') || wanted.is_empty() || wanted.contains(&k),
        });
    }
    v
}

pub fn err(code: u16, reason: &str) -> Response {
    let body = json!({"error": {"code": reason, "message": reason}});
    (StatusCode::from_u16(code).unwrap(), Json(body)).into_response()
}
fn throttled(m: &Mailbox) -> Response {
    let mut r = err(429, "ApplicationThrottled");
    if let Some(s) = m.faults.retry_after {
        r.headers_mut().insert("retry-after", s.into());
    }
    r
}
fn gone() -> Response {
    err(404, "ErrorItemNotFound")
}

/// What stands in the Message-ID header. As far as is known, Microsoft leaves it alone.
pub fn own_id(raw: &str) -> String {
    header_of(raw, "Message-ID").trim_matches(['<', '>']).into()
}

/// Counts requests that run at the same time.
pub struct AtOnce(Shared);
impl AtOnce {
    pub fn new(s: &Shared) -> Self {
        let mut m = s.lock().unwrap();
        m.at_once += 1;
        m.most_at_once = m.most_at_once.max(m.at_once);
        AtOnce(s.clone())
    }
}
impl Drop for AtOnce {
    fn drop(&mut self) {
        self.0.lock().unwrap().at_once -= 1;
    }
}

pub(crate) fn folder_id(label: &str) -> String {
    if label.starts_with("Folder_") { label.into() } else { format!("fid-{label}") }
}

impl Mailbox {
    /// The label of the one folder a message is in.
    pub fn folder_of(&self, i: u64) -> String {
        let l = self.labels_of(i);
        if l.contains("TRASH") {
            return "TRASH".into();
        }
        let own = l.iter().find(|x| x.starts_with("Folder_") && self.user_labels.contains_key(*x));
        own.cloned().unwrap_or_else(|| ["DRAFT", "SPAM", "SENT", "INBOX"].into_iter().find(|x| l.contains(*x)).unwrap_or("ARCHIVE").into())
    }
    fn category_names(&self, i: u64) -> Vec<String> {
        self.labels_of(i).iter().filter(|l| l.starts_with("Label_")).filter_map(|l| self.user_labels.get(l).cloned()).collect()
    }
    /// Includes categories that are missing from the mailbox's own list, as really happens.
    fn all_categories(&self, i: u64) -> Vec<String> {
        let l = self.labels_of(i);
        let own = l.iter().filter(|l| l.starts_with("Label_"));
        own.map(|l| self.user_labels.get(l).cloned().unwrap_or_else(|| format!("Name of {l}"))).collect()
    }
    fn is_focused(&self, i: u64) -> bool {
        !self.labels_of(i).iter().any(|l| l.starts_with("CATEGORY_") && l != "CATEGORY_PERSONAL")
    }
    /// The labels InWatch should show for a message.
    pub fn shown_labels(&self, i: u64) -> BTreeSet<String> {
        if self.imap.is_some() {
            return self.imap_labels(i);
        }
        if !self.microsoft {
            return self.labels_of(i);
        }
        let folder = self.folder_of(i);
        let mut v: BTreeSet<String> = self.labels_of(i).into_iter().filter(|l| l == "UNREAD" || l == "STARRED").collect();
        v.extend(self.category_names(i).into_iter().map(|c| format!("category:{c}")));
        v.extend((folder == "INBOX" && self.is_focused(i)).then(|| "FOCUSED".to_string()));
        v.insert(folder);
        v
    }
    /// Deletes a folder with everything in it. Only the folder list tells about it.
    pub fn delete_folder(&mut self, id: &str) {
        let inside: Vec<u64> = self.live().filter(|i| self.folder_of(*i) == id).collect();
        self.deleted.extend(inside);
        self.user_labels.remove(id);
        self.history_id += 1;
        self.folder_changes.insert(self.history_id, id.into());
        if let Some(s) = &mut self.imap {
            s.contents.remove(id);
        }
    }
    /// The folder with this ID or well-known name.
    pub(crate) fn label_at(&self, id: &str) -> Option<String> {
        let known = WELL_KNOWN.iter().find(|w| w.0 == id).map(|w| w.1.to_string());
        known.or_else(|| self.folders().into_iter().find(|f| folder_id(f) == id))
    }
    fn folders(&self) -> Vec<String> {
        let own = self.user_labels.keys().filter(|l| l.starts_with("Folder_")).cloned();
        WELL_KNOWN.iter().map(|w| w.1.to_string()).chain(own).collect()
    }
    fn sent_of(&self, i: u64) -> Option<&Sent> {
        self.mail.get(&i).map(|n| &self.sent[*n])
    }
    /// Names and contents of a message's files.
    pub(crate) fn files_of(&self, i: u64) -> Vec<(String, Vec<u8>)> {
        let Some(s) = self.sent_of(i) else {
            return self.file_of(i).map(|name| (name, attachment_bytes(i))).into_iter().collect();
        };
        let raw = mail_parser::MessageParser::default().parse(s.raw.as_bytes());
        let inside = raw.iter().flat_map(|m| m.attachments());
        let inside = inside.map(|a| (a.attachment_name().unwrap_or_default().to_string(), a.decoded().to_vec()));
        inside.chain(s.files.iter().cloned()).collect()
    }
    fn is_hidden(&self, s: &Sent) -> bool {
        self.faults.hide_sent || s.at.elapsed() < self.faults.sent_delay
    }
    /// The readable content of a message in the demo, HTML if it has any.
    fn demo_body(&self, i: u64) -> Option<(&'static str, String)> {
        self.demo.as_ref()?;
        let v = self.message(i, true);
        let inner = v["payload"]["parts"][0]["parts"].as_array()?;
        let part = |mime: &str| inner.iter().find(|p| p["mimeType"] == mime)?["body"]["data"].as_str();
        let (kind, data) = part("text/html").map(|d| ("html", d)).or(part("text/plain").map(|d| ("text", d)))?;
        Some((kind, String::from_utf8(B64.decode(data).ok()?).ok()?))
    }
    /// The name of its attached file.
    fn file_of(&self, i: u64) -> Option<String> {
        if self.demo.is_none() {
            return has_attachment(i).then(|| format!("file-{i}.pdf"));
        }
        self.message(i, true)["payload"]["parts"][1]["filename"].as_str().map(str::to_string)
    }
    /// Changes whenever the message does.
    fn tag(&self, i: u64) -> String {
        let l: Vec<String> = self.labels_of(i).into_iter().collect();
        format!("W/\"{}\"", l.join(" "))
    }
    /// Someone writes a draft on another device.
    pub fn write_draft(&mut self, raw: &str) -> u64 {
        let i = self.total;
        self.total += 1;
        self.labels.insert(i, BTreeSet::from(["DRAFT".to_string()]));
        self.drafts.insert(id_of(i), Mail { raw: raw.into(), thread: id_of(i), ..Mail::default() });
        self.log("messagesAdded", i, None, None);
        i
    }
    /// Someone goes on writing it. At Microsoft it keeps its ID.
    pub fn edit_draft(&mut self, i: u64, raw: &str) {
        self.drafts.get_mut(&id_of(i)).expect("a draft").raw = raw.into();
        self.log("messagesAdded", i, None, Some(self.folder_of(i)));
    }
    fn graph_message(&self, i: u64) -> Value {
        let g = self.message(i, false);
        let draft = self.drafts.get(&id_of(i));
        let h = |n: &str| {
            if let Some(d) = draft {
                return decoded(&header_of(&d.raw, n));
            }
            let all = g["payload"]["headers"].as_array().unwrap();
            all.iter().find(|h| h["name"] == n).and_then(|h| h["value"].as_str()).unwrap_or("").to_string()
        };
        let person = |s: &str| {
            let (n, a) = s.rsplit_once('<').unwrap_or(("", s));
            json!({"emailAddress": {"name": n.trim().trim_matches('"'), "address": a.trim_end_matches('>')}})
        };
        let people = |s: String| s.split(", ").filter(|x| !x.is_empty()).map(person).collect::<Vec<_>>();
        let ms: u64 = g["internalDate"].as_str().unwrap().parse().unwrap();
        let mut more = vec![json!({"id": "Integer 0xe08", "value": g["sizeEstimate"].to_string()})];
        let refs = h("References");
        if !refs.is_empty() {
            more.push(json!({"id": "String 0x1039", "value": refs}));
        }
        let mut v = json!({
            "id": id_of(i), "@odata.etag": self.tag(i), "parentFolderId": folder_id(&self.folder_of(i)),
            "conversationId": draft.map_or(g["threadId"].clone(), |d| json!(d.thread)), "receivedDateTime": rfc3339(ms / 1000), "from": person(&h("From")),
            "toRecipients": people(h("To")), "ccRecipients": people(h("Cc")), "replyTo": [], "subject": h("Subject"),
            "bodyPreview": g["snippet"], "internetMessageId": h("Message-ID"), "isRead": !self.labels_of(i).contains("UNREAD"),
            "flag": {"flagStatus": if self.labels_of(i).contains("STARRED") { "flagged" } else { "notFlagged" }},
            "categories": self.all_categories(i), "inferenceClassification": if self.is_focused(i) { "focused" } else { "other" },
            "singleValueExtendedProperties": more, "isDraft": draft.is_some()
        });
        if let Some(m) = self.meetings.get(&i) {
            let mut m = m.as_object().unwrap().clone();
            let name = m.remove("GlobalObjectId");
            let more = v["singleValueExtendedProperties"].as_array_mut().unwrap();
            more.push(json!({"id": "Binary {6ed8da90-450b-101b-98da-00aa003f1305} Id 0x3", "value": name}));
            v.as_object_mut().unwrap().extend(m);
        }
        v
    }
}

pub fn rfc3339(secs: u64) -> String {
    let (days, s) = ((secs / 86400) as i64 + 719_468, secs % 86400);
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

async fn me(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("me", 1) {
        return throttled(&m);
    }
    let (me, first) = (&m.address, format!("SMTP:{}", m.address));
    let addresses = [first.as_str(), "smtp:support@example.com", "smtp:me@example.onmicrosoft.com", "SIP:me@example.com"];
    Json(json!({"displayName": "Me", "mail": me, "userPrincipalName": me, "proxyAddresses": addresses})).into_response()
}
async fn categories(State(s): State<Shared>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("categories", 1) {
        return throttled(&m);
    }
    let l: Vec<_> = m.user_labels.iter().filter(|(k, _)| k.starts_with("Label_")).map(|(_, n)| json!({"displayName": n})).collect();
    Json(json!({"value": l})).into_response()
}
async fn folder(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("folder", 1) {
        return throttled(&m);
    }
    match m.label_at(&id).filter(|l| m.faults.lost_folder.as_ref() != Some(l)) {
        Some(l) => Json(json!({"id": folder_id(&l)})).into_response(),
        None => err(404, "ErrorItemNotFound"),
    }
}

/// Microsoft's links differ each time, also when nothing has happened.
fn unique() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
/// The position in a link: `$deltatoken=<history>` or `$skiptoken=<below>:<history>`. After a `~` follow
/// the properties that were asked for at the beginning.
fn position(q: &HashMap<String, String>) -> Option<(Option<u64>, u64)> {
    let place = |k: &str| q.get(k).map(|t| t.split(['~', '-']).next().unwrap());
    if let Some(d) = place("$deltatoken") {
        return Some((None, d.parse().unwrap_or(0)));
    }
    let (below, h) = place("$skiptoken")?.split_once(':')?;
    Some((Some(below.parse().ok()?), h.parse().ok()?))
}

async fn folders_delta(State(s): State<Shared>, Query(q): Params) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("folders", 1) {
        return throttled(&m);
    }
    if let Err(r) = allow(&q, "$select $deltatoken $skiptoken", FOLDER) {
        return r;
    }
    let since = position(&q).map(|p| p.1);
    if since.is_some_and(|h| h < m.faults.oldest_history) {
        return err(410, "syncStateNotFound");
    }
    let mut value = vec![];
    let mut folders = m.folders();
    let lost = m.faults.lost_folder.clone();
    folders.retain(|f| lost.as_ref() != Some(f));
    let changed: Option<BTreeSet<String>> = since.map(|h| {
        let mut c: BTreeSet<String> = m.folder_changes.range(h + 1..).map(|x| x.1.clone()).collect();
        if !m.faults.hide_counts {
            for x in m.moves.range(h + 1..).map(|x| x.1) {
                c.extend(x.from.clone());
                c.extend(m.is_live(x.index).then(|| m.folder_of(x.index)));
            }
        }
        c
    });
    for f in &folders {
        if changed.as_ref().is_none_or(|c| c.contains(f)) {
            let name = m.user_labels.get(f).unwrap_or(f);
            let parent = if f == "Folder_2" { "Folder_1" } else { ROOT };
            value.push(json!({"id": folder_id(f), "displayName": name, "parentFolderId": parent, "totalItemCount": 1}));
        }
    }
    if since.is_none() {
        // Asking such a folder for its messages is not possible.
        value.push(
            json!({"@odata.type": "#microsoft.graph.mailSearchFolder", "id": "fid-search", "displayName": "Found", "parentFolderId": ROOT}),
        );
    } else if let Some(l) = &lost {
        value.retain(|v| v["id"] != folder_id(l));
        value.push(json!({"id": folder_id(l), "@removed": {"reason": "deleted"}}));
    }
    for f in changed.iter().flatten().filter(|f| f.starts_with("Folder_") && !folders.contains(f)) {
        value.push(json!({"id": f, "@removed": {"reason": "deleted"}}));
    }
    let link = format!("{}/v1.0/me/mailFolders/delta?$deltatoken={}-{}", m.url, m.history_id, unique());
    Json(json!({"value": value, "@odata.deltaLink": link})).into_response()
}

async fn delta(State(s): State<Shared>, Path(id): Path<String>, Query(q): Params, h: HeaderMap) -> Response {
    if q.contains_key("$expand") {
        // Word for word what the real service says. Its documentation does not mention it.
        return err(400, "Parsing OData Select and Expand failed: Value cannot be null. (Parameter 'initialState')");
    }
    if let Err(r) = allow(&q, "$select $orderby $filter $top $deltatoken $skiptoken", MESSAGE) {
        return r;
    }
    if q.get("$orderby").is_some_and(|o| o != "receivedDateTime desc") || q.contains_key("$filter") {
        return err(400, "InWatch has no need for this, and Microsoft hardly supports it");
    }
    // Part of every link, so it cannot be changed on the way.
    let select = q.get("$select").cloned();
    let select = select.or_else(|| Some(q.get("$deltatoken").or(q.get("$skiptoken"))?.split_once('~')?.1.into())).unwrap_or_default();
    let hang = {
        let mut m = s.lock().unwrap();
        if !m.charge(if q.contains_key("$deltatoken") { "history" } else { "list" }, 1) {
            return throttled(&m);
        }
        m.faults.hang_label.as_ref().is_some_and(|l| folder_id(l) == id)
    };
    if hang {
        return never().await;
    }
    let mut m = s.lock().unwrap();
    let Some(label) = m.folders().into_iter().find(|f| folder_id(f) == id && m.faults.lost_folder.as_ref() != Some(f)) else {
        return gone();
    };
    let prefer = h.get("prefer").and_then(|h| h.to_str().ok()).unwrap_or("");
    let size = prefer.split("maxpagesize=").nth(1).and_then(|n| n.split(',').next()?.trim().parse().ok()).unwrap_or(10usize);
    let size = if m.faults.history_page == 0 { size } else { size.min(m.faults.history_page * 50) };
    let url = m.url.clone();
    let link = |kind: &str, at: String| format!("{url}/v1.0/me/mailFolders/{id}/messages/delta?${kind}={at}-{}~{select}", unique());
    if m.faults.heavy_page > 0 && size > m.faults.heavy_page {
        *m.requests.entry("too heavy").or_default() += 1;
        return err(504, "UnknownError");
    }
    let at = position(&q);
    if at.is_some_and(|(_, h)| h < m.faults.oldest_history) {
        *m.requests.entry("history rejected").or_default() += 1;
        return err(410, "syncStateNotFound");
    }
    if let Some((None, since)) = at {
        // Changes. Several to one message are reported once, as it is now.
        let mut seen: BTreeMap<u64, (bool, bool, bool)> = BTreeMap::new();
        let mut end = m.history_id;
        let most = if m.faults.history_page == 0 { size } else { m.faults.history_page };
        for (n, x) in m.moves.range(since + 1..) {
            if seen.len() == most && !seen.contains_key(&x.index) {
                end = n - 1;
                break;
            }
            let from_here = x.from.as_ref() == Some(&label);
            let e = seen.entry(x.index).or_insert((false, true, true));
            *e = (e.0 || from_here, e.1 && x.only_read, e.2 && x.from.as_ref() != Some(&x.to));
        }
        let returns: HashSet<u64> = {
            let left = m.moves.values().filter(|x| x.from.as_ref() == Some(&label) && x.to != label);
            left.map(|x| x.index).collect()
        };
        let mut value = vec![];
        for (i, (was_here, only_read, only_moved)) in seen {
            if m.is_live(i) && m.folder_of(i) == label {
                if only_moved && returns.contains(&i) {
                    // A known fault: with lasting IDs, a message that comes back is not reported.
                    *m.requests.entry("return kept quiet").or_default() += 1;
                    continue;
                }
                let mut v = pick(m.graph_message(i), &select, "");
                if only_read {
                    v = json!({"id": v["id"], "isRead": v["isRead"]});
                }
                value.push(v);
            } else if was_here {
                value.push(json!({"id": id_of(i), "@removed": {"reason": "deleted"}}));
            }
        }
        let more = end < m.history_id;
        let next = link("deltatoken", end.to_string());
        return Json(json!({"value": value, (if more { "@odata.nextLink" } else { "@odata.deltaLink" }): next})).into_response();
    }
    // The first walk through the folder, newest first.
    let (below, h) = at.map_or((m.total, m.history_id), |(b, h)| (b.unwrap_or(m.total), h));
    // Pages can be shorter than asked for, repeat a message, or have nothing on them.
    let size = size.saturating_sub((below % 7) as usize).max(1);
    let mut page: Vec<u64> = (0..below.min(m.total)).rev().filter(|i| m.is_live(*i) && m.folder_of(*i) == label).take(size).collect();
    let last = page.last().copied();
    if below > 0 && below < m.total && m.is_live(below) && m.folder_of(below) == label {
        page.insert(0, below);
    }
    let value: Vec<_> = page.iter().map(|i| pick(m.graph_message(*i), &select, "")).collect();
    if let Some(last) = last {
        let next = link("skiptoken", format!("{}:{h}", if page.len() < size { 0 } else { last }));
        return Json(json!({"value": value, "@odata.nextLink": next})).into_response();
    }
    Json(json!({"value": value, "@odata.deltaLink": link("deltatoken", h.to_string())})).into_response()
}

/// Searches, and lists the newest messages of all folders.
async fn search_all(State(s): State<Shared>, Query(q): Params) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("find", 1) {
        return throttled(&m);
    }
    if let Err(r) = allow(&q, "$select $search $orderby $top", MESSAGE) {
        return r;
    }
    if q.contains_key("$search") && q.contains_key("$orderby") {
        return err(400, "The query parameter '$orderby' is not supported with '$search'");
    }
    let everything = String::from("\"\"");
    search(&m, q.get("$search").unwrap_or(&everything), |_| true)
}
fn search(m: &Mailbox, words: &str, here: impl Fn(u64) -> bool) -> Response {
    let Some(q) = words.strip_prefix('"').and_then(|w| w.strip_suffix('"')) else {
        return err(400, "Syntax error: the search has to be in quotation marks");
    };
    let q = q.replace("\\\"", "\"");
    let l: Vec<_> = m.live().filter(|i| here(*i) && m.answers(*i, &q)).take(250).map(|i| json!({"id": id_of(i)})).collect();
    Json(json!({"value": l})).into_response()
}
/// Finding messages by permanent ID, and the newest ones of the inbox.
async fn find(State(s): State<Shared>, Path(id): Path<String>, Query(q): Params) -> Response {
    if q.get("$filter").is_some_and(|f| f.starts_with("receivedDateTime")) {
        let wait = s.lock().unwrap().faults.slow_facts;
        tokio::time::sleep(wait).await;
    }
    let mut m = s.lock().unwrap();
    if !m.charge(if id == "drafts" { "drafts.list" } else { "find" }, 1) {
        return throttled(&m);
    }
    if let Some(words) = q.get("$search") {
        if let Err(r) = allow(&q, "$select $search $top", MESSAGE) {
            return r;
        }
        return search(&m, words, |i| folder_id(&m.folder_of(i)) == id || m.label_at(&id) == Some(m.folder_of(i)));
    }
    if let Err(r) = allow(&q, "$select $orderby $filter $top $skip $expand", MESSAGE) {
        return r;
    }
    let (select, expand) = (q.get("$select").map_or("", String::as_str), q.get("$expand").map_or("", String::as_str));
    // Whatever sorts has to come first in the filter.
    if let (Some(f), Some(o)) = (q.get("$filter"), q.get("$orderby"))
        && !f.starts_with(o.split(' ').next().unwrap())
    {
        return err(400, "InefficientFilter");
    }
    let Some(filter) = q.get("$filter") else {
        let top = q.get("$top").and_then(|t| t.parse().ok()).unwrap_or(10);
        let l: Vec<_> = m.live().filter(|i| m.folder_of(*i) == "INBOX").take(top).map(|i| json!({"id": id_of(i)})).collect();
        return Json(json!({"value": l})).into_response();
    };
    if let Some((from, to)) = filter.strip_prefix("receivedDateTime ge ").and_then(|f| f.split_once(" and receivedDateTime le ")) {
        // Newer messages have higher numbers, so only the ends of the range have to be found.
        let date = |i: u64| m.graph_message(i)["receivedDateTime"].as_str().unwrap().to_string();
        let first_from = |wanted: &dyn Fn(&str) -> bool| {
            let (mut low, mut high) = (0, m.total);
            while low < high {
                let middle = (low + high) / 2;
                if wanted(&date(middle)) { high = middle } else { low = middle + 1 }
            }
            low
        };
        // Times are kept more precisely than they are shown, so a message is always a little later than it says.
        let (start, end) = (first_from(&|d| d >= from), first_from(&|d| d >= to));
        let top = q.get("$top").and_then(|t| t.parse().ok()).unwrap_or(10);
        let here = (start..end).rev().filter(|i| m.is_live(*i) && folder_id(&m.folder_of(*i)) == id).take(top);
        let l: Vec<_> = here.map(|i| pick(m.graph_message(i), select, expand)).collect();
        return Json(json!({"value": l})).into_response();
    }
    let ids: Vec<&str> = filter.split(" or ").filter_map(|f| f.strip_prefix("internetMessageId eq '<")?.strip_suffix(">'")).collect();
    let value: Vec<_> = if id == "drafts" {
        let here = |k: &str| index_of(k).is_some_and(|i| m.folder_of(i) == "DRAFT");
        let found = m.drafts.iter().filter(|(k, d)| here(k) && ids.contains(&own_id(&d.raw).as_str()));
        found.map(|(k, d)| json!({"id": k, "internetMessageId": format!("<{}>", own_id(&d.raw))})).collect()
    } else {
        let found = m.sent.iter().filter(|x| ids.contains(&x.message_id.as_str()) && !m.is_hidden(x) && m.is_live(x.index));
        found.map(|x| json!({"id": id_of(x.index)})).collect()
    };
    Json(json!({"value": value})).into_response()
}

async fn message(State(s): State<Shared>, Path(id): Path<String>, Query(q): Params) -> Response {
    let select = q.get("$select").cloned().unwrap_or_default();
    let expand = q.get("$expand").cloned().unwrap_or_default();
    if let Err(r) = allow(&q, "$select $expand", MESSAGE) {
        return r;
    }
    let content = select.split(',').any(|s| s == "body");
    let hang = {
        let mut m = s.lock().unwrap();
        if !m.charge(
            if content {
                "content"
            } else if select == "parentFolderId" {
                "look up"
            } else {
                "header"
            },
            1,
        ) {
            return throttled(&m);
        }
        if m.faults.error_ids.contains(&id) {
            return err(500, "ErrorInternalServerError");
        }
        if m.faults.garbage_ids.contains(&id) {
            return "{\"id\": 7, \"body\": [".into_response();
        }
        m.faults.hang_ids.contains(&id) || (content && m.faults.hold_content.contains(&id))
    };
    if hang {
        return never().await;
    }
    let m = s.lock().unwrap();
    let Some(i) = index_of(&id).filter(|i| m.is_live(*i)) else { return gone() };
    if m.sent_of(i).is_some_and(|x| m.is_hidden(x)) {
        return gone();
    }
    if content {
        let written = m.drafts.get(&id).and_then(|d| Some(("html", d.raw.split_once("\r\n\r\n")?.1.to_string())));
        let written = written.or_else(|| m.written_body(i)).or_else(|| m.demo_body(i));
        let (kind, text) = written.unwrap_or_else(|| ("html", format!("<p>Body of message {i}.</p>")));
        let mut v = m.graph_message(i);
        v["hasAttachments"] = json!(!m.files_of(i).is_empty());
        v["body"] = json!({"contentType": kind, "content": text});
        return Json(pick(v, &select, &expand)).into_response();
    }
    Json(pick(m.graph_message(i), &select, &expand)).into_response()
}

async fn attachments(State(s): State<Shared>, Path(id): Path<String>, Query(q): Params) -> Response {
    let mut m = s.lock().unwrap();
    if let Err(r) = allow(&q, "$select $top $skip", ATTACHMENT) {
        return r;
    }
    let Some(select) = q.get("$select") else { return err(400, "InWatch would download every file with this") };
    if !m.charge("attachments", 1) {
        return throttled(&m);
    }
    let Some(i) = index_of(&id).filter(|i| m.is_live(*i)) else { return gone() };
    let files = m.files_of(i);
    let l = files.iter().enumerate().map(|(n, (name, data))| {
        // Microsoft's sizes include some of its own data.
        let v = json!({"@odata.type": "#microsoft.graph.fileAttachment", "id": format!("att-{i}-{n}"),
            "name": name, "contentType": if name.ends_with(".ics") { "text/calendar" } else { "application/pdf" }, "size": data.len() + 214, "contentId": null, "isInline": false});
        pick(v, select, "")
    });
    Json(json!({"value": l.collect::<Vec<_>>()})).into_response()
}
async fn attachment(State(s): State<Shared>, Path((id, a)): Path<(String, String)>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("attachment", 1) {
        return throttled(&m);
    }
    let Some(i) = index_of(&id).filter(|i| m.is_live(*i)) else { return gone() };
    let n = a.strip_prefix(&format!("att-{i}-")).and_then(|n| n.parse::<usize>().ok());
    let Some((_, data)) = n.and_then(|n| m.files_of(i).into_iter().nth(n)) else { return gone() };
    let whole = data.len();
    if m.faults.cut_attachments + m.faults.short_attachments == 0 {
        return data.into_response();
    }
    m.faults.cut_attachments = m.faults.cut_attachments.saturating_sub(1);
    m.faults.short_attachments = m.faults.short_attachments.saturating_sub(1);
    let parts = [Ok(data[..(mix(m.count("attachment")) % whole as u64) as usize].to_vec()), Err(std::io::Error::other("cut"))];
    ([("content-length", whole.to_string())], Body::from_stream(futures_util::stream::iter(parts))).into_response()
}

// ---- Sending ----

async fn create(State(s): State<Shared>, h: HeaderMap, body: String) -> Response {
    use base64::engine::general_purpose::STANDARD;
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.create", 1) {
        return throttled(&m);
    }
    if body.len() > 4 << 20 {
        return err(413, "ErrorMessageSizeExceeded");
    }
    let raw = STANDARD.decode(&body).ok().and_then(|b| String::from_utf8(b).ok());
    let Some(raw) = raw.filter(|_| h.get("content-type").is_some_and(|t| t == "text/plain")) else {
        return err(400, "Invalid base64 string for MIME content");
    };
    // Exchange finds the conversation by the message this one answers.
    let answers = header_of(&raw, "In-Reply-To");
    let answers = answers.trim_matches(['<', '>']);
    let answered = answers.strip_prefix("gen-").or_else(|| answers.strip_prefix("demo-"));
    let answered = answered.and_then(|r| r.split('@').next()?.parse::<u64>().ok());
    let ours = m.sent.iter().find(|s| s.message_id == answers).map(|s| m.threads[&s.index].clone());
    let thread = ours.or_else(|| answered.map(|i| id_of(i - i % 3)));
    // The draft already has the ID that the sent message will have, and shows up in Drafts at once.
    let i = m.write_draft(&raw);
    if let Some(t) = thread {
        m.drafts.get_mut(&id_of(i)).unwrap().thread = t;
    }
    (StatusCode::CREATED, Json(json!({"id": id_of(i), "isDraft": true}))).into_response()
}

async fn relocate(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<Value>) -> Response {
    let hang = {
        let mut m = s.lock().unwrap();
        if !m.charge("move", 1) {
            return throttled(&m);
        }
        if m.faults.refuse_change_ids.contains(&id) {
            return err(400, "ErrorMoveCopyFailed");
        }
        let Some(to) = m.label_at(b["destinationId"].as_str().unwrap_or("")) else { return gone() };
        let Some(i) = index_of(&id).filter(|i| m.is_live(*i)) else { return gone() };
        if !m.faults.hang_changes {
            m.put(i, &to);
        }
        m.faults.hang_changes
    };
    if hang { never().await } else { (StatusCode::CREATED, Json(json!({"id": id}))).into_response() }
}

/// Marks a message that is not a draft.
async fn mark(s: Shared, i: u64, h: HeaderMap, b: Value) -> Response {
    let hang = {
        let mut m = s.lock().unwrap();
        if !m.charge("mark", 1) {
            return throttled(&m);
        }
        if m.faults.refuse_change_ids.contains(&id_of(i)) {
            return err(400, "ErrorInvalidRequest");
        }
        if h.get("if-match").is_some_and(|t| t.to_str().ok() != Some(&m.tag(i))) {
            return err(412, "ErrorIrresolvableConflict");
        }
        if !m.faults.hang_changes {
            if let Some(r) = b["isRead"].as_bool() {
                m.relabel(i, "UNREAD", !r);
            }
            if let Some(f) = b["flag"]["flagStatus"].as_str() {
                m.relabel(i, "STARRED", f == "flagged");
            }
            if let Some(c) = b["inferenceClassification"].as_str() {
                for l in ["CATEGORY_PROMOTIONS", "CATEGORY_UPDATES", "CATEGORY_SOCIAL"] {
                    m.relabel(i, l, c == "other" && l == "CATEGORY_UPDATES");
                }
            }
            if let Some(c) = b["categories"].as_array() {
                for l in (0..10).map(|n| format!("Label_{n}")) {
                    let name = m.user_labels.get(&l).cloned().unwrap_or_else(|| format!("Name of {l}"));
                    m.relabel(i, &l, c.iter().any(|x| *x == name));
                }
            }
        }
        m.faults.hang_changes
    };
    if hang { never().await } else { Json(json!({"id": id_of(i)})).into_response() }
}

async fn update(State(s): State<Shared>, Path(id): Path<String>, h: HeaderMap, Json(b): Json<Value>) -> Response {
    let known = |l: &str| b.as_object().is_some_and(|o| o.keys().all(|k| l.split_whitespace().any(|x| x == k)));
    if !known(&format!("{CHANGEABLE} {ON_DRAFTS}")) {
        return err(400, "RequestBodyRead");
    }
    let marked = {
        let m = s.lock().unwrap();
        index_of(&id).filter(|i| m.may_change && m.is_live(*i) && known(CHANGEABLE))
    };
    if let Some(i) = marked {
        return mark(s, i, h, b).await;
    }
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.update", 1) {
        return throttled(&m);
    }
    let sent = index_of(&id).is_some_and(|i| m.is_live(i));
    let Some(d) = m.drafts.get_mut(&id) else {
        return if sent { err(400, "ErrorInvalidPropertyForUpdate") } else { gone() };
    };
    if let Some(new) = b["internetMessageId"].as_str() {
        d.raw = d.raw.replacen(&format!("<{}>", own_id(&d.raw)), new, 1);
    }
    d.nobody |= b["toRecipients"].as_array().is_some_and(Vec::is_empty);
    let i = index_of(&id).unwrap();
    let folder = m.folder_of(i);
    m.log("messagesAdded", i, None, Some(folder));
    Json(json!({"id": id, "isDraft": true})).into_response()
}

async fn remove(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.delete", 1) {
        return throttled(&m);
    }
    if m.drafts.remove(&id).is_some() {
        m.delete(index_of(&id));
        return StatusCode::NO_CONTENT.into_response();
    }
    if index_of(&id).is_some_and(|i| m.is_live(i)) {
        m.writes.push("deleted a message that is not a draft".into());
    }
    gone()
}

async fn attach(State(s): State<Shared>, Path(id): Path<String>, body: String) -> Response {
    use base64::engine::general_purpose::STANDARD;
    let mut m = s.lock().unwrap();
    // Both limits count in the same kind of MB.
    if body.len() > if m.faults.upload_minimum == 3_000_000 { 4_000_000 } else { 4 << 20 } {
        return err(413, "RequestEntityTooLarge");
    }
    let Ok(b) = serde_json::from_str::<Value>(&body) else { return err(400, "RequestBodyRead") };
    if !m.charge("drafts.attach", 1) {
        return throttled(&m);
    }
    if m.faults.refuse_files > 0 {
        m.faults.refuse_files -= 1;
        return err(503, "backendError");
    }
    let data = b["contentBytes"].as_str().and_then(|d| STANDARD.decode(d).ok());
    let Some(data) = data.filter(|d| d.len() < 3 << 20) else { return err(413, "ErrorAttachmentSizeLimitExceeded") };
    let Some(d) = m.drafts.get_mut(&id) else { return gone() };
    d.files.push((b["name"].as_str().unwrap_or("").into(), data));
    (StatusCode::CREATED, Json(json!({"id": "x"}))).into_response()
}
async fn upload_begin(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<Value>) -> Response {
    let mut m = s.lock().unwrap();
    if !m.charge("drafts.upload", 1) {
        return throttled(&m);
    }
    let a = &b["AttachmentItem"];
    let least = if m.faults.upload_minimum == 0 { 3 << 20 } else { m.faults.upload_minimum };
    if a["size"].as_u64().is_none_or(|n| n < least) {
        return err(400, "ErrorAttachmentSizeShouldNotBeLessThanMinimumSize");
    }
    m.uploads.push((id, a["name"].as_str().unwrap_or("").into(), vec![]));
    (StatusCode::CREATED, Json(json!({"uploadUrl": format!("{}/upload/{}", m.url, m.uploads.len() - 1)}))).into_response()
}
async fn upload(State(s): State<Shared>, method: Method, Path(n): Path<usize>, h: HeaderMap, body: axum::body::Bytes) -> Response {
    assert_eq!(method, Method::PUT);
    assert!(h.get("authorization").is_none(), "an upload address must not be given the sign-in");
    let mut m = s.lock().unwrap();
    let range = h["content-range"].to_str().unwrap().trim_start_matches("bytes ").to_string();
    let (span, total) = range.split_once('/').unwrap();
    let start: usize = span.split_once('-').unwrap().0.parse().unwrap();
    let (id, name, data) = &mut m.uploads[n];
    if data.len() != start || body.len() > 4 << 20 {
        return err(400, "ErrorInvalidRange");
    }
    data.extend_from_slice(&body);
    if data.len().to_string() == total {
        let (id, file) = (id.clone(), (std::mem::take(name), std::mem::take(data)));
        let Some(d) = m.drafts.get_mut(&id) else { return gone() };
        d.files.push(file);
        return StatusCode::CREATED.into_response();
    }
    Json(json!({"nextExpectedRanges": [data.len().to_string()]})).into_response()
}

async fn send(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let lost = {
        let mut m = s.lock().unwrap();
        if !m.charge("drafts.send", 1) {
            return throttled(&m);
        }
        if m.faults.hang_sending {
            true
        } else if m.faults.lose_send_requests > 0 {
            m.faults.lose_send_requests -= 1;
            true
        } else {
            let to = m.drafts.get(&id).map(|d| (d.nobody, header_of(&d.raw, "To")));
            if to.as_ref().is_some_and(|t| t.0) {
                return err(400, "ErrorInvalidRecipients");
            }
            if m.faults.refuse_recipient.as_ref().is_some_and(|r| to.is_some_and(|t| t.1.contains(r))) {
                return err(400, "Invalid To header");
            }
            let Some(d) = m.drafts.remove(&id) else {
                let sent = index_of(&id).is_some_and(|i| m.is_live(i));
                return if sent { err(400, "ErrorInvalidOperation") } else { gone() };
            };
            m.accept(d, index_of(&id));
            let lost = m.faults.lose_send_answers > 0;
            m.faults.lose_send_answers = m.faults.lose_send_answers.saturating_sub(1);
            lost
        }
    };
    if lost {
        return never().await;
    }
    StatusCode::ACCEPTED.into_response()
}
