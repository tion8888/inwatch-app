//! Writing messages: drafts, replies, and the finished form that goes to the server.
use crate::provider::Identity;
use mail_builder::{
    MessageBuilder,
    headers::{address::Address as Out, date::Date},
};
use serde::{Deserialize, Serialize};

/// Gmail accepts messages up to this size, attachments and their encoding included.
pub const LARGEST: usize = 35 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: String,
    pub address: String,
}
impl Address {
    pub fn new(name: &str, address: &str) -> Self {
        Address { name: name.into(), address: address.into() }
    }
    fn is(&self, other: &str) -> bool {
        self.address.eq_ignore_ascii_case(other)
    }
    fn check(&self) -> Result<(), String> {
        let a = &self.address;
        let ok = a.rsplit_once('@').is_some_and(|(l, d)| !l.is_empty() && !d.is_empty() && !d.starts_with('.') && !d.ends_with('.'))
            && !a.chars().any(|c| c.is_whitespace() || c.is_control() || "<>,;:\\\"()[]".contains(c))
            && a.matches('@').count() == 1;
        if ok { Ok(()) } else { Err(format!("\"{a}\" is not a complete email address")) }
    }
    fn out(&self) -> Out<'_> {
        Out::new_address((!self.name.is_empty()).then(|| one_line(&self.name)), self.address.as_str())
    }
}

/// A message being written. Attachments are stored next to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    /// The message this one answers, and the ones before it, without angle brackets.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// The conversation it belongs to on the server.
    pub thread: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub mime: String,
    /// Set for a picture shown inside the HTML.
    pub content_id: Option<String>,
    pub data: Vec<u8>,
}

/// Header values must never contain a line break, or their text could add headers of its own.
pub(crate) fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().into()
}

/// A permanent ID that says nothing about this computer.
pub fn new_message_id(from: &str) -> String {
    let mut r = [0u8; 16];
    getrandom::fill(&mut r).expect("the system supplies random numbers");
    let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}@{}", from.rsplit_once('@').map_or("localhost", |(_, d)| d))
}

/// The header that carries InWatch's own permanent ID.
pub const MARK: &str = "X-InWatch-ID";

impl Draft {
    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    /// Builds the exact bytes to send, or says what the person has to correct first.
    pub fn build(&self, files: &[File], message_id: &str, date_ms: i64) -> Result<Vec<u8>, String> {
        if self.recipients().next().is_none() {
            return Err("Add at least one recipient".into());
        }
        std::iter::once(&self.from).chain(self.recipients()).try_for_each(Address::check)?;
        let raw = self.write(files, message_id, date_ms)?;
        if raw.len() > LARGEST {
            return Err(format!("This message is {} MB. The most that can be sent is {} MB", raw.len() >> 20, LARGEST >> 20));
        }
        Ok(raw)
    }
    /// The same for a message that is not finished, such as one without recipients.
    pub(crate) fn write(&self, files: &[File], message_id: &str, date_ms: i64) -> Result<Vec<u8>, String> {
        let list = |l: &[Address]| Out::new_list(l.iter().map(|a| Out::from((a.name.clone(), a.address.clone()))).collect());
        let mut m = MessageBuilder::new().from(self.from.out()).message_id(message_id).date(Date::new(date_ms / 1000));
        // Gmail replaces the Message-ID but keeps this, so InWatch can recognize its own message.
        m = m.header(MARK, mail_builder::headers::raw::Raw::new(one_line(message_id)));
        m = m.subject(one_line(&self.subject));
        let clean = |l: &[Address]| l.iter().map(|a| Address { name: one_line(&a.name), ..a.clone() }).collect::<Vec<_>>();
        for (l, set) in [
            (&self.to, MessageBuilder::to as fn(_, Out<'static>) -> _),
            (&self.cc, MessageBuilder::cc as fn(_, Out<'static>) -> _),
            (&self.bcc, MessageBuilder::bcc as fn(_, Out<'static>) -> _),
        ] {
            if !l.is_empty() {
                m = set(m, list(&clean(l)));
            }
        }
        if let Some(r) = &self.in_reply_to {
            m = m.in_reply_to(one_line(r));
        }
        if !self.references.is_empty() {
            m = m.references(self.references.iter().map(|r| one_line(r)).collect::<Vec<_>>());
        }
        m = m.text_body(self.text.as_str());
        if let Some(h) = &self.html {
            m = m.html_body(h.as_str());
        }
        for f in files {
            let mime = if f.mime.contains('/') { one_line(&f.mime) } else { "application/octet-stream".into() };
            m = match &f.content_id {
                Some(c) => m.inline(mime, one_line(c), f.data.as_slice()),
                // An attached message must stay as it is, so it is not re-encoded as text.
                None => m.attachment(mime, one_line(&f.name), f.data.as_slice()),
            };
        }
        m.write_to_vec().map_err(|e| e.to_string())
    }
}

/// The parts of a received message that a reply needs.
#[derive(Debug, Clone, Default)]
pub struct Original {
    pub from: String,
    pub reply_to: String,
    /// Everyone in To and Cc.
    pub to: String,
    pub subject: String,
    pub message_id: String,
    pub references: String,
    pub thread: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Sender,
    All,
}

/// Reads a header such as To into separate addresses.
pub fn addresses(header: &str) -> Vec<Address> {
    let raw = format!("To: {}\r\n\r\n", one_line(header));
    let Some(m) = mail_parser::MessageParser::new().parse(raw.as_bytes()) else { return vec![] };
    let Some(l) = m.to() else { return vec![] };
    l.mailboxes().filter_map(|a| Some(Address::new(&crate::text::plain_name(a.name().unwrap_or("")), a.address()?))).collect()
}
fn ids(s: &str) -> Vec<String> {
    s.split(|c: char| c.is_whitespace() || c == ',').map(|i| i.trim_matches(['<', '>'])).filter(|i| !i.is_empty()).map(Into::into).collect()
}

/// Starts a reply. It comes from whichever of the person's addresses the message was sent to.
pub fn reply(o: &Original, how: Reply, mine: &[Identity]) -> Draft {
    let is_mine = |a: &Address| mine.iter().any(|i| a.is(&i.address));
    let received = addresses(&o.to);
    let sender = addresses(&o.from);
    let own_message = sender.iter().any(is_mine);
    let me = if own_message { sender.iter() } else { received.iter() }
        .find_map(|a| mine.iter().find(|i| a.is(&i.address)))
        .or_else(|| mine.iter().find(|i| i.default))
        .or(mine.first());
    let mut to = if o.reply_to.trim().is_empty() { sender } else { addresses(&o.reply_to) };
    let mut rest = received;
    if own_message {
        // Answering one's own message continues it, to the same people.
        to = std::mem::take(&mut rest);
        if how == Reply::Sender {
            to.truncate(1);
        }
    }
    let mut cc: Vec<Address> = vec![];
    if how == Reply::All {
        for a in rest {
            if !is_mine(&a) && !to.iter().chain(&cc).any(|x| x.is(&a.address)) {
                cc.push(a);
            }
        }
    }
    let subject = o.subject.trim();
    let answered = ids(&o.message_id).into_iter().next();
    let mut references = ids(&o.references);
    references.extend(answered.clone().filter(|a| !references.contains(a)));
    // Very long conversations keep the first message and the latest ones.
    if references.len() > 50 {
        references.drain(1..references.len() - 49);
    }
    Draft {
        from: me.map(|i| Address::new(&i.name, &i.address)).unwrap_or_default(),
        to,
        cc,
        subject: if subject.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("re:")) { subject.into() } else { format!("Re: {subject}") },
        in_reply_to: answered,
        references,
        thread: o.thread.clone(),
        ..Draft::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Address {
        Address::new("", s)
    }
    fn id(address: &str, default: bool) -> Identity {
        Identity { address: address.into(), default, ..Identity::default() }
    }

    #[test]
    fn a_built_message_reads_back_the_same() {
        let d = Draft {
            from: Address::new("Zoë \"Z\" O'Hara, Ltd", "me@example.com"),
            to: vec![Address::new("日本", "a@example.com"), a("b@example.com")],
            cc: vec![a("c@example.com")],
            bcc: vec![a("hidden@example.com")],
            subject: "Ünïcode and a very long subject ".repeat(6).trim().into(),
            text: "Line one\r\n.\r\nFrom here ünï\r\n".into(),
            html: Some("<p>ünï <img src=\"cid:pic\"></p>".into()),
            in_reply_to: Some("x@y".into()),
            references: vec!["w@y".into(), "x@y".into()],
            thread: None,
        };
        let all: Vec<u8> = (0..=255).cycle().take(5000).collect();
        let files = [
            File { name: "résumé \"1\".pdf".into(), mime: "application/pdf".into(), content_id: None, data: all.clone() },
            File { name: "p.png".into(), mime: "image/png".into(), content_id: Some("pic".into()), data: vec![1, 2, 3] },
            File { name: "mail.eml".into(), mime: "message/rfc822".into(), content_id: None, data: b"Subject: inner\r\n\r\nhi".to_vec() },
        ];
        let raw = d.build(&files, "id@example.com", 1_798_000_000_000).unwrap();
        assert!(raw.split(|b| *b == b'\n').all(|l| l.len() <= 999));
        let m = mail_parser::MessageParser::new().parse(&raw).unwrap();
        assert_eq!(m.subject(), Some(d.subject.as_str()));
        assert_eq!(m.message_id(), Some("id@example.com"));
        assert_eq!(m.from().unwrap().first().unwrap().name(), Some(d.from.name.as_str()));
        assert_eq!(m.to().unwrap().first().unwrap().name(), Some("日本"));
        assert_eq!(m.bcc().unwrap().first().unwrap().address(), Some("hidden@example.com"));
        assert_eq!(m.body_text(0).unwrap().replace("\r\n", "\n").trim_end(), d.text.replace("\r\n", "\n").trim_end());
        assert_eq!(m.body_html(0).unwrap().trim_end(), d.html.as_deref().unwrap());
        assert!(m.attachments().any(|p| *p.decoded() == *all));
        let s = String::from_utf8_lossy(&raw);
        assert!(s.contains("In-Reply-To: <x@y>") && s.contains("<w@y>"));
    }

    #[test]
    fn text_cannot_add_headers() {
        let evil = "x\r\nBcc: spy@example.com\r\n\r\nbody";
        let d = Draft {
            from: Address::new(evil, "me@example.com"),
            to: vec![Address::new(evil, "a@example.com")],
            subject: evil.into(),
            in_reply_to: Some(evil.into()),
            references: vec![evil.into()],
            ..Draft::default()
        };
        let f = File { name: evil.into(), mime: format!("a/b{evil}"), content_id: None, data: vec![] };
        let g = File { content_id: Some(evil.into()), ..f.clone() };
        let raw = d.build(&[f, g], "id@example.com", 0).unwrap();
        assert!(!String::from_utf8_lossy(&raw).lines().any(|l| l.to_ascii_lowercase().starts_with("bcc:")));
        for bad in ["", "a", "a@", "@b", "a b@c", "a@b\r\nBcc: c@d", "a@b,c@d", "a@b>", "a@@b", "a@.b"] {
            assert!(Draft { to: vec![a(bad)], ..d.clone() }.build(&[], "i@j", 0).is_err(), "{bad:?}");
        }
        assert!(Draft { to: vec![], ..d }.build(&[], "i@j", 0).unwrap_err().contains("recipient"));
    }

    #[test]
    fn too_large_is_said_before_sending() {
        let d = Draft { from: a("a@b"), to: vec![a("c@d")], ..Draft::default() };
        let f = File { data: vec![0; 27 << 20], ..File::default() };
        assert!(d.build(&[f], "i@j", 0).unwrap_err().contains("35 MB"));
    }

    #[test]
    fn replies_go_to_the_right_people_from_the_right_address() {
        let mine = [id("me@example.com", true), id("support@example.com", false)];
        let o = Original {
            from: "\"Doe, Jane\" <jane@x.org>".into(),
            to: "Support <SUPPORT@example.com>, Bob <bob@x.org>, me@example.com, jane@x.org".into(),
            subject: "RE: Hello".into(),
            message_id: "<3@x>".into(),
            references: "<1@x> <2@x>".into(),
            thread: Some("t".into()),
            ..Original::default()
        };
        let r = reply(&o, Reply::All, &mine);
        assert_eq!((r.from.address.as_str(), r.subject.as_str()), ("support@example.com", "RE: Hello"));
        assert_eq!(r.to, [Address::new("Doe, Jane", "jane@x.org")]);
        assert_eq!(r.cc, [Address::new("Bob", "bob@x.org")]);
        assert_eq!((r.in_reply_to.as_deref(), r.references.join(" ")), (Some("3@x"), "1@x 2@x 3@x".into()));
        assert_eq!(reply(&o, Reply::Sender, &mine).cc, []);
        // Reply-To wins, and the default address answers mail sent to a list.
        let l = Original { reply_to: "list@x.org".into(), to: "list@x.org".into(), subject: "é".into(), ..o.clone() };
        let r = reply(&l, Reply::All, &mine);
        assert_eq!((r.to, r.cc, r.from.address.as_str(), r.subject.as_str()), (vec![a("list@x.org")], vec![], "me@example.com", "Re: é"));
        // Following up on one's own message keeps its recipients.
        let own = Original { from: "me@example.com".into(), to: "bob@x.org, jane@x.org".into(), ..o };
        let r = reply(&own, Reply::All, &mine);
        assert_eq!((r.to, r.from.address.as_str()), (vec![a("bob@x.org"), a("jane@x.org")], "me@example.com"));
    }
}
