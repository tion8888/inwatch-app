//! Turning what an IMAP server says about a message into headers and readable parts.
use super::wire::Value;
use crate::{
    compose::one_line,
    provider::{Attachment, Content, Header},
};
use mail_parser::{AddressList, Mailbox, MessageParser, TextList};

/// The headers InWatch shows or needs. One request asks for all of them.
pub const HEADERS: &str = "BODY.PEEK[HEADER.FIELDS (FROM TO CC SUBJECT MESSAGE-ID REPLY-TO REFERENCES IN-REPLY-TO)]";

/// The value that follows a name in `(UID 5 FLAGS (...))`.
pub fn field<'a>(l: &'a [Value], name: &str) -> Option<&'a Value> {
    l.chunks(2).find(|p| p[0].is(name)).and_then(|p| p.get(1))
}
/// The contents of the first `BODY[...]`, whatever exactly stands in the brackets.
pub fn body(l: &[Value]) -> Option<&[u8]> {
    let name = |v: &Value| matches!(v, Value::Atom(a) if a.to_ascii_uppercase().starts_with("BODY["));
    l.chunks(2).find(|p| name(&p[0])).and_then(|p| p.get(1)).and_then(|v| if *v == Value::Nil { Some(&b""[..]) } else { v.bytes() })
}
pub fn sections(l: &[Value]) -> impl Iterator<Item = (String, &[u8])> {
    l.chunks(2).filter_map(|p| {
        let Value::Atom(a) = &p[0] else { return None };
        let s = a.get(5..).filter(|_| a.to_ascii_uppercase().starts_with("BODY["))?;
        let s = s.split(']').next()?.to_ascii_uppercase();
        let v = p.get(1)?;
        Some((s, if *v == Value::Nil { &b""[..] } else { v.bytes()? }))
    })
}

/// `17-Jul-1996 02:44:25 -0700` in milliseconds since 1970.
pub fn date(s: &str) -> Option<i64> {
    let p: Vec<&str> = s.trim().split([' ', '-', ':']).collect();
    let [d, m, y, h, min, sec, ..] = p[..] else { return None };
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let m = months.iter().position(|x| m.eq_ignore_ascii_case(x))? + 1;
    let zone = s.trim().rsplit(' ').next()?;
    let (sign, z) = if let Some(z) = zone.strip_prefix('-') { (-1, z) } else { (1, zone.trim_start_matches('+')) };
    let z: i64 = z.parse().ok()?;
    let at = jiff::civil::date(y.parse().ok()?, m as i8, d.parse().ok()?).at(h.parse().ok()?, min.parse().ok()?, sec.parse().ok()?, 0);
    let at = jiff::tz::TimeZone::UTC.to_timestamp(at).ok()?.as_millisecond();
    Some(at - sign * (z / 100 * 60 + z % 100) * 60_000)
}

fn people(l: Option<AddressList>) -> String {
    let one = |a: Mailbox| {
        let address = one_line(a.address()?);
        let name = one_line(a.name().unwrap_or(""));
        let plain = name.chars().all(|c| c.is_alphanumeric() || " .-_'".contains(c));
        Some(match (name.is_empty(), plain) {
            (true, _) => address,
            (_, true) => format!("{name} <{address}>"),
            _ => format!("\"{}\" <{address}>", name.replace('\\', "\\\\").replace('"', "\\\"")),
        })
    };
    l.iter().flat_map(AddressList::mailboxes).filter_map(one).collect::<Vec<_>>().join(", ")
}

/// Everything but the labels. `None` if a needed part is missing.
pub fn header(l: &[Value], id: &str) -> Option<Header> {
    let raw = body(l)?;
    let m = MessageParser::new().parse_headers(raw)?;
    let ids = |v: Option<TextList>| v.iter().flat_map(TextList::iter).map(|i| format!("<{}>", one_line(i))).collect::<Vec<_>>().join(" ");
    let message_id = m.message_id().map(|i| format!("<{}>", one_line(i))).unwrap_or_default();
    let mut references = ids(m.references());
    let answers = ids(m.in_reply_to());
    if references.is_empty() {
        references.clone_from(&answers);
    }
    // Every answer lists the message that began the conversation first.
    let first = references.split(' ').next().filter(|r| !r.is_empty()).unwrap_or(&message_id);
    let thread = match field(l, "THREADID") {
        Some(Value::List(t)) if !t.is_empty() => t[0].text()?,
        _ if first.is_empty() => id.to_string(),
        _ => first.to_string(),
    };
    let to: Vec<String> = [people(m.to()), people(m.cc())].into_iter().filter(|s| !s.is_empty()).collect();
    Some(Header {
        thread,
        labels: vec![],
        date: field(l, "INTERNALDATE").and_then(Value::text).and_then(|d| date(&d))?,
        from: people(m.from()),
        to: to.join(", "),
        subject: one_line(m.subject().unwrap_or("")),
        snippet: field(l, "PREVIEW").and_then(Value::text).map(|s| one_line(&s)).unwrap_or_default(),
        message_id,
        reply_to: people(m.reply_to()),
        references,
        size: field(l, "RFC822.SIZE").and_then(Value::number).unwrap_or(0) as i64,
    })
}

/// One part of a message, as BODYSTRUCTURE describes it.
#[derive(Debug, Default, Clone)]
pub struct Part {
    pub section: String,
    pub mime: String,
    params: String,
    disposition: String,
    pub encoding: String,
    pub octets: u64,
    content_id: Option<String>,
}
fn params(v: Option<&Value>) -> String {
    let l = v.and_then(Value::list).unwrap_or_default();
    let one = |p: &[Value]| Some(format!("; {}=\"{}\"", p[0].text()?, p.get(1)?.text()?.replace(['\\', '"', '\r', '\n'], " ")));
    l.chunks(2).filter_map(one).collect()
}

/// The parts of a message in order, without the ones that only hold others.
pub fn parts(v: &Value) -> Option<Vec<Part>> {
    let mut out = vec![];
    walk(v, "", &mut out, 0)?;
    Some(out)
}
fn walk(v: &Value, at: &str, out: &mut Vec<Part>, depth: usize) -> Option<()> {
    let l = v.list()?;
    if depth > 50 || out.len() > 2000 {
        return None;
    }
    if let Value::List(_) = l.first()? {
        for (n, p) in l.iter().take_while(|p| matches!(p, Value::List(_))).enumerate() {
            let at = if at.is_empty() { (n + 1).to_string() } else { format!("{at}.{}", n + 1) };
            walk(p, &at, out, depth + 1)?;
        }
        return Some(());
    }
    let low = |n: usize| l.get(n).and_then(Value::text).unwrap_or_default().to_ascii_lowercase();
    let mime = format!("{}/{}", low(0), low(1));
    // How far the fixed part goes depends on the type.
    let more = if mime.starts_with("text/") {
        8
    } else if mime == "message/rfc822" {
        10
    } else {
        7
    };
    let d = l.get(more + 1).and_then(Value::list);
    let disposition = d.map(|d| format!("{}{}", d.first().and_then(Value::text).unwrap_or_default(), params(d.get(1))));
    out.push(Part {
        section: if at.is_empty() { "1".into() } else { at.into() },
        mime,
        params: params(l.get(2)),
        disposition: disposition.unwrap_or_default(),
        encoding: low(5),
        octets: l.get(6)?.number()?,
        content_id: l.get(3).and_then(Value::text).map(|i| i.trim_matches(['<', '>', ' ']).into()),
    });
    Some(())
}

/// Text longer than this is kept as a file instead of being shown.
const MOST_TEXT: u64 = 4 << 20;

impl Part {
    fn head(&self) -> String {
        let d = if self.disposition.is_empty() { String::new() } else { format!("Content-Disposition: {}\r\n", self.disposition) };
        let e = if self.encoding.is_empty() { "7bit" } else { &self.encoding };
        format!("Content-Type: {}{}\r\n{d}Content-Transfer-Encoding: {}\r\n\r\n", self.mime, self.params, one_line(e))
    }
    fn name(&self) -> String {
        let head = self.head();
        let m = MessageParser::new().parse(head.as_bytes());
        m.and_then(|m| m.parts().next()?.attachment_name().map(one_line)).unwrap_or_default()
    }
    pub fn is_text(&self) -> bool {
        ["text/plain", "text/html"].contains(&self.mime.as_str())
            && !self.disposition.to_ascii_lowercase().starts_with("attachment")
            && self.octets <= MOST_TEXT
            && self.name().is_empty()
    }
    /// Undoes what was done to the text for its journey.
    pub fn read(&self, data: &[u8]) -> String {
        let mut raw = Part { disposition: String::new(), ..self.clone() }.head().into_bytes();
        raw.extend_from_slice(data);
        let m = MessageParser::new().parse(&raw);
        let t = m.as_ref().and_then(|m| Some(m.parts().next()?.text()?.into_owned()));
        t.unwrap_or_else(|| String::from_utf8_lossy(data).into_owned())
    }
    pub fn attachment(&self) -> Attachment {
        let size = if self.encoding == "base64" { self.octets * 76 / 78 / 4 * 3 } else { self.octets };
        let mut name = self.name();
        if name.is_empty() && self.mime == "message/rfc822" {
            name = "Attached message.eml".into();
        }
        Attachment {
            part: self.section.clone(),
            remote_id: Some(format!("{} {} {}", self.section, self.octets, self.encoding)),
            name,
            mime: self.mime.clone(),
            content_id: self.content_id.clone(),
            size: size as i64,
            data: None,
        }
    }
}
/// A file as it was before its journey.
pub fn file(encoding: &str, data: &[u8]) -> Vec<u8> {
    if !["base64", "quoted-printable"].contains(&encoding) {
        return data.to_vec();
    }
    let mut raw = format!("Content-Type: application/octet-stream\r\nContent-Transfer-Encoding: {encoding}\r\n\r\n").into_bytes();
    raw.extend_from_slice(data);
    MessageParser::new().parse(&raw).and_then(|m| Some(m.parts().next()?.decoded().to_vec())).unwrap_or_default()
}

pub fn add_text(c: &mut Content, html: bool, s: &str) {
    let into = if html { &mut c.html } else { &mut c.text };
    match into {
        Some(t) => {
            t.push('\n');
            t.push_str(s);
        }
        None => *into = Some(s.into()),
    }
}
/// Reads a complete message, for servers that cannot describe its parts.
pub fn whole(raw: &[u8]) -> Option<Content> {
    let m = MessageParser::new().parse(raw)?;
    let mut c = Content::default();
    for p in m.root().parts() {
        let mime = p.content_type().map(|t| format!("{}/{}", t.ctype(), t.subtype().unwrap_or("plain")).to_ascii_lowercase());
        let mime = mime.unwrap_or("text/plain".into());
        if mime.starts_with("multipart/") {
            continue;
        }
        let named = p.attachment_name().is_some() || p.content_disposition().is_some_and(|d| d.is_attachment());
        match p.text().filter(|_| !named && ["text/plain", "text/html"].contains(&mime.as_str())) {
            Some(t) => add_text(&mut c, mime == "text/html", &t),
            None => c.attachments.push(Attachment {
                part: format!("whole {}", c.attachments.len()),
                remote_id: None,
                name: p.attachment_name().map(one_line).unwrap_or_default(),
                mime,
                content_id: p.content_id().map(|i| i.trim_matches(['<', '>']).into()),
                size: p.decoded().len() as i64,
                data: Some(p.decoded().to_vec()),
            }),
        }
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::{super::wire::parse, *};

    #[test]
    fn headers_from_a_real_looking_answer() {
        let h = "From: \"Doe, J\\\"\" <j@example.com>\r\nTo: =?utf-8?q?Zo=C3=AB?= <z@example.com>, b@example.com\r\nCc: C <c@example.com>\r\n\
                 Subject: =?utf-8?b?SGk=?=\r\n there\r\nMessage-ID: <m@x>\r\nReferences: <a@x>\r\n <b@x>\r\nIn-Reply-To: <b@x>\r\n\r\n";
        let l =
            format!("UID 5 INTERNALDATE \"17-Jul-1996 02:44:25 -0730\" RFC822.SIZE 99 BODY[HEADER.FIELDS (FROM)] {{{}}}\r\n{h}", h.len());
        let v = parse(l.as_bytes()).unwrap();
        let h = header(&v, "id").unwrap();
        assert_eq!(
            (h.from.as_str(), h.to.as_str()),
            ("\"Doe, J\\\"\" <j@example.com>", "Zoë <z@example.com>, b@example.com, C <c@example.com>")
        );
        assert_eq!((h.subject.as_str(), h.thread.as_str(), h.references.as_str()), ("Hi there", "<a@x>", "<a@x> <b@x>"));
        assert_eq!((h.date, h.size, h.message_id.as_str()), (837_598_465_000, 99, "<m@x>"));
        assert_eq!(crate::compose::addresses(&h.from)[0].name, "Doe, J\"");
    }

    #[test]
    fn parts_from_a_structure() {
        let s = br#"((("text" "plain" ("charset" "iso-8859-1") NIL NIL "quoted-printable" 9 1 NIL NIL NIL)("text" "html" NIL NIL NIL "7bit" 5 1) "alternative")
            ("application" "pdf" ("name" "a.pdf") "<c@x>" NIL "base64" 780 NIL ("attachment" ("filename*0*" "utf-8''%C3%A4" "filename*1*" "b.pdf")) NIL)
            ("message" "rfc822" NIL NIL NIL "7bit" 50 (NIL NIL) ("text" "plain" NIL NIL NIL "7bit" 1 1) 3 NIL ("attachment" NIL)) "mixed")"#;
        let p = parts(&parse(s).unwrap()[0]).unwrap();
        assert_eq!(p.iter().map(|p| p.section.as_str()).collect::<Vec<_>>(), ["1.1", "1.2", "2", "3"]);
        assert_eq!(p.iter().map(Part::is_text).collect::<Vec<_>>(), [true, true, false, false]);
        assert_eq!(p[0].read(b"caf=E9 =\r\nok"), "café ok");
        let a = p[2].attachment();
        assert_eq!((a.name.as_str(), a.size, a.content_id.as_deref()), ("äb.pdf", 570, Some("c@x")));
        assert_eq!(p[3].attachment().name, "Attached message.eml");
        assert_eq!(file("base64", b"aGVs\r\nbG8=\r\n"), b"hello");
        let one = parts(&parse(br#"("text" "plain" NIL NIL NIL "7bit" 5 1)"#).unwrap()[0]).unwrap();
        assert_eq!(one[0].section, "1");
    }

    #[test]
    fn a_whole_message() {
        let raw = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nHello\r\n--x\r\nContent-Type: image/png; name=a.png\r\nContent-Transfer-Encoding: base64\r\n\r\naGk=\r\n--x--\r\n";
        let c = whole(raw).unwrap();
        assert_eq!((c.text.unwrap().trim(), c.attachments[0].name.as_str()), ("Hello", "a.png"));
        assert_eq!(c.attachments[0].data.as_deref(), Some(&b"hi"[..]));
    }
}
