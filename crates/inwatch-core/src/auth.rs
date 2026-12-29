//! Sign-in through the system browser, and access tokens that renew themselves.
use crate::provider::{Error, Result};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet, HttpRequest, HttpResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, RequestTokenError, Scope, TokenResponse, TokenUrl, basic::BasicClient,
};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Mutex,
    time::Instant,
};

const MICROSOFT: &str = "https://login.microsoftonline.com";
/// Everything InWatch asks for at Microsoft: mail, sending, calendars and settings such as categories.
/// An administrator then has to approve it only once.
pub const MICROSOFT_SCOPES: &[&str] = &[
    "openid",
    "offline_access",
    "https://graph.microsoft.com/User.Read",
    "https://graph.microsoft.com/Mail.ReadWrite",
    "https://graph.microsoft.com/Mail.Send",
    "https://graph.microsoft.com/Calendars.ReadWrite",
    "https://graph.microsoft.com/MailboxSettings.ReadWrite",
];

/// An app registration. Google calls the secret of a desktop app a secret, but it is not one.
#[derive(Clone)]
pub struct App {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub auth_url: String,
    pub token_url: String,
}

impl App {
    /// Reads the file Google offers for download after creating a desktop client.
    pub fn from_google_json(json: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let i = &v["installed"];
        let s = |k: &str| i[k].as_str().map(str::to_string);
        Some(App { client_id: s("client_id")?, client_secret: s("client_secret"), auth_url: s("auth_uri")?, token_url: s("token_uri")? })
    }
    /// A Google registration for an iPhone app. It has no secret, only this ID.
    pub fn google_phone(client_id: &str) -> Self {
        App {
            client_id: client_id.into(),
            client_secret: None,
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
        }
    }
    /// InWatch's registration at Microsoft. Any Microsoft 365 organization can use it.
    pub fn microsoft(client_id: &str) -> Self {
        let at = |what| format!("{MICROSOFT}/organizations/oauth2/v2.0/{what}");
        App { client_id: client_id.into(), client_secret: None, auth_url: at("authorize"), token_url: at("token") }
    }
    /// A link for an administrator who has to approve InWatch for their organization first.
    pub fn microsoft_approval_link(&self) -> String {
        let q = [
            ("client_id", self.client_id.as_str()),
            ("scope", "https://graph.microsoft.com/.default"),
            ("redirect_uri", "http://localhost"),
        ];
        reqwest::Url::parse_with_params(&format!("{MICROSOFT}/organizations/v2.0/adminconsent"), q).expect("valid address").into()
    }
    fn client(&self) -> Result<BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>> {
        let bad = |_| Error::SignIn("the app registration has an invalid address".into());
        let mut c = BasicClient::new(ClientId::new(self.client_id.clone()));
        if let Some(s) = &self.client_secret {
            // Google expects the ID and secret in the body.
            c = c.set_client_secret(ClientSecret::new(s.clone())).set_auth_type(oauth2::AuthType::RequestBody);
        }
        Ok(c.set_auth_uri(AuthUrl::new(self.auth_url.clone()).map_err(bad)?)
            .set_token_uri(TokenUrl::new(self.token_url.clone()).map_err(bad)?))
    }
}

#[derive(Debug)]
struct Http(String);
impl std::fmt::Display for Http {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Http {}

async fn call(http: reqwest::Client, r: HttpRequest) -> std::result::Result<HttpResponse, Http> {
    let e = |e: reqwest::Error| Http(e.without_url().to_string());
    let (parts, body) = r.into_parts();
    let r = http.request(parts.method, parts.uri.to_string()).headers(parts.headers).body(body).send().await.map_err(e)?;
    let (status, headers) = (r.status(), r.headers().clone());
    let mut out = HttpResponse::new(r.bytes().await.map_err(e)?.to_vec());
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    // A failing service is not a rejected sign-in.
    if status.is_server_error() || status.as_u16() == 429 {
        return Err(Http(format!("the sign-in service answered {status}")));
    }
    Ok(out)
}

fn failed<R: oauth2::ErrorResponse>(e: RequestTokenError<Http, R>) -> Error {
    match e {
        RequestTokenError::Request(Http(e)) => Error::Offline(e),
        RequestTokenError::ServerResponse(_) => Error::SignIn("the service no longer accepts the saved sign-in".into()),
        RequestTokenError::Parse(..) | RequestTokenError::Other(_) => Error::BadAnswer("sign-in answer".into()),
    }
}

pub(crate) fn http_client(deadline: Duration) -> reqwest::Client {
    build(client(deadline).read_timeout(deadline))
}
/// For uploads, where the service stays quiet until everything has arrived. Set a deadline on each request.
pub(crate) fn upload_client(deadline: Duration) -> reqwest::Client {
    build(client(deadline))
}
fn client(deadline: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder().connect_timeout(deadline.min(Duration::from_secs(10)))
}
fn build(b: reqwest::ClientBuilder) -> reqwest::Client {
    b.redirect(reqwest::redirect::Policy::none()).build().expect("TLS is built in")
}

type Keep = Box<dyn Fn(&str) + Send + Sync>;

/// Supplies access tokens for one account.
pub struct Tokens {
    app: App,
    refresh: std::sync::Mutex<String>,
    keep: Option<Keep>,
    http: reqwest::Client,
    access: Mutex<Option<(String, Instant)>>,
    needs: &'static [&'static str],
}

impl Tokens {
    pub fn new(app: App, refresh: String, deadline: Duration) -> Self {
        Tokens { app, refresh: refresh.into(), keep: None, http: http_client(deadline), access: Mutex::new(None), needs: &[] }
    }
    /// Refuses to work unless the person granted at least one of these permissions.
    pub fn needing(mut self, any_of: &'static [&'static str]) -> Self {
        self.needs = any_of;
        self
    }
    /// Microsoft replaces the lasting sign-in each time it is used, and the old one ends after 90 days.
    /// `keep` must save the new one in secure storage.
    pub fn keeping(mut self, keep: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.keep = Some(Box::new(keep));
        self
    }
    /// A current token. `rejected` is one the service has just refused.
    pub async fn get(&self, rejected: Option<&str>) -> Result<String> {
        let mut a = self.access.lock().await;
        if let Some((t, until)) = &*a
            && Some(t.as_str()) != rejected
            && Instant::now() < *until
        {
            return Ok(t.clone());
        }
        let http = |r| call(self.http.clone(), r);
        let refresh = self.refresh.lock().unwrap().clone();
        let r =
            self.app.client()?.exchange_refresh_token(&RefreshToken::new(refresh.clone())).request_async(&http).await.map_err(failed)?;
        if let Some(granted) = r.scopes()
            && !self.needs.is_empty()
            && !granted.iter().any(|s| self.needs.contains(&s.as_str()))
        {
            return Err(Error::SignIn("InWatch does not have the permission it needs for this account".into()));
        }
        if let Some(new) = r.refresh_token().map(|t| t.secret()).filter(|t| **t != refresh) {
            *self.refresh.lock().unwrap() = new.clone();
            if let Some(keep) = &self.keep {
                keep(new);
            }
        }
        let life = r.expires_in().unwrap_or(Duration::from_secs(300)).saturating_sub(Duration::from_secs(60));
        let t = r.access_token().secret().clone();
        *a = Some((t.clone(), Instant::now() + life));
        Ok(t)
    }
}

const GOOGLE_EXTRA: &[(&str, &str)] = &[("access_type", "offline"), ("prompt", "consent")];
// Asking for consent again here would lock out everyone whose administrator approved InWatch for them.
const MICROSOFT_EXTRA: &[(&str, &str)] = &[("prompt", "select_account")];

/// A sign-in waiting for the person to finish in their browser.
pub struct SignIn {
    /// Open this in the system browser.
    pub url: String,
    app: App,
    /// Nothing on a phone, where the system hands the browser's answer to the app.
    listener: Option<TcpListener>,
    state: CsrfToken,
    verifier: PkceCodeVerifier,
    redirect: RedirectUrl,
}

impl SignIn {
    pub async fn start(app: App, scopes: &[&str]) -> Result<Self> {
        // Google returns a lasting sign-in only when asked like this.
        Self::begin(app, scopes, "127.0.0.1", GOOGLE_EXTRA).await
    }
    /// Signs in to any Microsoft 365 organization, with [`MICROSOFT_SCOPES`].
    pub async fn microsoft(app: App) -> Result<Self> {
        // Microsoft accepts any port, but only with this name.
        Self::begin(app, MICROSOFT_SCOPES, "localhost", MICROSOFT_EXTRA).await
    }
    /// The same on a phone, where Google does not allow an address on this device. The browser comes back to
    /// an address that only this app opens, and [`SignIn::finish_with`] takes it.
    pub fn on_phone(app: App, scopes: &[&str]) -> Result<Self> {
        // Google's rule: the client ID, read backwards.
        let scheme: Vec<&str> = app.client_id.split('.').rev().collect();
        let back = format!("{}:/oauth2redirect", scheme.join("."));
        Self::prepare(app, scopes, back, None, GOOGLE_EXTRA)
    }
    /// `bundle` is the app's own identifier. The registration has to list the address made from it.
    pub fn microsoft_on_phone(app: App, bundle: &str) -> Result<Self> {
        Self::prepare(app, MICROSOFT_SCOPES, format!("msauth.{bundle}://auth"), None, MICROSOFT_EXTRA)
    }
    async fn begin(app: App, scopes: &[&str], host: &str, extra: &[(&str, &str)]) -> Result<Self> {
        let e = |e: std::io::Error| Error::SignIn(e.to_string());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(e)?;
        let port = listener.local_addr().map_err(e)?.port();
        Self::prepare(app, scopes, format!("http://{host}:{port}"), Some(listener), extra)
    }
    fn prepare(app: App, scopes: &[&str], back: String, listener: Option<TcpListener>, extra: &[(&str, &str)]) -> Result<Self> {
        let redirect = RedirectUrl::new(back).map_err(|_| Error::SignIn("the app registration is not valid".into()))?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let client = app.client()?.set_redirect_uri(redirect.clone());
        let mut r = client.authorize_url(CsrfToken::new_random).set_pkce_challenge(challenge);
        for s in scopes {
            r = r.add_scope(Scope::new((*s).into()));
        }
        for (k, v) in extra {
            r = r.add_extra_param(*k, *v);
        }
        let (url, state) = r.url();
        Ok(SignIn { url: url.into(), app, listener, state, verifier, redirect })
    }

    /// Waits for the browser to come back. Returns the refresh token to keep in secure storage.
    pub async fn finish(self, wait: Duration) -> Result<String> {
        let code = tokio::time::timeout(wait, self.code()).await.map_err(|_| Error::SignIn("no answer from the browser".into()))??;
        self.exchange(code).await
    }
    /// The same with the address that the system's browser handed to the app.
    pub async fn finish_with(self, address: &str) -> Result<String> {
        let other = || Error::SignIn("this answer belongs to another sign-in".into());
        let url = reqwest::Url::parse(address).map_err(|_| other())?;
        if !address.starts_with(self.redirect.as_str()) {
            return Err(other());
        }
        let code = self.answer(&url).ok_or_else(other)??;
        self.exchange(code).await
    }
    async fn exchange(self, code: String) -> Result<String> {
        let http = http_client(Duration::from_secs(30));
        let http = |r| call(http.clone(), r);
        let r = self
            .app
            .client()?
            .set_redirect_uri(self.redirect)
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(self.verifier)
            .request_async(&http)
            .await
            .map_err(failed)?;
        r.refresh_token().map(|t| t.secret().clone()).ok_or_else(|| Error::SignIn("the service gave no lasting sign-in".into()))
    }

    /// What the browser brought back. Nothing if it lacks our own secret and so did not come from this sign-in.
    fn answer(&self, url: &reqwest::Url) -> Option<Result<String>> {
        let q = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
        if q("state").as_deref() != Some(self.state.secret().as_str()) {
            return None;
        }
        // Microsoft's codes for an app that an administrator has to approve first.
        let why = q("error_description").unwrap_or_default();
        let approval = ["AADSTS90094", "AADSTS90095", "AADSTS65001"].iter().any(|c| why.contains(c));
        let e = if approval { "an administrator of your organization has to approve InWatch first" } else { "cancelled in the browser" };
        Some(q("code").ok_or_else(|| Error::SignIn(e.into())))
    }

    async fn code(&self) -> Result<String> {
        let Some(listener) = &self.listener else { return Err(Error::SignIn("this sign-in does not come back by itself".into())) };
        loop {
            let Ok((mut s, _)) = listener.accept().await else { continue };
            let mut buf = vec![0; 8192];
            let mut n = 0;
            // Browsers also open connections they never use, so do not wait long on one.
            while n < buf.len() && !buf[..n].windows(2).any(|w| w == b"\r\n") {
                match tokio::time::timeout(Duration::from_secs(2), s.read(&mut buf[n..])).await {
                    Ok(Ok(k)) if k > 0 => n += k,
                    _ => break,
                }
            }
            let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
            let path = line.split(' ').nth(1).unwrap_or("");
            let Ok(url) = reqwest::Url::parse(&format!("http://localhost{path}")) else { continue };
            let answer = self.answer(&url);
            let (status, text) = match &answer {
                Some(Ok(_)) => ("200 OK", "InWatch is signed in. You can close this page."),
                Some(Err(_)) => ("200 OK", "Sign-in was cancelled. You can close this page."),
                None => ("404 Not Found", ""),
            };
            let _ = s
                .write_all(format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).as_bytes())
                .await;
            let _ = s.shutdown().await;
            if let Some(answer) = answer {
                return answer;
            }
        }
    }
}
