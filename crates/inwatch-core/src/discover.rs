//! Finds the servers of an email address, so that people need not know them.
//!
//! Asks, in this order: what InWatch knows, the domain itself (its autoconfig file and DNS), a public
//! list kept by Thunderbird, and last the usual server names. Only the domain leaves this computer, never
//! the whole address. Nothing here signs in. The result is a suggestion: the person sees the names of the
//! servers before a password goes there, because DNS answers are not protected.
use crate::{
    calendar::caldav::CaldavCalendar,
    imap::{Host, Imap, Security, Settings},
    line::Lines,
    provider::{Error, Result},
};
use hickory_resolver::{TokioResolver, proto::rr::RData};
use std::{collections::BTreeSet, future::Future, time::Duration};

/// What to do with an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// Its mail is at Google, which has a sign-in of its own.
    Google,
    /// Its mail is at Microsoft 365.
    Microsoft,
    Servers(Box<Suggestion>),
    /// The person has to look up the servers.
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub settings: Settings,
    /// The service, if it is one InWatch knows.
    pub service: Option<Service>,
    pub from: Source,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    ICloud,
    Fastmail,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Part of InWatch.
    Known,
    /// The domain's own file, over a protected connection.
    Domain,
    /// DNS, which anyone on the way could have changed.
    Dns,
    /// Thunderbird's public list.
    List,
    /// Servers with usual names that answered.
    Guess,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::ICloud => "iCloud",
            Service::Fastmail => "Fastmail",
        }
    }
    /// Neither accepts the ordinary password from other programs.
    pub fn password_help(self) -> &'static str {
        match self {
            Service::ICloud => {
                "Apple wants a separate password for each app. Create one at account.apple.com under Sign-In and Security, App-Specific Passwords."
            }
            Service::Fastmail => {
                "Fastmail wants a separate password for each app. Create one in Fastmail's settings, with access to mail and calendars. Basic plans do not allow other apps."
            }
        }
    }
    pub fn password_page(self) -> &'static str {
        match self {
            Service::ICloud => "https://account.apple.com/",
            Service::Fastmail => "https://app.fastmail.com/settings/",
        }
    }
    /// `login` is the main address of the account. With a domain of one's own it can differ from `address`.
    fn settings(self, address: &str, login: &str) -> Settings {
        let host = |name: &str, port, security, user: &str| Host { name: name.into(), port, security, user: user.into() };
        let (imap, smtp, caldav) = match self {
            // Apple's advice: the part before the @ for reading, the whole address for sending.
            Service::ICloud => (
                host("imap.mail.me.com", 993, Security::Tls, login.split('@').next().unwrap_or(login)),
                host("smtp.mail.me.com", 587, Security::StartTls, login),
                "https://caldav.icloud.com/",
            ),
            Service::Fastmail => (
                host("imap.fastmail.com", 993, Security::Tls, login),
                host("smtp.fastmail.com", 465, Security::Tls, login),
                "https://caldav.fastmail.com/",
            ),
        };
        Settings { address: address.into(), imap, smtp, caldav: Some(caldav.into()), caldav_user: login.into(), aliases: vec![] }
    }
}

/// The outside world, so that tests can stand in for it. An answer that does not come is an empty one.
pub trait World: Sync {
    /// Mail servers of a domain, the preferred one first.
    fn mx(&self, domain: &str) -> impl Future<Output = Vec<String>> + Send;
    /// Servers and ports of a service such as `_imaps._tcp.example.com`, the preferred one first.
    fn srv(&self, name: &str) -> impl Future<Output = Vec<(String, u16)>> + Send;
    /// A file over HTTPS.
    fn file(&self, url: &str) -> impl Future<Output = Option<String>> + Send;
    /// Where calendars can be asked for, if this address leads to them.
    fn finds_calendars(&self, url: &str) -> impl Future<Output = Option<String>> + Send;
    /// Whether a mail server answers here.
    fn answers(&self, h: &Host) -> impl Future<Output = bool> + Send;
}

/// The domain of an address. Nothing if it is not an address.
fn domain_of(address: &str) -> Option<String> {
    let (name, domain) = address.rsplit_once('@')?;
    if name.is_empty() || address.contains(|c: char| c.is_whitespace() || c.is_control()) { None } else { as_domain(domain) }
}
/// A domain as DNS knows it. Nothing passes that could reach into the rest of a web address.
fn as_domain(domain: &str) -> Option<String> {
    let domain = domain.trim_end_matches('.');
    if domain.contains(['/', '?', '#', '@', ':', '\\', '%']) {
        return None;
    }
    let u = reqwest::Url::parse(&format!("https://{domain}/")).ok()?;
    u.domain().filter(|d| d.contains('.')).map(str::to_string)
}
fn within(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain).is_some_and(|h| h.is_empty() || h.ends_with('.'))
}
fn bare(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// `login` is the account's main address, if the person gave another one than `address`.
pub async fn discover(w: &impl World, address: &str, login: Option<&str>) -> Way {
    let address = address.trim();
    let login = login.map(str::trim).filter(|l| !l.is_empty()).unwrap_or(address);
    let Some(domain) = domain_of(address) else { return Way::Unknown };
    let d = domain.as_str();
    let known =
        |s: Service| Way::Servers(Box::new(Suggestion { settings: s.settings(address, login), service: Some(s), from: Source::Known }));
    match d {
        "icloud.com" | "me.com" | "mac.com" => return known(Service::ICloud),
        "fastmail.com" | "fastmail.fm" => return known(Service::Fastmail),
        "gmail.com" | "googlemail.com" => return Way::Google,
        _ => {}
    }
    // A domain of one's own can be at any service. Where its mail goes tells which.
    let mx: Vec<String> = w.mx(d).await.iter().map(|h| bare(h)).collect();
    for h in &mx {
        let at = |l: &[&str]| l.iter().any(|d| within(h, d));
        if at(&["mail.icloud.com"]) {
            return known(Service::ICloud);
        } else if at(&["messagingengine.com"]) {
            return known(Service::Fastmail);
        } else if at(&["google.com", "googlemail.com"]) {
            return Way::Google;
        } else if at(&["mail.protection.outlook.com", "mx.microsoft"]) {
            return Way::Microsoft;
        }
    }
    let own = async {
        for u in [
            format!("https://autoconfig.{d}/.well-known/client-autoconfig.xml"),
            format!("https://autoconfig.{d}/mail/config-v1.1.xml"),
            format!("https://{d}/.well-known/autoconfig/mail/config-v1.1.xml"),
        ] {
            if let Some(s) = w.file(&u).await.and_then(|t| autoconfig(&t, address, login)) {
                return Some(s);
            }
        }
        None
    };
    let list = async {
        // Many small domains get their mail from a hosting company that is on the list.
        let hosts = mx.first().into_iter().flat_map(|h| h.match_indices('.').map(|(i, _)| &h[i + 1..]));
        let names: BTreeSet<&str> = hosts.filter(|n| n.contains('.')).collect();
        let mut names: Vec<&str> = names.into_iter().collect();
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        for n in std::iter::once(d).chain(names.into_iter().take(3)) {
            if let Some(s) = w.file(&format!("https://v1.ispdb.net/{n}")).await.and_then(|t| autoconfig(&t, address, login)) {
                return Some(s);
            }
        }
        None
    };
    let (own, dns, list, calendars) = tokio::join!(own, services(w, d, address, login), list, calendars(w, d));
    let first = own.map(|s| (s, Source::Domain)).or(dns.map(|s| (s, Source::Dns))).or(list.map(|s| (s, Source::List)));
    let found = match first {
        Some(f) => Some(f),
        None => guess(w, d, address, login).await.map(|s| (s, Source::Guess)),
    };
    let Some((mut settings, from)) = found else { return Way::Unknown };
    if settings.caldav.is_none() && calendars.is_some() {
        (settings.caldav, settings.caldav_user) = (calendars, login.into());
    }
    Way::Servers(Box::new(Suggestion { settings, service: None, from }))
}

/// Servers announced in DNS (RFC 6186 and RFC 8314).
async fn services(w: &impl World, d: &str, address: &str, login: &str) -> Option<Settings> {
    let n = ["_imaps", "_imap", "_submissions", "_submission"].map(|n| format!("{n}._tcp.{d}"));
    let (a, b, c, e) = tokio::join!(w.srv(&n[0]), w.srv(&n[1]), w.srv(&n[2]), w.srv(&n[3]));
    let host = |l: Vec<(String, u16)>, security| {
        // A dot alone means that there is no such service.
        let (name, port) = l.into_iter().find_map(|(h, p)| Some((as_domain(&h)?, p)))?;
        Some(Host { name, port, security, user: login.into() })
    };
    let imap = host(a, Security::Tls).or_else(|| host(b, Security::StartTls))?;
    let smtp = host(c, Security::Tls).or_else(|| host(e, Security::StartTls))?;
    Some(Settings { address: address.into(), imap, smtp, ..Settings::default() })
}
async fn calendars(w: &impl World, d: &str) -> Option<String> {
    if let Some((h, port)) = w.srv(&format!("_caldavs._tcp.{d}")).await.into_iter().find_map(|(h, p)| Some((as_domain(&h)?, p))) {
        return Some(if port == 443 { format!("https://{h}/") } else { format!("https://{h}:{port}/") });
    }
    w.finds_calendars(&format!("https://{d}/.well-known/caldav")).await
}
/// Tries the names that most services use. This only connects.
async fn guess(w: &impl World, d: &str, address: &str, login: &str) -> Option<Settings> {
    let first = |own: &str, tls: u16, start: u16| {
        let host = |name: &str, port, security| Host { name: format!("{name}.{d}"), port, security, user: login.into() };
        let l = [
            host(own, tls, Security::Tls),
            host("mail", tls, Security::Tls),
            host(own, start, Security::StartTls),
            host("mail", start, Security::StartTls),
        ];
        async move {
            let (a, b, c, e) = tokio::join!(w.answers(&l[0]), w.answers(&l[1]), w.answers(&l[2]), w.answers(&l[3]));
            l.into_iter().zip([a, b, c, e]).find(|x| x.1).map(|x| x.0)
        }
    };
    let (imap, smtp) = tokio::join!(first("imap", 993, 143), first("smtp", 465, 587));
    Some(Settings { address: address.into(), imap: imap?, smtp: smtp?, ..Settings::default() })
}

/// Reads an autoconfig file. Servers without encryption, or that want no ordinary password, are left out.
fn autoconfig(xml: &str, address: &str, login: &str) -> Option<Settings> {
    let (local, domain) = login.rsplit_once('@').unwrap_or((login, ""));
    let fill = |s: &str| {
        let s = s.replace("%EMAILLOCALPART%", local).replace("%EMAILDOMAIN%", domain).replace("%EMAILADDRESS%", login);
        s.trim().to_string()
    };
    let doc = roxmltree::Document::parse(xml).ok()?;
    let inside = |n: roxmltree::Node, name: &str| n.children().find(|c| c.has_tag_name(name)).and_then(|c| c.text()).map(fill);
    let password = |n: &roxmltree::Node| {
        let l: Vec<&str> = n.children().filter(|c| c.has_tag_name("authentication")).filter_map(|c| c.text()).map(str::trim).collect();
        l.is_empty() || l.iter().any(|a| ["password-cleartext", "plain", "PLAIN", "LOGIN", "Basic"].contains(a))
    };
    let user = |n: roxmltree::Node| inside(n, "username").filter(|u| !u.is_empty() && !u.contains('%')).unwrap_or_else(|| login.into());
    let server = |tag: &str, kind: &str| {
        let all = doc.descendants().filter(|n| n.has_tag_name(tag) && n.attribute("type") == Some(kind)).filter(password);
        let read = |n: roxmltree::Node| {
            let security = match inside(n, "socketType")?.to_ascii_uppercase().as_str() {
                "SSL" | "TLS" => Security::Tls,
                "STARTTLS" => Security::StartTls,
                _ => return None,
            };
            Some(Host { name: as_domain(&inside(n, "hostname")?)?, port: inside(n, "port")?.parse().ok()?, security, user: user(n) })
        };
        // The order is the domain's own preference, but encryption from the first byte is safer.
        all.filter_map(read).min_by_key(|h| h.security != Security::Tls)
    };
    let (imap, smtp) = (server("incomingServer", "imap")?, server("outgoingServer", "smtp")?);
    let mut s = Settings { address: address.into(), imap, smtp, ..Settings::default() };
    let calendar = doc.descendants().filter(|n| n.has_tag_name("calendar") && n.attribute("type") == Some("caldav")).find(password);
    if let Some(n) = calendar
        && let Some(url) = inside(n, "url").or_else(|| inside(n, "serverURL")).filter(|u| u.starts_with("https://"))
    {
        (s.caldav, s.caldav_user) = (Some(url), user(n));
    }
    Some(s)
}

// ---- The real world ----

/// The longest wait for one answer.
const PATIENCE: Duration = Duration::from_secs(5);

pub struct Internet {
    dns: Option<TokioResolver>,
    web: reqwest::Client,
}
impl Internet {
    pub fn new() -> Result<Self> {
        let web = reqwest::Client::builder().timeout(PATIENCE).https_only(true).redirect(reqwest::redirect::Policy::limited(5)).build();
        Ok(Internet {
            dns: TokioResolver::builder_tokio().ok().and_then(|b| b.build().ok()),
            web: web.map_err(|e| Error::Offline(e.to_string()))?,
        })
    }
}
impl World for Internet {
    async fn mx(&self, domain: &str) -> Vec<String> {
        let Some(dns) = &self.dns else { return vec![] };
        let Ok(Ok(l)) = tokio::time::timeout(PATIENCE, dns.mx_lookup(format!("{domain}."))).await else { return vec![] };
        let read = |r: &RData| if let RData::MX(m) = r { Some((m.preference, m.exchange.to_string())) } else { None };
        let mut l: Vec<_> = l.answers().iter().filter_map(|r| read(&r.data)).collect();
        l.sort();
        l.into_iter().map(|x| x.1).collect()
    }
    async fn srv(&self, name: &str) -> Vec<(String, u16)> {
        let Some(dns) = &self.dns else { return vec![] };
        let Ok(Ok(l)) = tokio::time::timeout(PATIENCE, dns.srv_lookup(format!("{name}."))).await else { return vec![] };
        let read = |r: &RData| {
            if let RData::SRV(s) = r { Some((s.priority, u16::MAX - s.weight, s.target.to_string(), s.port)) } else { None }
        };
        let mut l: Vec<_> = l.answers().iter().filter_map(|r| read(&r.data)).collect();
        l.sort();
        l.into_iter().map(|x| (x.2, x.3)).collect()
    }
    async fn file(&self, url: &str) -> Option<String> {
        let mut r = self.web.get(url).send().await.ok().filter(|r| r.status().is_success())?;
        let mut b = vec![];
        while let Some(part) = r.chunk().await.ok()? {
            b.extend_from_slice(&part);
            if b.len() > 200_000 {
                return None; // Some websites answer every question with a page of their own.
            }
        }
        String::from_utf8(b).ok()
    }
    async fn finds_calendars(&self, url: &str) -> Option<String> {
        // A calendar server wants a password first. An ordinary website does not know the question.
        let ask = self.web.request(reqwest::Method::from_bytes(b"PROPFIND").expect("a fixed name"), url).header("Depth", "0");
        let basic = |h: &reqwest::header::HeaderValue| h.to_str().is_ok_and(|h| h.to_ascii_lowercase().contains("basic"));
        let r = ask.send().await.ok()?;
        // A domain often leads to the service that keeps its calendars. The person is shown that one, because it gets the password.
        (r.status() == 401 && r.headers().get_all("WWW-Authenticate").iter().any(basic)).then(|| r.url().to_string())
    }
    async fn answers(&self, h: &Host) -> bool {
        let hello = async {
            let mut b = vec![];
            Lines::connect(h, PATIENCE).await?.line(&mut b).await?;
            Ok::<_, Error>(b.starts_with(b"* OK") || b.starts_with(b"220"))
        };
        tokio::time::timeout(PATIENCE, hello).await.is_ok_and(|r| r.unwrap_or(false))
    }
}

// ---- Trying a sign-in ----

/// What works with these settings, each part by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The settings to keep. The name to sign in with may have been corrected.
    pub settings: Settings,
    pub receiving: Result<()>,
    pub sending: Result<()>,
    /// The number of calendars. Nothing if the settings have no calendar server.
    pub calendars: Option<Result<usize>>,
}

/// Signs in everywhere once. It reads only the lists of folders and calendars, and sends nothing.
pub async fn check(mut s: Settings, password: &str, wait: Duration) -> Checked {
    let calendars = async {
        let c = CaldavCalendar::new(&s, password)?;
        Some(tokio::time::timeout(wait * 2, c.check()).await.unwrap_or(Err(Error::NoAnswer)))
    };
    let receive = |s: Settings| async move { Imap::with(s, password.into(), wait).check().await };
    let (mut receiving, sending, calendars) = tokio::join!(receive(s.clone()), crate::smtp::check(&s.smtp, password, wait), calendars);
    // Some services want only the part before the @, and some the whole address. If the same password
    // works for sending, the name must be the reason.
    if matches!(receiving, Err(Error::SignIn(_))) && sending.is_ok() {
        let user = match s.imap.user.split_once('@') {
            Some((name, _)) => name.to_string(),
            None => s.smtp.user.clone(),
        };
        if user != s.imap.user {
            let other = Settings { imap: Host { user, ..s.imap.clone() }, ..s.clone() };
            if receive(other.clone()).await.is_ok() {
                (s, receiving) = (other, Ok(()));
            }
        }
    }
    Checked { settings: s, receiving, sending, calendars }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    #[derive(Default)]
    struct Fake {
        mx: HashMap<&'static str, Vec<&'static str>>,
        srv: HashMap<&'static str, Vec<(&'static str, u16)>>,
        files: HashMap<&'static str, String>,
        calendars: Vec<&'static str>,
        open: Vec<(&'static str, u16)>,
        asked: Mutex<Vec<String>>,
    }
    impl World for Fake {
        async fn mx(&self, d: &str) -> Vec<String> {
            self.asked.lock().unwrap().push(d.into());
            self.mx.get(d).into_iter().flatten().map(ToString::to_string).collect()
        }
        async fn srv(&self, n: &str) -> Vec<(String, u16)> {
            self.asked.lock().unwrap().push(n.into());
            self.srv.get(n).into_iter().flatten().map(|x| (x.0.to_string(), x.1)).collect()
        }
        async fn file(&self, u: &str) -> Option<String> {
            self.asked.lock().unwrap().push(u.into());
            self.files.get(u).cloned()
        }
        async fn finds_calendars(&self, u: &str) -> Option<String> {
            self.calendars.contains(&u).then(|| u.into())
        }
        async fn answers(&self, h: &Host) -> bool {
            self.open.iter().any(|x| x.0 == h.name && x.1 == h.port)
        }
    }
    async fn servers(w: &Fake, address: &str, login: Option<&str>) -> Suggestion {
        match discover(w, address, login).await {
            Way::Servers(s) => *s,
            other => panic!("{other:?}"),
        }
    }
    fn short(h: &Host) -> String {
        format!("{}@{}:{} {:?}", h.user, h.name, h.port, h.security)
    }

    #[tokio::test]
    async fn known_services_need_no_questions() {
        let w = Fake::default();
        let s = servers(&w, " ana@icloud.com ", None).await;
        assert_eq!((s.service, s.from, s.settings.address.as_str()), (Some(Service::ICloud), Source::Known, "ana@icloud.com"));
        assert_eq!(short(&s.settings.imap), "ana@imap.mail.me.com:993 Tls");
        assert_eq!(short(&s.settings.smtp), "ana@icloud.com@smtp.mail.me.com:587 StartTls");
        assert_eq!(servers(&w, "ana@FASTMAIL.com", None).await.settings.imap.user, "ana@FASTMAIL.com");
        assert_eq!(discover(&w, "ana@gmail.com", None).await, Way::Google);
        assert!(w.asked.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn a_domain_of_ones_own_is_recognized_by_its_mail_servers() {
        let mx = [
            ("a.example", vec!["mx01.mail.icloud.com."]),
            ("b.example", vec!["in1-smtp.messagingengine.com."]),
            ("c.example", vec!["ASPMX.L.GOOGLE.COM."]),
            ("d.example", vec!["d-example.mail.protection.outlook.com."]),
            ("e.example", vec!["mail.notgoogle.com."]),
        ];
        let w = Fake { mx: mx.into(), ..Fake::default() };
        let s = servers(&w, "ana@a.example", Some("ana.main@icloud.com")).await;
        assert_eq!((s.settings.address.as_str(), s.settings.imap.user.as_str()), ("ana@a.example", "ana.main"));
        assert_eq!((s.settings.smtp.user.as_str(), s.settings.caldav_user.as_str()), ("ana.main@icloud.com", "ana.main@icloud.com"));
        assert_eq!(servers(&w, "ana@b.example", None).await.service, Some(Service::Fastmail));
        assert_eq!(discover(&w, "ana@c.example", None).await, Way::Google);
        assert_eq!(discover(&w, "ana@d.example", None).await, Way::Microsoft);
        assert_eq!(discover(&w, "ana@e.example", None).await, Way::Unknown);
    }
    const FILE: &str = r#"<?xml version="1.0"?><clientConfig version="1.1"><emailProvider id="x"><domain>x.example</domain>
        <incomingServer type="pop3"><hostname>pop.x.example</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
        <incomingServer type="imap"><hostname>old.x.example</hostname><port>143</port><socketType>plain</socketType><username>%EMAILLOCALPART%</username></incomingServer>
        <incomingServer type="imap"><hostname>start.x.example</hostname><port>143</port><socketType>STARTTLS</socketType><username>%EMAILLOCALPART%</username></incomingServer>
        <incomingServer type="imap"><hostname>oauth.x.example</hostname><port>993</port><socketType>SSL</socketType><authentication>OAuth2</authentication></incomingServer>
        <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port><socketType>SSL</socketType>
            <username>%EMAILLOCALPART%</username><authentication>password-encrypted</authentication><authentication>password-cleartext</authentication></incomingServer>
        <outgoingServer type="smtp"><hostname>smtp.x.example</hostname><port>587</port><socketType>STARTTLS</socketType><username>%EMAILADDRESS%</username></outgoingServer>
        </emailProvider><calendar type="caldav"><url>https://dav.x.example/</url><username>%EMAILADDRESS%</username></calendar></clientConfig>"#;
    #[tokio::test]
    async fn a_domain_can_say_it_itself_and_the_whole_address_stays_here() {
        let mut w = Fake { mx: [("x.example", vec!["mx.host.co.example."])].into(), ..Fake::default() };
        w.files.insert("https://v1.ispdb.net/host.co.example", FILE.into());
        w.files.insert("https://autoconfig.x.example/mail/config-v1.1.xml", "<html>Not here</html>".into());
        w.calendars.push("https://x.example/.well-known/caldav");
        let s = servers(&w, "ana.b@x.example", None).await;
        assert_eq!(s.from, Source::List);
        assert_eq!(short(&s.settings.imap), "ana.b@imap.x.example:993 Tls");
        assert_eq!(short(&s.settings.smtp), "ana.b@x.example@smtp.x.example:587 StartTls");
        assert_eq!(s.settings.caldav.as_deref(), Some("https://dav.x.example/"));
        w.srv.insert("_imaps._tcp.x.example", vec![(".", 0), ("Mail.x.example.", 993)]);
        w.srv.insert("_submission._tcp.x.example", vec![("mail.x.example.", 587)]);
        w.srv.insert("_caldavs._tcp.x.example", vec![("dav.x.example.", 8443)]);
        let s = servers(&w, "ana.b@x.example", None).await;
        assert_eq!((s.from, short(&s.settings.imap)), (Source::Dns, "ana.b@x.example@mail.x.example:993 Tls".into()));
        assert_eq!(s.settings.caldav.as_deref(), Some("https://dav.x.example:8443/"));
        w.files.insert("https://autoconfig.x.example/mail/config-v1.1.xml", FILE.into());
        assert_eq!(servers(&w, "ana.b@x.example", None).await.from, Source::Domain);
        assert!(w.asked.lock().unwrap().iter().all(|a| !a.contains("ana")), "{:?}", w.asked);
    }
    #[tokio::test]
    async fn usual_names_are_the_last_resort() {
        let open = vec![("mail.x.example", 993), ("mail.x.example", 143), ("smtp.x.example", 587)];
        let w = Fake { open, calendars: vec!["https://x.example/.well-known/caldav"], ..Fake::default() };
        let s = servers(&w, "ana@x.example", None).await;
        assert_eq!((s.from, short(&s.settings.imap)), (Source::Guess, "ana@x.example@mail.x.example:993 Tls".into()));
        assert_eq!(short(&s.settings.smtp), "ana@x.example@smtp.x.example:587 StartTls");
        assert_eq!(s.settings.caldav.as_deref(), Some("https://x.example/.well-known/caldav"));
        for odd in
            ["", "ana", "@x.example", "ana@", "ana@localhost", "ana@x.example/path", "a b@x.example", "ana@x.example:99", "ana@127.0.0.1"]
        {
            assert_eq!(discover(&w, odd, None).await, Way::Unknown, "{odd}");
        }
    }
}
