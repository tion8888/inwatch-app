//! Describes a message as IMAP's BODYSTRUCTURE does. It shares nothing with how InWatch reads one.
pub struct Part<'a> {
    pub body: &'a str,
    main: String,
    sub: String,
    params: Vec<(String, String)>,
    head: Vec<(String, String)>,
    parts: Vec<Part<'a>>,
}

fn params(s: &str) -> Vec<(String, String)> {
    let one = |p: &str| p.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches('"').to_string()));
    s.split(';').skip(1).filter_map(one).collect()
}
fn list(l: &[(String, String)]) -> String {
    if l.is_empty() {
        return "NIL".into();
    }
    let l: Vec<String> = l.iter().map(|(k, v)| format!("\"{k}\" \"{v}\"")).collect();
    format!("({})", l.join(" "))
}

impl<'a> Part<'a> {
    pub fn new(raw: &'a str) -> Self {
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or(("", raw));
        let head = head.replace("\r\n ", " ").replace("\r\n\t", " ");
        let head: Vec<(String, String)> =
            head.split("\r\n").filter_map(|l| l.split_once(':')).map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string())).collect();
        let kind = head.iter().find(|h| h.0 == "content-type").map_or("text/plain", |h| h.1.as_str());
        let (main, sub) = kind.split(';').next().unwrap().trim().split_once('/').unwrap_or(("text", "plain"));
        let mut p = Part { body, main: main.into(), sub: sub.into(), params: params(kind), head: vec![], parts: vec![] };
        if main.eq_ignore_ascii_case("multipart") {
            let b = p.params.iter().find(|x| x.0.eq_ignore_ascii_case("boundary")).map(|x| format!("--{}", x.1)).unwrap_or_default();
            // The line break before a boundary belongs to the boundary.
            let mut pieces = body.split(b.as_str());
            pieces.next();
            for x in pieces.take_while(|x| !x.starts_with("--")) {
                let x = x.strip_prefix("\r\n").unwrap_or(x);
                p.parts.push(Part::new(x.strip_suffix("\r\n").unwrap_or(x)));
            }
        }
        p.head = head;
        p
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.head.iter().find(|h| h.0 == name).map(|h| h.1.as_str())
    }
    pub fn section(&self, s: &str) -> Option<&Part<'a>> {
        if self.parts.is_empty() {
            return (s == "1").then_some(self);
        }
        let (n, rest) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b)));
        let p = self.parts.get(n.parse::<usize>().ok()?.checked_sub(1)?)?;
        rest.map_or(Some(p), |r| p.section(r))
    }
    pub fn is_text(&self) -> bool {
        self.main.eq_ignore_ascii_case("text")
    }
    pub fn structure(&self) -> String {
        if !self.parts.is_empty() {
            let l: String = self.parts.iter().map(Part::structure).collect();
            return format!("({l} \"{}\" {} NIL NIL)", self.sub, list(&self.params));
        }
        let or_nil = |s: Option<&str>| s.map_or("NIL".to_string(), |s| format!("\"{s}\""));
        let lines = if self.is_text() { format!(" {}", self.body.matches("\r\n").count()) } else { String::new() };
        let d = self.get("content-disposition").map(|d| format!("(\"{}\" {})", d.split(';').next().unwrap().trim(), list(&params(d))));
        format!(
            "(\"{}\" \"{}\" {} {} NIL \"{}\" {}{lines} NIL {} NIL NIL)",
            self.main,
            self.sub,
            list(&self.params),
            or_nil(self.get("content-id")),
            self.get("content-transfer-encoding").unwrap_or("7bit"),
            self.body.len(),
            d.unwrap_or("NIL".into())
        )
    }
}
