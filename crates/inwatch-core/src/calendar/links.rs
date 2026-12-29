//! Finds the link to join an online meeting, whichever service made it.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Join {
    /// Such as "Zoom". Shown on the Join button.
    pub service: String,
    pub url: String,
}

/// Address of the service, how its meeting links continue, and its name. The address itself and
/// anything below it count, such as `us02web.zoom.us`.
const SERVICES: &[(&str, &[&str], &str)] = &[
    ("meet.google.com", &["/"], "Google Meet"),
    ("zoom.us", &["/j/", "/my/", "/w/", "/s/", "/wc/"], "Zoom"),
    ("zoomgov.com", &["/j/", "/my/", "/w/", "/s/"], "Zoom"),
    ("teams.microsoft.com", &["/l/meetup-join/", "/meet/"], "Microsoft Teams"),
    ("teams.microsoft.us", &["/l/meetup-join/", "/meet/"], "Microsoft Teams"),
    ("teams.live.com", &["/meet/"], "Microsoft Teams"),
    ("webex.com", &["/meet/", "/join/", "/j.php", "/wbxmjs/", "/m/", "/webappng/"], "Webex"),
    ("facetime.apple.com", &["/join"], "FaceTime"),
    ("gotomeeting.com", &["/join/"], "GoTo Meeting"),
    ("meet.goto.com", &["/"], "GoTo Meeting"),
    ("whereby.com", &["/"], "Whereby"),
    ("meet.jit.si", &["/"], "Jitsi"),
    ("chime.aws", &["/"], "Amazon Chime"),
    ("ringcentral.com", &["/join/", "/j/"], "RingCentral"),
    ("app.slack.com", &["/huddle/"], "Slack"),
];

/// Which service a link belongs to. Only secure links with something after the address count.
fn service(url: &str) -> Option<&'static str> {
    let u = reqwest::Url::parse(url).ok()?;
    let host = u.host_str()?;
    if u.scheme() != "https" || !u.username().is_empty() || u.path().len() < 2 {
        return None;
    }
    let is = |s: &str| host == s || host.strip_suffix(s).is_some_and(|h| h.ends_with('.'));
    SERVICES.iter().find(|(s, paths, _)| is(s) && paths.iter().any(|p| u.path().to_ascii_lowercase().contains(p))).map(|s| s.2)
}

/// Mail filters wrap links in their own. This gives the link inside.
fn unwrap(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    let host = u.host_str()?;
    let name = match host {
        _ if host.ends_with(".safelinks.protection.outlook.com") => "url",
        "www.google.com" if u.path() == "/url" => "q",
        _ => return None,
    };
    u.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

/// A link that the service itself gave for the meeting. It counts even if the service is unknown here.
pub(crate) fn given(url: &str) -> Option<Join> {
    let u = reqwest::Url::parse(url).ok().filter(|u| u.scheme() == "https" && u.username().is_empty())?;
    let name = service(url).map_or_else(|| u.host_str().unwrap_or("the meeting").to_string(), str::to_string);
    Some(Join { service: name, url: url.into() })
}

/// The first meeting link in some text or HTML.
pub fn find(text: &str) -> Option<Join> {
    let mut rest = text;
    while let Some(i) = rest.find("https://") {
        let from = &rest[i..];
        let end = from.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '\\' | '`' | '|')).unwrap_or(from.len());
        let link = from[..end].replace("&amp;", "&");
        let link = link.trim_end_matches(['.', ',', ';', ')', ']', '!', '*']);
        let inner = unwrap(link);
        let link = inner.as_deref().unwrap_or(link);
        if let Some(s) = service(link) {
            return Some(Join { service: s.into(), url: link.into() });
        }
        rest = &from["https://".len()..];
    }
    None
}

/// The words in HTML, for comparing. Not for showing.
pub(crate) fn plain(html: &str) -> String {
    let lower = html.to_ascii_lowercase(); // The same length, so places in one are places in the other.
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find('<') {
        out.push_str(&html[at..at + i]);
        out.push(' ');
        at += i;
        // Styles and comments are not words.
        let end = match &lower[at..] {
            t if t.starts_with("<style") => "</style>",
            t if t.starts_with("<head") => "</head>",
            t if t.starts_with("<!--") => "-->",
            _ => ">",
        };
        at = lower[at..].find(end).map_or(html.len(), |n| at + n + end.len());
    }
    out.push_str(&html[at..]);
    for (a, b) in
        [("&nbsp;", " "), ("&#160;", " "), ("\u{a0}", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")]
    {
        out = out.replace(a, b);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_meeting_links_from_many_services() {
        let is = |t: &str, s: &str, u: &str| {
            assert_eq!(find(t), Some(Join { service: s.into(), url: u.into() }), "{t}");
        };
        is("Join: https://us02web.zoom.us/j/123456?pwd=abc.", "Zoom", "https://us02web.zoom.us/j/123456?pwd=abc");
        is("<a href=\"https://acme.zoom.us/my/room?a=1&amp;b=2\">x</a>", "Zoom", "https://acme.zoom.us/my/room?a=1&b=2");
        is("see https://example.com, or <https://meet.google.com/abc-defg-hij>", "Google Meet", "https://meet.google.com/abc-defg-hij");
        let teams = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0";
        is(teams, "Microsoft Teams", teams);
        let wrapped = "https://nam02.safelinks.protection.outlook.com/?url=https%3A%2F%2Facme.webex.com%2Fmeet%2Froom&data=1";
        is(wrapped, "Webex", "https://acme.webex.com/meet/room");
        is("https://www.google.com/url?q=https://whereby.com/room&sa=D", "Whereby", "https://whereby.com/room");
    }

    #[test]
    fn ignores_lookalikes_and_other_links() {
        for t in [
            "https://zoom.us/",
            "https://zoom.us/pricing",
            "http://zoom.us/j/1",
            "https://notzoom.us/j/1",
            "https://zoom.us.example.com/j/1",
            "https://zoom.us@example.com/j/1",
            "https://",
            "nothing here",
        ] {
            assert_eq!(find(t), None, "{t}");
        }
    }

    #[test]
    fn compares_words_rather_than_markup() {
        let a = "<html><head><style>p {color: red}</style></head><body><p>Hello&nbsp;there,</p>\r\n<p>you &amp; me</p></body></html>";
        assert_eq!(plain(a), "Hello there, you & me");
        assert_eq!(plain("Hello there,<br>you &amp; me"), plain(a));
        assert_eq!(plain("a < b"), "a");
    }
}
