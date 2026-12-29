//! Links that say one address and lead to another, which is how most false bank and parcel mails work.
use reqwest::Url;

/// A link whose text names another place than the one it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub says: String,
    pub leads_to: String,
}

/// Whether two servers belong to the same owner: `www.example.com` and `shop.example.com` do, `example.co.uk` and
/// `other.co.uk` do not.
pub(crate) fn is_same_owner(one: &str, other: &str) -> bool {
    let (one, other) = (one.trim_end_matches('.'), other.trim_end_matches('.'));
    // An address made of numbers has no owner that could be read from it.
    let is_name = |h: &str| !h.starts_with('[') && h.parse::<std::net::Ipv4Addr>().is_err();
    one == other || (is_name(one) && is_name(other) && psl::domain_str(one).is_some_and(|d| psl::domain_str(other) == Some(d)))
}

/// These endings are also those of files, and a file is what a person means by them.
const FILES: [&str; 10] = [".zip", ".mov", ".md", ".sh", ".py", ".rs", ".ps", ".pl", ".ai", ".app"];

/// The server that a word names, if it looks like a web address to a person.
fn named(word: &str) -> Option<String> {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '[' && c != ']').to_lowercase();
    let whole = w.starts_with("http://") || w.starts_with("https://");
    let host = w.split(['/', '?', '#']).next().unwrap_or("");
    let bare = || {
        let known = psl::suffix(host.as_bytes()).is_some_and(|s| s.is_known() && s != host.as_bytes());
        !w.contains('@') && (w.starts_with("www.") || (known && !FILES.iter().any(|f| w.ends_with(f))))
    };
    if !whole && !bare() {
        return None;
    }
    let u = Url::parse(&if whole { w.clone() } else { format!("https://{w}") }).ok()?;
    u.host_str().filter(|h| h.contains('.')).map(Into::into)
}

/// Mail filters put an address of their own around each link. This is the one inside.
fn unwrapped(u: Url) -> Url {
    let host = u.host_str().unwrap_or("");
    let part = |name: &str| u.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let inner = if host.ends_with(".safelinks.protection.outlook.com") {
        part("url")
    } else if host == "www.google.com" && u.path() == "/url" {
        part("q").or_else(|| part("url"))
    } else if host == "urldefense.com" {
        u.path()
            .strip_prefix("/v3/__")
            .and_then(|p| p.split_once("__;"))
            .map(|(p, _)| p.replacen(":/", "://", 1).replacen(":///", "://", 1))
    } else {
        None
    };
    inner.and_then(|i| Url::parse(&i).ok()).unwrap_or(u)
}

/// What to warn of before a link opens, going by its text and its address.
pub fn mismatch(text: &str, address: &str) -> Option<Mismatch> {
    let u = unwrapped(Url::parse(address).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?);
    let to = u.host_str()?.to_string();
    // A long text around a link is not an address.
    let says = text.split_whitespace().take(40).find_map(named)?;
    (!is_same_owner(&says, &to)).then_some(Mismatch { says, leads_to: to })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_links_that_say_something_else() {
        for (text, address, says, to) in [
            ("https://www.bank.example/login", "https://evil.example/x", "www.bank.example", "evil.example"),
            ("paypal.com", "https://paypal.com.evil.net/", "paypal.com", "paypal.com.evil.net"),
            ("Go to www.paypal.com now", "http://10.0.0.1/", "www.paypal.com", "10.0.0.1"),
            ("PayPal.com/help", "https://paypal.com@evil.net", "paypal.com", "evil.net"),
            ("paypal.com", "https://pаypal.com", "paypal.com", "xn--pypal-4ve.com"),
            ("me.github.io", "https://you.github.io", "me.github.io", "you.github.io"),
            (
                "bbc.co.uk",
                "https://eur01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fevil.co.uk%2F&data=1",
                "bbc.co.uk",
                "evil.co.uk",
            ),
        ] {
            assert_eq!(mismatch(text, address), Some(Mismatch { says: says.into(), leads_to: to.into() }), "{text} {address}");
        }
    }

    #[test]
    fn leaves_ordinary_links_alone() {
        for (text, address) in [
            ("Take a look", "https://click.mailer.example/abc"),
            ("", "https://a.example"),
            ("example.com", "https://www.example.com/path"),
            ("https://example.com/a…", "https://links.example.com/a?b"),
            ("(www.example.com).", "https://example.com"),
            ("README.md", "https://github.com/a/b"),
            ("report.pdf", "https://drive.google.com/x"),
            ("Version 2.10", "https://a.example"),
            ("pat@example.com", "mailto:pat@example.com"),
            ("pat@example.com", "https://other.example"),
            ("https://example.com", "https://nam02.safelinks.protection.outlook.com/?url=https%3A%2F%2Fexample.com%2Fx&data=1"),
            ("https://example.com", "https://www.google.com/url?q=https://example.com/&sa=D"),
            ("https://example.com/x", "https://urldefense.com/v3/__https://example.com/x__;!!abc$"),
            ("zürich.ch", "https://www.xn--zrich-kva.ch/"),
        ] {
            assert_eq!(mismatch(text, address), None, "{text} {address}");
        }
    }
}
