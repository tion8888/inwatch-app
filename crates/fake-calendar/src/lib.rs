//! Local stand-ins for the parts of Google Calendar, Microsoft 365 and CalDAV servers that InWatch uses. They work out
//! repeating events in their own way, so that a mistake in InWatch cannot hide. No real events are involved.
pub mod caldav;
pub mod google;
pub mod microsoft;

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
};

/// A series from its DTSTART and its rules, one line each. The rule library refuses a first time that comes twice, on the
/// night when the clocks go back. Calendars take the earlier one, so it is worked out here.
fn series(lines: &[String]) -> rrule::RRuleSet {
    let read = |s: &str| s.parse::<rrule::RRuleSet>().unwrap_or_else(|e| panic!("{lines:?}: {e}"));
    let Some((zone, t)) = lines[0].strip_prefix("DTSTART;TZID=").and_then(|l| l.split_once(':')) else { return read(&lines.join("\n")) };
    let at = jiff::civil::DateTime::strptime("%Y%m%dT%H%M%S", t).unwrap();
    let at = jiff::tz::TimeZone::get(zone).unwrap().to_ambiguous_timestamp(at).compatible().unwrap();
    // Only for the library's own name of the zone.
    let noon = read(&format!("DTSTART;TZID={zone}:20200101T120000\nRRULE:FREQ=DAILY;COUNT=1"));
    let first = chrono::DateTime::from_timestamp(at.as_second(), 0).unwrap().with_timezone(&noon.get_dt_start().timezone());
    rrule::RRuleSet::new(first).set_from_string(&lines[1..].join("\n")).unwrap_or_else(|e| panic!("{lines:?}: {e}"))
}
#[cfg(test)]
mod tests {
    #[test]
    fn a_series_can_start_in_the_hour_that_comes_twice() {
        let l = ["DTSTART;TZID=America/New_York:20261101T010000", "RRULE:FREQ=DAILY;INTERVAL=2;COUNT=2"].map(str::to_string);
        let t: Vec<_> = super::series(&l).all(9).dates.iter().map(|t| t.with_timezone(&chrono::Utc).to_rfc3339()).collect();
        assert_eq!(t, ["2026-11-01T05:00:00+00:00", "2026-11-03T06:00:00+00:00"]);
    }
}

/// Faults a test can switch on.
#[derive(Default)]
pub struct Faults {
    /// Every request is accepted and never answered.
    pub hang_all: bool,
    /// Requests about these calendars are accepted and never answered.
    pub hang_calendars: HashSet<String>,
    /// Every request fails with this status.
    pub outage: Option<u16>,
    /// Nobody enabled the calendar for the app's registration. The text is the body of the answer.
    pub switched_off: Option<Value>,
    /// Out of 100 requests of any kind, how many end with a closed connection and no answer at all.
    pub hang_up: u64,
    /// The person withdrew access.
    pub revoked: bool,
    /// Saves fail with this status and reason.
    pub refuse_saves: Option<(u16, &'static str)>,
    /// Act on this many saves, then lose the answer.
    pub lose_answers: u32,
    /// Lose this many saves before they are acted on.
    pub lose_requests: u32,
    /// These events come back as nonsense.
    pub garbage_ids: HashSet<String>,
    /// Entries per page. 0 means the service's own number.
    pub page: usize,
    /// Microsoft refuses a window with more entries than this. 0 means that there is no limit.
    pub most: usize,
    /// Every link from an earlier answer fails with this status.
    pub broken_links: Option<u16>,
    /// Out of 100 saves, how many go wrong in some way.
    pub chaos: u64,
    /// Microsoft lists changed times without the series they belong to.
    pub leave_out_series: bool,
    /// Microsoft does not know the times of a series yet when it is asked for them this many times.
    pub late_times: u32,
    /// Google answers that all is well and keeps the old repeat rule.
    pub keep_rules: bool,
}

/// A save that was acted on.
#[derive(Debug, Clone)]
pub struct Write {
    pub method: String,
    pub path: Vec<String>,
    pub query: HashMap<String, String>,
    pub body: Value,
    /// The body, if it was not JSON.
    pub text: String,
    pub status: u16,
}

pub struct Ask<'a> {
    pub method: &'a str,
    pub path: Vec<&'a str>,
    pub query: HashMap<String, String>,
    pub if_match: Option<String>,
    pub prefer: String,
    pub body: Value,
    /// The body as it came.
    pub text: String,
    pub head: HashMap<String, String>,
}
impl Ask<'_> {
    fn q(&self, k: &str) -> Option<&str> {
        self.query.get(k).map(String::as_str)
    }
}
pub type Answer = (u16, Value);

pub trait Service: Send + 'static {
    /// What comes before the service's own paths.
    const ROOT: &'static str;
    fn common(&mut self) -> &mut Common;
    fn answer(&mut self, a: &Ask) -> Answer;
    fn error(code: u16, reason: &str) -> Value;
    fn is_save(a: &Ask) -> bool {
        a.method != "GET"
    }
    fn admits(sign_in: &str) -> bool {
        sign_in == "Bearer access-1" || sign_in.starts_with("Bearer all-")
    }
    fn respond(a: Answer) -> Response {
        reply(a)
    }
}

#[derive(Default)]
pub struct Common {
    pub url: String,
    pub faults: Faults,
    pub writes: Vec<Write>,
    /// How many requests of any kind arrived.
    pub requests: u64,
    chance: u64,
}

pub struct Server<S> {
    pub url: String,
    state: Arc<Mutex<S>>,
    task: tokio::task::JoinHandle<()>,
}
impl<S: Service> Server<S> {
    pub fn lock(&self) -> MutexGuard<'_, S> {
        self.state.lock().unwrap()
    }
    /// Closes the port, as if the network were gone.
    pub fn stop(&self) {
        self.task.abort();
    }
    pub fn faults(&self, f: impl FnOnce(&mut Faults)) {
        f(&mut self.lock().common().faults);
    }
    pub fn writes(&self) -> Vec<Write> {
        self.lock().common().writes.clone()
    }
    /// A change that the person or someone else makes in another program. Returns the answer.
    pub fn elsewhere(&self, method: &str, path: &str, query: &[(&str, &str)], body: Value) -> Value {
        let query = query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let prefer = "outlook.timezone=\"UTC\"".to_string();
        let a =
            Ask { method, path: path.split('/').collect(), query, if_match: None, prefer, body, text: String::new(), head: HashMap::new() };
        let (status, v) = self.lock().answer(&a);
        assert!(status < 300, "{method} {path}: {status} {v}");
        v
    }
}
impl<S> Drop for Server<S> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn start<S: Service>(s: S) -> Server<S> {
    start_at(s, 0).await
}
pub async fn start_at<S: Service>(mut s: S, port: u16) -> Server<S> {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    s.common().url.clone_from(&url);
    let state = Arc::new(Mutex::new(s));
    let app = Router::new().fallback(handle::<S>).with_state(state.clone());
    let task = tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Server { url, state, task }
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn decoded(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

/// The connection breaks before the answer is complete.
fn cut() -> Response {
    let parts = [Ok("{".to_string()), Err(std::io::Error::other("cut"))];
    Body::from_stream(futures_util::stream::iter(parts)).into_response()
}
fn reply((status, v): Answer) -> Response {
    let s = StatusCode::from_u16(status).unwrap();
    if v.is_null() { s.into_response() } else { (s, Json(v)).into_response() }
}

async fn handle<S: Service>(
    State(s): State<Arc<Mutex<S>>>,
    method: Method,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    enum Then {
        Hang,
        HangUp,
        Cut,
        Reply(Answer),
        Slow(Value),
    }
    let head = |n: &str| h.get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
    let then = 'then: {
        let mut s = s.lock().unwrap();
        s.common().requests += 1;
        let c = s.common();
        if mix(c.requests) % 100 < c.faults.hang_up {
            break 'then Then::HangUp;
        }
        let f = &c.faults;
        if f.hang_all {
            break 'then Then::Hang;
        }
        if let Some(c) = f.outage {
            break 'then Then::Reply((c, S::error(c, "backendError")));
        }
        if let Some(v) = f.switched_off.clone()
            && uri.path() != "/token"
        {
            break 'then Then::Reply((403, v));
        }
        if uri.path() == "/token" {
            break 'then Then::Reply(if f.revoked {
                (400, json!({"error": "invalid_grant"}))
            } else {
                (200, json!({"access_token": "access-1", "refresh_token": "refresh-1", "token_type": "Bearer", "expires_in": 3599}))
            });
        }
        if f.revoked || !head("authorization").is_some_and(|t| S::admits(&t)) {
            break 'then Then::Reply((401, S::error(401, "authError")));
        }
        let Some(rest) = uri.path().strip_prefix(S::ROOT) else { break 'then Then::Reply((404, S::error(404, "notFound"))) };
        let path: Vec<String> = rest.split('/').map(decoded).collect();
        if path.iter().any(|p| f.hang_calendars.contains(p)) {
            break 'then Then::Hang;
        }
        let ask = Ask {
            method: method.as_str(),
            path: path.iter().map(String::as_str).collect(),
            query,
            if_match: head("if-match"),
            prefer: head("prefer").unwrap_or_default(),
            body: serde_json::from_slice(&body).unwrap_or_default(),
            text: String::from_utf8_lossy(&body).into_owned(),
            head: h.iter().filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_string()))).collect(),
        };
        if !S::is_save(&ask) {
            break 'then Then::Reply(s.answer(&ask));
        }
        if let Some((c, why)) = f.refuse_saves {
            break 'then Then::Reply((c, S::error(c, why)));
        }
        let c = s.common();
        c.chance += 1;
        let r = mix(c.chance);
        let mut fate = if r % 100 < c.faults.chaos { 1 + r / 100 % 5 } else { 0 };
        if c.faults.lose_requests > 0 {
            c.faults.lose_requests -= 1;
            fate = 6;
        }
        match fate {
            1 => break 'then Then::Cut,
            2 => break 'then Then::Reply((503, S::error(503, "backendError"))),
            3 => break 'then Then::Slow(S::error(429, "rateLimitExceeded")),
            6 => break 'then Then::Hang,
            _ => {}
        }
        let a = s.answer(&ask);
        let c = s.common();
        c.writes.push(Write {
            method: method.to_string(),
            path: path.clone(),
            query: ask.query,
            body: ask.body,
            text: ask.text,
            status: a.0,
        });
        if c.faults.lose_answers > 0 && a.0 < 300 {
            c.faults.lose_answers -= 1;
            break 'then Then::Hang;
        }
        match fate {
            4 => Then::Cut,
            5 => Then::Reply((500, S::error(500, "backendError"))),
            _ => Then::Reply(a),
        }
    };
    match then {
        Then::Hang => std::future::pending().await,
        // Ends the task of this connection, which closes it. Unlike a panic, this prints nothing.
        Then::HangUp => std::panic::resume_unwind(Box::new("hung up")),
        Then::Cut => cut(),
        Then::Reply(a) => S::respond(a),
        Then::Slow(v) => ([("retry-after", "0")], S::respond((429, v))).into_response(),
    }
}

/// What a change to a series does to one of its changed times: every part that was still like the series
/// changes along. A part of its own stays at Microsoft, and Google replaces it too (`all`). Real calendars
/// did this on 2026-12-24.
fn change_along(time: &mut Value, change: &Value, before: &Value, after: &Value, all: bool) -> bool {
    let mut changed = false;
    for k in change.as_object().into_iter().flatten().map(|(k, _)| k).filter(|k| !["start", "end", "recurrence"].contains(&k.as_str())) {
        if before[k] != after[k] && (all || time[k] == before[k]) {
            time[k] = after[k].clone();
            changed = true;
        }
    }
    changed
}

/// Applies a partial change: `null` removes a value, and lists are replaced.
fn patch(v: &mut Value, p: &Value) {
    let Some(p) = p.as_object() else {
        *v = p.clone();
        return;
    };
    if !v.is_object() {
        *v = json!({});
    }
    for (k, x) in p {
        if x.is_null() {
            v.as_object_mut().unwrap().remove(k);
        } else {
            patch(&mut v[k], x);
        }
    }
}
