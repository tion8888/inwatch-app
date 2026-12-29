//! Requests to a WebDAV server (RFC 4918), which is what CalDAV is built on.
use crate::{
    auth::http_client,
    google::connection,
    links::is_same_owner,
    provider::{Error, Result},
};
use reqwest::{Method, Url, header::HeaderMap};
use roxmltree::{Document, Node};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// No calendar page is this large. It keeps a broken server from filling the memory.
const MOST: usize = 64 << 20;

pub(super) struct Dav {
    http: reqwest::Client,
    user: String,
    password: String,
    /// The calendar server the person agreed to. Nothing else gets the password.
    home: String,
    wait: Duration,
    /// The server asked for a pause until then.
    pause: Mutex<Option<Instant>>,
}

pub(super) struct Reply {
    pub headers: HeaderMap,
    pub body: String,
    /// Where the answer came from, after any redirects.
    pub url: Url,
}
impl Reply {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

/// The password only ever travels encrypted. This computer itself is the one exception.
fn is_safe(u: &Url) -> bool {
    u.scheme() == "https" || matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

impl Dav {
    pub fn new(server: &str, user: &str, password: &str, wait: Duration) -> Self {
        let home = Url::parse(server).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        Dav { http: http_client(wait), user: user.into(), password: password.into(), home, wait, pause: Mutex::default() }
    }

    pub async fn call(&self, m: &str, url: &Url, headers: &[(&'static str, &str)], body: Option<(&str, String)>) -> Result<Reply> {
        if self.pause.lock().unwrap().is_some_and(|t| Instant::now() < t) {
            return Err(Error::RateLimited);
        }
        let method = Method::from_bytes(m.as_bytes()).expect("a method name");
        let saves = matches!(m, "PUT" | "DELETE");
        let mut url = url.clone();
        for _ in 0..6 {
            if !is_safe(&url) {
                return Err(Error::Refused("this calendar server does not use an encrypted connection".into()));
            }
            // A redirect or an answer can name any server. iCloud, for one, answers at `caldav.icloud.com` and keeps the
            // calendars at `p42-caldav.icloud.com`.
            let host = url.host_str().unwrap_or_default();
            if !is_same_owner(&self.home, host) {
                let home = &self.home;
                return Err(Error::Refused(format!(
                    "{home} sends InWatch on to {host}. To keep your password safe, InWatch does not follow. If your calendars really are there, enter {host} as the calendar server"
                )));
            }
            let mut r = self.http.request(method.clone(), url.clone()).basic_auth(&self.user, Some(&self.password)).timeout(self.wait);
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            if let Some((kind, b)) = &body {
                r = r.header("content-type", *kind).body(b.clone());
            }
            let mut r = r.send().await.map_err(connection)?;
            let status = r.status().as_u16();
            let head = r.headers().clone();
            let mut all = vec![];
            while let Some(c) = r.chunk().await.map_err(connection)? {
                all.extend_from_slice(&c);
                if all.len() > MOST {
                    return Err(Error::BadAnswer("the answer is far too large".into()));
                }
            }
            let reply = Reply { headers: head, body: String::from_utf8_lossy(&all).into_owned(), url: url.clone() };
            match status {
                200..=299 => return Ok(reply),
                301 | 302 | 307 | 308 => {
                    url = url.join(reply.header("location")).map_err(|_| Error::BadAnswer("a redirect to nowhere".into()))?;
                }
                _ => {
                    if matches!(status, 429 | 503)
                        && let Ok(s) = reply.header("retry-after").trim().parse::<u64>()
                    {
                        *self.pause.lock().unwrap() = Some(Instant::now() + Duration::from_secs(s.min(600)));
                    }
                    return Err(failure(status, &reply.body, saves));
                }
            }
        }
        Err(Error::BadAnswer("too many redirects".into()))
    }

    /// A question whose answer is a list of resources.
    pub async fn ask(&self, m: &str, url: &Url, depth: &str, body: String) -> Result<(Reply, String)> {
        let r = self.call(m, url, &[("depth", depth)], Some(("application/xml; charset=utf-8", body))).await?;
        let xml = clean(&r.body);
        Ok((r, xml))
    }
}

/// What the server says went wrong, such as `no-uid-conflict`.
fn reason(body: &str) -> Option<String> {
    let xml = clean(body);
    let d = Document::parse(&xml).ok()?;
    let e = d.root_element();
    if e.tag_name().name() != "error" {
        return None;
    }
    let text = |n: &str| e.descendants().find(|x| x.tag_name().name() == n).and_then(|x| x.text()).map(|t| t.trim().to_string());
    let name = || e.children().find(Node::is_element).map(|x| x.tag_name().name().replace('-', " "));
    text("responsedescription").or_else(|| text("message")).filter(|t| !t.is_empty()).or_else(name)
}

fn failure(status: u16, body: &str, saves: bool) -> Error {
    let why = || reason(body);
    match status {
        401 => Error::SignIn("the calendar service rejected the name or password".into()),
        404 | 410 => Error::NotFound,
        429 => Error::RateLimited,
        412 => Error::Server(412),
        // Someone else is writing it at this moment.
        423 => Error::NoAnswer,
        507 if saves => Error::Refused("there is no space left".into()),
        400..=499 if saves => Error::Refused(why().unwrap_or_else(|| format!("it gave no reason ({status})"))),
        // A sync token that no longer works is named like this.
        403 | 409 if why().is_some_and(|w| w.contains("sync token")) => Error::PositionRejected,
        403 => Error::Denied(why().unwrap_or_else(|| "it gave no reason".into())),
        _ => Error::Server(status),
    }
}

/// XML does not allow every character, but events contain them anyway.
fn clean(s: &str) -> String {
    let ok = |c: char| matches!(c, '\t' | '\n' | '\r' | ' '..='\u{fffd}' | '\u{10000}'..);
    let mut out: String = s.trim_start_matches('\u{feff}').chars().filter(|c| ok(*c)).collect();
    let mut from = 0;
    while let Some(i) = out[from..].find("&#").map(|i| i + from) {
        let end = out[i..].find(';').map(|e| i + e);
        let code = end.and_then(|e| {
            let n = &out[i + 2..e];
            n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())
        });
        match (end, code) {
            (Some(e), Some(c)) if !char::from_u32(c).is_some_and(ok) => out.replace_range(i..=e, ""),
            _ => from = i + 2,
        }
    }
    out
}

pub(super) fn parse(xml: &str) -> Result<Document<'_>> {
    Document::parse(xml).map_err(|e| Error::BadAnswer(e.to_string()))
}

pub(super) fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// One resource in an answer.
pub(super) struct Item<'a> {
    pub href: String,
    /// Set when the answer is about the whole resource, such as 404.
    pub status: Option<u16>,
    node: Node<'a, 'a>,
}
fn child<'a>(n: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    n.children().find(|c| c.tag_name().name() == name)
}
fn status(n: Node) -> Option<u16> {
    child(n, "status")?.text()?.split_whitespace().nth(1)?.parse().ok()
}
impl<'a> Item<'a> {
    /// A property that the server has. Prefixes and even namespaces vary too much to insist on them.
    pub fn prop(&self, name: &str) -> Option<Node<'a, 'a>> {
        let good = |p: &Node| status(*p).is_none_or(|s| (200..300).contains(&s));
        let mut all = self.node.children().filter(|c| c.tag_name().name() == "propstat").filter(good);
        all.find_map(|p| child(child(p, "prop")?, name))
    }
    pub fn text(&self, name: &str) -> Option<&'a str> {
        self.prop(name)?.text().map(str::trim).filter(|t| !t.is_empty())
    }
    /// The addresses inside a property.
    pub fn hrefs(&self, name: &str) -> Vec<&'a str> {
        let all = self.prop(name).into_iter().flat_map(|p| p.descendants());
        all.filter(|n| n.tag_name().name() == "href").filter_map(|n| n.text()).map(str::trim).collect()
    }
    pub fn has(&self, prop: &str, inside: &str) -> bool {
        self.prop(prop).is_some_and(|p| p.descendants().any(|n| n.tag_name().name() == inside))
    }
}
pub(super) fn items<'a>(d: &'a Document<'a>) -> Result<Vec<Item<'a>>> {
    let top = d.root_element();
    if top.tag_name().name() != "multistatus" {
        return Err(Error::BadAnswer("not a list of resources".into()));
    }
    let all = top.children().filter(|c| c.tag_name().name() == "response");
    Ok(all.filter_map(|n| Some(Item { href: child(n, "href")?.text()?.trim().into(), status: status(n), node: n })).collect())
}
/// The place in the list of changes that an answer brings along.
pub(super) fn sync_token<'a>(d: &'a Document<'a>) -> Option<&'a str> {
    child(d.root_element(), "sync-token")?.text().map(str::trim).filter(|t| !t.is_empty())
}

/// An address as a path, always written in the same way. Servers differ in what they encode, sometimes
/// from one answer to the next.
pub(super) fn path(base: &Url, href: &str) -> Option<String> {
    let u = base.join(href).ok()?;
    if u.origin() != base.origin() {
        return None;
    }
    let (p, mut out, mut i) = (u.path(), String::new(), 0);
    while i < p.len() {
        let code = p.get(i + 1..i + 3).filter(|_| p.as_bytes()[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        match code {
            Some(c) => {
                if c.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&c) {
                    out.push(c as char);
                } else {
                    out.push_str(&format!("%{c:02X}"));
                }
                i += 3;
            }
            // Everything else is plain ASCII, because the address was read as one.
            None => {
                out.push(p.as_bytes()[i] as char);
                i += 1;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_whatever_their_prefixes() {
        let x = clean(
            "<?xml version=\"1.0\"?>\n<D:multistatus xmlns:D=\"DAV:\" xmlns:C=\"urn:c\"><D:response><D:href> /a/%7Eb.ics </D:href><D:propstat><D:prop>\
            <C:calendar-data>A\u{1}B&#x2;C&#13;&amp;</C:calendar-data></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat><D:propstat><D:prop>\
            <D:getetag/></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response>\
            <response xmlns=\"DAV:\"><href>/a/c.ics</href><status>HTTP/1.1 404 Not Found</status></response><D:sync-token>t1</D:sync-token></D:multistatus>",
        );
        let d = parse(&x).unwrap();
        let l = items(&d).unwrap();
        assert_eq!((l[0].href.as_str(), l[0].text("calendar-data"), l[0].status), ("/a/%7Eb.ics", Some("ABC\r&"), None));
        assert!(l[0].prop("getetag").is_none());
        assert_eq!((l[1].status, sync_token(&d)), (Some(404), Some("t1")));
        assert!(items(&parse("<a/>").unwrap()).is_err() && parse("<a>").is_err());
        assert_eq!(clean("&#xZ; &# &#1"), "&#xZ; &# &#1");
    }

    #[test]
    fn paths_are_always_written_alike() {
        let b = Url::parse("https://dav.example.com:443/x/").unwrap();
        for h in ["/a/me%40example.com/%7eb c.ics", "https://dav.example.com/a/me@example.com/~b%20c.ics", "../a/me%40example.com/~b c.ics"]
        {
            assert_eq!(path(&b, h).as_deref(), Some("/a/me@example.com/~b%20c.ics"));
        }
        assert_eq!(path(&b, "/a%2Fb%c3%a9").as_deref(), Some("/a%2Fb%C3%A9"));
        assert_eq!(path(&b, "https://other.example.com/a"), None);
    }

    #[test]
    fn the_password_stays_with_its_owner() {
        for (a, b) in [
            ("caldav.icloud.com", "p42-caldav.icloud.com"),
            ("example.com", "dav.example.com"),
            ("dav.example.co.uk", "example.co.uk"),
            ("127.0.0.1", "127.0.0.1"),
            ("dav", "dav"),
        ] {
            assert!(is_same_owner(a, b), "{a} and {b}");
        }
        for (a, b) in [
            ("caldav.icloud.com", "icloud.com.example.net"),
            ("caldav.icloud.com", "evilicloud.com"),
            ("example.co.uk", "other.co.uk"),
            ("me.github.io", "you.github.io"),
            ("10.0.0.1", "11.0.0.1"),
            ("dav.example.com", "127.0.0.1"),
            ("[::1]", "[::2]"),
            ("", "example.com"),
        ] {
            assert!(!is_same_owner(a, b), "{a} and {b}");
        }
    }

    #[test]
    fn failures_are_named() {
        let e = |s, b, saves| failure(s, b, saves).to_string();
        let uid = "<C:error xmlns:C=\"urn:c\" xmlns:D=\"DAV:\"><C:no-uid-conflict/></C:error>";
        assert!(e(403, uid, true).contains("no uid conflict"));
        assert!(matches!(failure(403, "<D:error xmlns:D=\"DAV:\"><D:valid-sync-token/></D:error>", false), Error::PositionRejected));
        assert!(matches!(failure(403, "<html>", false), Error::Denied(_)));
        assert!(matches!(failure(412, "", true), Error::Server(412)));
        assert!(!is_safe(&Url::parse("http://dav.example.com").unwrap()) && is_safe(&Url::parse("http://127.0.0.1:1").unwrap()));
    }
}
