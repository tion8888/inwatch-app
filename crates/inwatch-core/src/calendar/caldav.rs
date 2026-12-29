//! CalDAV (RFC 4791), the open standard that iCloud, Fastmail and most other services speak. Series
//! arrive as rules, and InWatch works out their times itself.
//!
//! The ID of an event is the path of its file on the server. One time of a series has that path, `#` and
//! the time the rule gave it.
use super::{
    Answer, CalendarProvider, Change, Changes, Event, Field, Fields, Notify, RemoteCalendar, Target, Traits, When,
    dav::{Dav, Reply, escape, items, parse, path, sync_token},
    ics::Block,
    vevent::{self, Me, Source, split_id},
};
use crate::{
    imap::Settings,
    provider::{Error, Position, Result},
};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const NAMES: &str =
    r#"xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:S="http://calendarserver.org/ns/" xmlns:A="http://apple.com/ns/ical/""#;
/// Events in one request.
const PAGE: usize = 100;
/// All calendars are looked at with one request, which then counts for this long.
const FRESH: Duration = Duration::from_secs(1);
const ICS: &str = "text/calendar; charset=utf-8";

/// What a search for the person's calendars found.
struct Found {
    homes: Vec<Url>,
    me: Me,
    /// The server sends invitations.
    invites: bool,
    /// Where new events go unless the person says otherwise.
    main: Option<String>,
}

/// A list of changes that is being read page by page.
struct Listing {
    id: u64,
    changed: Vec<String>,
    gone: Vec<String>,
    next: String,
    more: bool,
}

/// What a calendar looks like from outside. Any change in it changes this.
#[derive(Debug, Clone, Default)]
struct Look {
    token: Option<String>,
    tag: Option<String>,
}

/// When the calendars were looked at, and how each of them looked.
type Looks = Option<(Instant, HashMap<String, Look>)>;
/// A position, and the version of every event at that point.
type Versions = (String, HashMap<String, String>);

pub struct CaldavCalendar {
    dav: Dav,
    server: String,
    address: String,
    found: tokio::sync::Mutex<Option<Arc<Found>>>,
    looks: tokio::sync::Mutex<Looks>,
    lists: Mutex<HashMap<String, Arc<Listing>>>,
    /// For a server that cannot list changes.
    versions: Mutex<HashMap<String, Versions>>,
    /// The files that were read last, to write changes into: their ID, version and text.
    files: Mutex<VecDeque<(String, String, Arc<Block>)>>,
}

/// Where a sync stands.
enum At {
    Token(String),
    /// Inside a list. If that is lost, it starts again from `base`.
    Page {
        list: u64,
        from: usize,
        base: Option<String>,
    },
}
impl At {
    fn read(p: &Position) -> Result<Self> {
        let v: Value = serde_json::from_str(p.as_str()).map_err(|_| Error::PositionRejected)?;
        let text = |k: &str| v[k].as_str().map(str::to_string);
        if let Some(t) = text("token") {
            return Ok(At::Token(t));
        }
        let (list, from) = v["list"].as_u64().zip(v["from"].as_u64()).ok_or(Error::PositionRejected)?;
        Ok(At::Page { list, from: from as usize, base: text("base") })
    }
    fn write(&self) -> Position {
        let v = match self {
            At::Token(t) => json!({"token": t}),
            At::Page { list, from, base } => json!({"list": list, "from": from, "base": base}),
        };
        Position::new(&v.to_string()).expect("never empty")
    }
}

/// Marks a position that InWatch made up itself.
const OWN: &str = "own:";

fn hash(v: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}
fn find(props: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:propfind {NAMES}><D:prop>{props}</D:prop></D:propfind>")
}
fn odd(e: impl std::fmt::Display) -> Error {
    Error::BadAnswer(e.to_string())
}

impl CaldavCalendar {
    /// `None` if the account has no calendars.
    pub fn new(s: &Settings, password: &str) -> Option<Self> {
        Some(Self::at(
            s.caldav.as_deref()?,
            if s.caldav_user.is_empty() { &s.address } else { &s.caldav_user },
            password,
            &s.address,
            Duration::from_secs(30),
        ))
    }
    pub fn at(server: &str, user: &str, password: &str, address: &str, wait: Duration) -> Self {
        CaldavCalendar {
            dav: Dav::new(server, user, password, wait),
            server: server.into(),
            address: address.into(),
            found: Default::default(),
            looks: Default::default(),
            lists: Default::default(),
            versions: Default::default(),
            files: Default::default(),
        }
    }
    /// Whether the sign-in works, and how many calendars there are.
    pub async fn check(&self) -> Result<usize> {
        Ok(self.calendars().await?.len())
    }

    // ---- Finding the calendars (RFC 6764) ----

    async fn find(&self) -> Result<Arc<Found>> {
        let mut found = self.found.lock().await;
        if let Some(f) = &*found {
            return Ok(f.clone());
        }
        let f = Arc::new(self.search().await?);
        *found = Some(f.clone());
        Ok(f)
    }
    async fn search(&self) -> Result<Found> {
        let start = Url::parse(&self.server).map_err(|_| Error::Refused("the address of the calendar server makes no sense".into()))?;
        let known = start.join("/.well-known/caldav").map_err(odd)?;
        let props = find("<D:current-user-principal/><C:calendar-home-set/>");
        let (mut person, mut first) = (None, None);
        for u in [start, known] {
            match self.dav.ask("PROPFIND", &u, "0", props.clone()).await {
                Ok((r, xml)) => {
                    let d = parse(&xml);
                    let l = d.as_ref().ok().and_then(|d| items(d).ok()).unwrap_or_default();
                    let href = |n: &str| l.iter().flat_map(|i| i.hrefs(n)).next().and_then(|h| r.url.join(h).ok());
                    // Without a page about the person, the calendars may be right here.
                    person = href("current-user-principal").or_else(|| href("calendar-home-set").map(|_| r.url.clone()));
                    if person.is_some() {
                        break;
                    }
                }
                // Nothing here, but the other address may know more.
                Err(e @ (Error::NotFound | Error::Server(400..=499) | Error::Denied(_) | Error::BadAnswer(_))) => {
                    first.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }
        let person = person.ok_or(first.unwrap_or_else(|| odd("this server has no calendars")))?;
        let props = "<C:calendar-home-set/><C:calendar-user-address-set/><C:schedule-inbox-URL/><C:schedule-outbox-URL/>";
        let (r, xml) = self.dav.ask("PROPFIND", &person, "0", find(props)).await?;
        let d = parse(&xml)?;
        let l = items(&d)?;
        let i = l.first().ok_or_else(|| odd("nothing about this person"))?;
        let homes: Vec<Url> = i.hrefs("calendar-home-set").iter().filter_map(|h| r.url.join(h).ok()).collect();
        if homes.is_empty() {
            return Err(odd("this account has no calendars"));
        }
        let all: Vec<String> = i.hrefs("calendar-user-address-set").iter().map(|a| a.to_lowercase()).collect();
        // Mail goes out from the account's own address, if the server knows it. Otherwise from one it does.
        let own = format!("mailto:{}", self.address.to_lowercase());
        let address = if all.contains(&own) { None } else { all.iter().find_map(|a| a.strip_prefix("mailto:")).map(str::to_string) };
        let me = Me { address: address.unwrap_or_else(|| self.address.clone()), all };
        let sends = !i.hrefs("schedule-outbox-URL").is_empty();
        let inbox = i.hrefs("schedule-inbox-URL").first().and_then(|h| r.url.join(h).ok());
        let mut main = None;
        if let Some(u) = inbox {
            // Not every server tells, and nothing depends on it.
            if let Ok((r, xml)) = self.dav.ask("PROPFIND", &u, "0", find("<C:schedule-default-calendar-URL/>")).await {
                let d = parse(&xml).ok();
                let l = d.as_ref().and_then(|d| items(d).ok()).unwrap_or_default();
                main = l.iter().flat_map(|i| i.hrefs("schedule-default-calendar-URL")).find_map(|h| path(&r.url, h));
            }
        }
        let options = self.dav.call("OPTIONS", &homes[0], &[], None).await;
        let auto = options.is_ok_and(|r| r.header("dav").contains("calendar-auto-schedule"));
        Ok(Found { homes, me, invites: auto || sends, main })
    }

    /// How every calendar looks right now.
    async fn look(&self, calendar: &str) -> Result<Look> {
        let mut l = self.looks.lock().await;
        if l.as_ref().is_none_or(|(t, _)| t.elapsed() > FRESH) {
            let mut all = HashMap::new();
            for h in &self.find().await?.homes {
                let (r, xml) = self.dav.ask("PROPFIND", h, "1", find("<D:sync-token/><S:getctag/>")).await?;
                let d = parse(&xml)?;
                for i in items(&d)? {
                    if let Ok(u) = r.url.join(&i.href) {
                        let text = |n: &str| i.text(n).map(str::to_string);
                        all.insert(tidy(&u), Look { token: text("sync-token"), tag: text("getctag") });
                    }
                }
            }
            *l = Some((Instant::now(), all));
        }
        Ok(l.as_ref().and_then(|(_, m)| m.get(calendar).cloned()).unwrap_or_default())
    }

    // ---- Reading ----

    /// Which files changed since a position.
    async fn list(&self, c: &Url, since: Option<&str>, look: &Look) -> Result<Listing> {
        let own = since.map_or(look.token.is_none(), |t| t.starts_with(OWN));
        if own {
            return self.list_versions(c, since, look).await;
        }
        let token = escape(since.unwrap_or(""));
        let ask = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:sync-collection {NAMES}><D:sync-token>{token}</D:sync-token><D:sync-level>1</D:sync-level><D:prop><D:getetag/></D:prop></D:sync-collection>"
        );
        let (r, xml) = match self.dav.ask("REPORT", c, "0", ask).await {
            // Without a position nothing can be wrong with it, so the server does not know this question.
            Err(Error::Server(400..=499) | Error::Denied(_) | Error::PositionRejected) if since.is_none() => {
                return self.list_versions(c, None, look).await;
            }
            Err(Error::Server(400..=499)) => return Err(Error::PositionRejected),
            r => r?,
        };
        let d = parse(&xml)?;
        let here = path(c, c.as_str());
        let mut out = Listing { id: 0, changed: vec![], gone: vec![], next: String::new(), more: false };
        for i in items(&d)? {
            let Some(p) = path(&r.url, &i.href) else { continue };
            match i.status {
                // This one is about the list itself: there is more than fits.
                Some(507) => out.more = true,
                _ if Some(&p) == here.as_ref() || p.ends_with('/') => {}
                Some(404 | 410) => out.gone.push(p),
                _ => out.changed.push(p),
            }
        }
        out.next = sync_token(&d).ok_or_else(|| odd("no sync token"))?.into();
        if out.more && since == Some(&out.next) {
            return Err(odd("a list of changes that never ends"));
        }
        Ok(out)
    }
    /// The same for a server that only tells the version of every file.
    async fn list_versions(&self, c: &Url, since: Option<&str>, look: &Look) -> Result<Listing> {
        let (r, xml) = self.dav.ask("PROPFIND", c, "1", find("<D:getetag/><D:resourcetype/>")).await?;
        let d = parse(&xml)?;
        let mut now = HashMap::new();
        for i in items(&d)?.iter().filter(|i| !i.has("resourcetype", "collection")) {
            if let Some(p) = path(&r.url, &i.href).filter(|p| !p.ends_with('/')) {
                now.insert(p, i.text("getetag").unwrap_or("").to_string());
            }
        }
        let mut all: Vec<_> = now.iter().collect();
        all.sort();
        let next = format!("{OWN}{:x}:{}", hash(&all), look.tag.as_deref().unwrap_or(""));
        let mut known = self.versions.lock().unwrap();
        let before = match since {
            None => HashMap::new(),
            // Only this run of InWatch knows what was there. Afterwards everything is read once more.
            Some(t) => known.get(c.as_str()).filter(|(k, _)| k == t).ok_or(Error::PositionRejected)?.1.clone(),
        };
        let changed = now.iter().filter(|(p, v)| v.is_empty() || before.get(*p) != Some(v)).map(|(p, _)| p.clone()).collect();
        let gone = before.keys().filter(|p| !now.contains_key(*p)).cloned().collect();
        known.insert(c.to_string(), (next.clone(), now));
        Ok(Listing { id: 0, changed, gone, next, more: false })
    }

    /// Reads some files.
    async fn read(&self, c: &Target, u: &Url, files: &[String]) -> Result<Vec<Change>> {
        if files.is_empty() {
            return Ok(vec![]);
        }
        let me = &self.find().await?.me;
        let l: String = files.iter().map(|f| format!("<D:href>{}</D:href>", escape(f))).collect();
        let ask = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><C:calendar-multiget {NAMES}><D:prop><D:getetag/><C:calendar-data/></D:prop>{l}</C:calendar-multiget>"
        );
        let (r, xml) = self.dav.ask("REPORT", u, "1", ask).await?;
        let mut left: Vec<&String> = files.iter().collect();
        let mut out = vec![];
        // If one event breaks the whole answer, they are read one by one below.
        let d = parse(&xml).ok();
        for i in d.as_ref().and_then(|d| items(d).ok()).unwrap_or_default() {
            let Some(p) = path(&r.url, &i.href) else { continue };
            let Some(n) = left.iter().position(|f| **f == p) else { continue };
            if let Some(t) = i.text("calendar-data") {
                out.extend(changes(&p, i.text("getetag").unwrap_or(""), t, &c.zone, me));
            } else if matches!(i.status, Some(404 | 410)) {
                out.push(Change::Gone(p));
            } else {
                continue;
            }
            left.swap_remove(n);
        }
        for f in left {
            match self.fetch(u, f).await {
                Ok((version, text)) => out.extend(changes(f, &version, &text, &c.zone, me)),
                Err(Error::NotFound) => out.push(Change::Gone(f.clone())),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
    /// One file, with its version.
    async fn fetch(&self, u: &Url, file: &str) -> Result<(String, String)> {
        let r = self.dav.call("GET", &u.join(file).map_err(odd)?, &[("accept", "text/calendar")], None).await?;
        let version = r.header("etag").trim().to_string();
        // Without a version from the server, the text itself serves as one.
        let version = if version.is_empty() { format!("W/\"{:x}\"", hash(&r.body)) } else { version };
        Ok((version, r.body))
    }
    async fn open(&self, u: &Url, file: &str) -> Result<(String, Arc<Block>)> {
        let (version, text) = self.fetch(u, file).await?;
        let b = Arc::new(Block::read(&text).map_err(Error::BadAnswer)?);
        let mut l = self.files.lock().unwrap();
        l.retain(|(f, ..)| f != file);
        l.truncate(15);
        l.push_front((file.into(), version.clone(), b.clone()));
        Ok((version, b))
    }
    /// A file in exactly the version that an event was read from.
    async fn same(&self, u: &Url, file: &str, version: &str) -> Result<Arc<Block>> {
        let have = self.files.lock().unwrap().iter().find(|(f, v, _)| f == file && v == version).map(|x| x.2.clone());
        if let Some(b) = have {
            return Ok(b);
        }
        let (v, b) = self.open(u, file).await?;
        if v == version { Ok(b) } else { Err(Error::Server(412)) }
    }

    /// Entries between two moments, with every repeating event worked out by the server.
    pub(super) async fn between(&self, c: &Target, from: i64, to: i64) -> Result<Vec<Block>> {
        let (from, to) = (super::ics::stamp(from), super::ics::stamp(to));
        let ask = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><C:calendar-query {NAMES}><D:prop><C:calendar-data><C:expand start=\"{from}\" end=\"{to}\"/></C:calendar-data></D:prop>\
             <C:filter><C:comp-filter name=\"VCALENDAR\"><C:comp-filter name=\"VEVENT\"><C:time-range start=\"{from}\" end=\"{to}\"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"
        );
        let (_, xml) = self.dav.ask("REPORT", &url(c)?, "1", ask).await?;
        let d = parse(&xml)?;
        items(&d)?.iter().filter_map(|i| i.text("calendar-data")).map(|t| Block::read(t).map_err(Error::BadAnswer)).collect()
    }
    pub(super) async fn me(&self) -> Result<Me> {
        Ok(self.find().await?.me.clone())
    }

    // ---- Writing ----

    async fn put(&self, u: &Url, file: &str, version: Option<&str>, text: String) -> Result<Reply> {
        let u = u.join(file).map_err(odd)?;
        let must = match version {
            None => vec![("if-none-match", "*")],
            // A weak version cannot be used as a condition. It was compared a moment ago.
            Some(v) if v.starts_with("W/") => vec![],
            Some(v) => vec![("if-match", v)],
        };
        self.dav.call("PUT", &u, &must, Some((ICS, text))).await
    }
    fn check_guests(&self, found: &Found, f: &Fields) -> Result<()> {
        if !found.invites && f.guests.iter().any(|g| !found.me.knows(&g.email)) {
            return Err(Error::Refused("it cannot send invitations, so the guests would never hear of this event".into()));
        }
        Ok(())
    }
}

fn url(c: &Target) -> Result<Url> {
    Url::parse(&c.remote_id).map_err(odd)
}
/// The address of a calendar, always written alike.
fn tidy(u: &Url) -> String {
    let mut out = u.clone();
    if let Some(p) = path(u, u.as_str()) {
        out.set_path(&if p.ends_with('/') { p } else { p + "/" });
    }
    out.set_query(None);
    out.into()
}
fn changes(file: &str, version: &str, text: &str, zone: &str, me: &Me) -> Vec<Change> {
    match Block::read(text) {
        Ok(b) => vevent::changes(&b, &Source { id: file, version, zone, me }),
        Err(why) => vec![Change::Unreadable(file.into(), why)],
    }
}
/// The zone of a calendar, from the description it carries.
fn zone(text: Option<&str>) -> Option<String> {
    let b = Block::read(text?).ok()?;
    let z = b.blocks.iter().find(|b| b.name == "VTIMEZONE")?.text("TZID");
    super::time::zone_from(z.trim())
}
fn here() -> String {
    let z = jiff::tz::TimeZone::system();
    z.iana_name().filter(|z| super::time::known(z).is_some()).unwrap_or("UTC").into()
}

impl CalendarProvider for CaldavCalendar {
    fn traits(&self) -> Traits {
        // The server itself writes to the guests as soon as the event is there, without asking.
        Traits { lists_times: false, always_tells: true, forgets_times: false }
    }

    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        let found = self.find().await?;
        let props = "<D:resourcetype/><D:displayname/><D:current-user-privilege-set/><A:calendar-color/><A:calendar-order/>\
            <C:supported-calendar-component-set/><C:calendar-timezone/>";
        let mut out: Vec<(i64, RemoteCalendar)> = vec![];
        for h in &found.homes {
            let (r, xml) = match self.dav.ask("PROPFIND", h, "1", find(props)).await {
                // The account may have moved to another server, so look for it again next time.
                Err(e @ (Error::NotFound | Error::Server(_) | Error::Denied(_))) => {
                    *self.found.lock().await = None;
                    return Err(e);
                }
                r => r?,
            };
            let d = parse(&xml)?;
            for i in items(&d)? {
                let kinds = i.prop("supported-calendar-component-set");
                let events = kinds.is_none_or(|k| {
                    let mut all = k.descendants().filter(|n| n.tag_name().name() == "comp").peekable();
                    all.peek().is_none() || all.any(|n| n.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case("VEVENT")))
                });
                let is = |k: &str| i.has("resourcetype", k);
                let Ok(u) = r.url.join(&i.href) else { continue };
                if !is("calendar") || !events || is("schedule-inbox") || is("schedule-outbox") || is("deleted-calendar") {
                    continue;
                }
                let may = |k: &str| i.has("current-user-privilege-set", k);
                let named = i.text("displayname").map(str::to_string);
                let color = i.text("calendar-color").filter(|c| c.starts_with('#') && c.len() >= 7 && c.is_ascii());
                let c = RemoteCalendar {
                    remote_id: tidy(&u),
                    name: named.unwrap_or_else(|| u.path().trim_end_matches('/').rsplit('/').next().unwrap_or("").into()),
                    // Apple adds the opacity.
                    color: color.map_or("", |c| &c[..7]).into(),
                    zone: zone(i.text("calendar-timezone")).unwrap_or_else(here),
                    main: false,
                    own: !is("shared"),
                    can_edit: i.prop("current-user-privilege-set").is_none()
                        || ["write", "write-content", "all", "bind"].iter().any(|k| may(k)),
                    reminders: vec![],
                };
                let order = i.text("calendar-order").and_then(|o| o.parse().ok()).unwrap_or(i64::MAX);
                if !out.iter().any(|(_, o)| o.remote_id == c.remote_id) {
                    out.push((order, c));
                }
            }
        }
        out.sort_by_key(|(o, _)| *o);
        let mut l: Vec<RemoteCalendar> = out.into_iter().map(|(_, c)| c).collect();
        let named = |c: &RemoteCalendar| {
            Url::parse(&c.remote_id)
                .is_ok_and(|u| found.main.as_deref().is_some_and(|m| m.trim_end_matches('/') == u.path().trim_end_matches('/')))
        };
        let main = l.iter().position(named).or_else(|| l.iter().position(|c| c.own && c.can_edit)).unwrap_or(0);
        if let Some(c) = l.get_mut(main) {
            c.main = true;
        }
        Ok(l)
    }

    async fn changes(&self, c: &Target, since: Option<&Position>, _window: (i64, i64)) -> Result<Changes> {
        let u = url(c)?;
        let (list, from, base) = match since.map(At::read).transpose()? {
            Some(At::Page { list, from, base }) => {
                let known = self.lists.lock().unwrap().get(&c.remote_id).filter(|l| l.id == list).cloned();
                match known {
                    Some(l) => (Some(l), from, base),
                    None => (None, 0, base),
                }
            }
            Some(At::Token(t)) => (None, 0, Some(t)),
            None => (None, 0, None),
        };
        let list = match list {
            Some(l) => l,
            None => {
                let look = self.look(&c.remote_id).await?;
                let same = base.as_ref().is_some_and(|b| match b.strip_prefix(OWN) {
                    Some(b) => look.tag.as_deref().is_some_and(|t| b.split_once(':').is_some_and(|(_, x)| x == t)),
                    None => look.token.as_ref() == Some(b),
                });
                if let Some(t) = base.clone().filter(|_| same) {
                    return Ok(Changes { items: vec![], next: At::Token(t).write(), more: false });
                }
                let mut l = self.list(&u, base.as_deref(), &look).await?;
                let mut lists = self.lists.lock().unwrap();
                // Never the number of a list from before a restart.
                l.id = hash(&(crate::store::now_ms(), &c.remote_id, lists.get(&c.remote_id).map(|l| l.id))) >> 1;
                let l = Arc::new(l);
                lists.insert(c.remote_id.clone(), l.clone());
                l
            }
        };
        let mut items: Vec<Change> = if from == 0 { list.gone.iter().cloned().map(Change::Gone).collect() } else { vec![] };
        let page = &list.changed[from.min(list.changed.len())..];
        let page = &page[..page.len().min(2 * PAGE)];
        let (a, b) = page.split_at(page.len().min(PAGE));
        let (a, b) = tokio::try_join!(self.read(c, &u, a), self.read(c, &u, b))?;
        items.extend(a.into_iter().chain(b));
        let from = from + page.len();
        let done = from >= list.changed.len();
        let next = if done { At::Token(list.next.clone()) } else { At::Page { list: list.id, from, base } };
        let more = !done || list.more;
        Ok(Changes { items, next: next.write(), more })
    }

    async fn event(&self, c: &Target, id: &str) -> Result<Event> {
        let (file, key) = split_id(id);
        let (version, b) = self.open(&url(c)?, file).await?;
        let me = &self.find().await?.me;
        vevent::find(&b, &Source { id: file, version: &version, zone: &c.zone, me }, key).map_err(Error::BadAnswer)?.ok_or(Error::NotFound)
    }

    async fn instance(&self, c: &Target, series: &str, original: &When) -> Result<Event> {
        self.event(c, &format!("{}#{}", split_id(series).0, original.key())).await
    }

    async fn find_created(&self, c: &Target, key: &str) -> Result<Option<Event>> {
        match self.event(c, &file_of(c, key)?).await {
            Ok(e) => Ok(Some(e)),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn create(&self, c: &Target, key: &str, f: &Fields, _: Notify) -> Result<Event> {
        let found = self.find().await?;
        self.check_guests(&found, f)?;
        no_meeting(f)?;
        let file = file_of(c, key)?;
        // The key is the name of the file, so the server itself refuses a second one.
        match self.put(&url(c)?, &file, None, vevent::create(key, f, &found.me)).await {
            Ok(_) | Err(Error::Server(412)) => self.event(c, &file).await,
            Err(e) => Err(e),
        }
    }

    async fn update(&self, c: &Target, now: &Event, f: &Fields, changed: &[Field], _: Notify) -> Result<Event> {
        let found = self.find().await?;
        if changed.contains(&Field::Guests) {
            self.check_guests(&found, f)?;
        }
        if changed.contains(&Field::Online) {
            no_meeting(f)?;
        }
        let u = url(c)?;
        let (file, key) = split_id(&now.remote_id);
        let b = self.same(&u, file, &now.version).await?;
        let s = Source { id: file, version: &now.version, zone: &c.zone, me: &found.me };
        let text = vevent::update(&b, &s, key, f, changed).map_err(Error::BadAnswer)?.ok_or(Error::NotFound)?;
        self.put(&u, file, Some(&now.version), text).await?;
        self.event(c, &now.remote_id).await
    }

    async fn delete(&self, c: &Target, now: &Event, n: Notify) -> Result<()> {
        let me = &self.find().await?.me;
        let u = url(c)?;
        let (file, key) = split_id(&now.remote_id);
        if let Some(key) = key {
            let b = self.same(&u, file, &now.version).await?;
            let s = Source { id: file, version: &now.version, zone: &c.zone, me };
            if let Some(text) = vevent::remove(&b, &s, key).map_err(Error::BadAnswer)? {
                return self.put(&u, file, Some(&now.version), text).await.map(drop);
            }
        }
        let mut must = vec![];
        if !now.version.starts_with("W/") {
            must.push(("if-match", now.version.as_str()));
        }
        // For someone else's meeting, this says whether the organizer hears about it.
        if n == Notify::Nobody && !now.mine {
            must.push(("schedule-reply", "F"));
        }
        match self.dav.call("DELETE", &u.join(file).map_err(odd)?, &must, None).await {
            Err(Error::NotFound) => Ok(()),
            r => r.map(drop),
        }
    }

    async fn answer(&self, c: &Target, now: &Event, a: Answer, comment: &str, tell: bool) -> Result<()> {
        if !tell {
            return Err(Error::Refused("it always tells the organizer about an answer".into()));
        }
        let me = &self.find().await?.me;
        let u = url(c)?;
        let (file, key) = split_id(&now.remote_id);
        let b = self.same(&u, file, &now.version).await?;
        let s = Source { id: file, version: &now.version, zone: &c.zone, me };
        let text = vevent::answer(&b, &s, key, a, comment).map_err(Error::BadAnswer)?;
        let text = text.ok_or_else(|| Error::Refused("this account is not invited".into()))?;
        match self.put(&u, file, Some(&now.version), text).await {
            // It changed a moment ago. The next attempt reads it again.
            Err(Error::Server(412)) => Err(Error::NoAnswer),
            r => r.map(drop),
        }
    }
}

fn file_of(c: &Target, key: &str) -> Result<String> {
    let u = url(c)?;
    path(&u, &format!("{key}.ics")).ok_or_else(|| odd("an address that makes no sense"))
}
fn no_meeting(f: &Fields) -> Result<()> {
    if f.online { Err(Error::Refused("it has no online meetings of its own".into())) } else { Ok(()) }
}
