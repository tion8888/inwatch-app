//! Readable, invented mail for looking at the app. Every name and address is made up.
use crate::{Sent, id_of, mix};
use base64::{Engine, engine::general_purpose::URL_SAFE as B64};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

pub const FOLDERS: [(&str, &str); 4] =
    [("Label_1", "Contracts"), ("Label_2", "Partners"), ("Label_3", "Travel"), ("Label_4", "Travel/2027")];

/// Sender, address, subject, first message, answer, category ("" is Primary), attachment.
type Topic = (&'static str, &'static str, &'static str, &'static str, &'static str, &'static str, &'static str);
const TOPICS: [Topic; 16] = [
    (
        "Priya Raman",
        "priya@tallgrass.example",
        "Onboarding checklist for the new site",
        "Could you send over the checklist before our Friday visit?",
        "Thanks, this is what we needed. Two items are still open on our side, the door codes and the network contact. I should have both by Thursday afternoon.\n\nCould you confirm that item 7 can wait until after the visit?",
        "",
        "onboarding-checklist.pdf",
    ),
    (
        "Marcus Oyelaran",
        "marcus@fernway.example",
        "Partner intro",
        "A first call to introduce both teams and agree on who owns what. No preparation needed.",
        "Works for me. I will send the agenda the day before.",
        "",
        "",
    ),
    (
        "Elena Novak",
        "elena@novak.example",
        "Saturday",
        "We could take the early train and be there by eleven. If it rains, the museum is next to the station.",
        "Shall I book the tickets?",
        "",
        "",
    ),
    (
        "Dana Whitlock",
        "dana@whitlocklegal.example",
        "Contract renewal, final draft",
        "The final draft is attached with the two changes from our call: the notice period is now 60 days, and section 9 names both offices.\n\nIf you are happy with it, please sign by Friday.",
        "One small correction on page 4, then we are done.",
        "",
        "renewal-final-draft.pdf",
    ),
    (
        "Field & Thread",
        "news@fieldthread.example",
        "Winter coats are back in stock",
        "All sizes, while they last.",
        "Last days: free delivery on every coat.",
        "CATEGORY_PROMOTIONS",
        "",
    ),
    (
        "Tomas Lindqvist",
        "tomas@harborlabs.example",
        "Notes from the design review",
        "We agreed on the smaller enclosure. Open questions are the hinge supplier and whether the second prototype needs a new mould.",
        "I will bring both to the quarterly review.",
        "",
        "",
    ),
    (
        "Parcel desk",
        "track@parceldesk.example",
        "Your parcel arrives today",
        "Expected between 2:00 and 4:00 PM.",
        "Your parcel was left with a neighbour at number 12.",
        "CATEGORY_UPDATES",
        "",
    ),
    (
        "Lakeside Dental",
        "desk@lakesidedental.example",
        "Your next check-up",
        "It has been six months since your last visit. Reply to this message or call us to choose a time.",
        "We have an opening on Tuesday at 9:15.",
        "",
        "",
    ),
    (
        "Jun Takahashi",
        "jun@orchardco.example",
        "Sign-in link is not arriving",
        "I have asked for the link three times since this morning and nothing arrives. I checked the spam folder too.\n\nCould you look into it?",
        "It works now. Thank you for the quick help!",
        "",
        "",
    ),
    (
        "Industry digest",
        "hello@industrydigest.example",
        "This week in manufacturing",
        "Five stories worth your time.",
        "The most read story of the month.",
        "CATEGORY_UPDATES",
        "",
    ),
    (
        "Ruth Abara",
        "ruth@harborlabs.example",
        "Quarterly review agenda",
        "Agenda for tomorrow. Please add anything missing by the end of the day.\n\n1. Prototype status\n2. Hiring\n3. Budget",
        "Added: 4. Supplier visit in March.",
        "",
        "agenda.docx",
    ),
    (
        "Neighbourhood list",
        "list@eastside.example",
        "Lost cat near the park",
        "Grey, answers to Biscuit. Please check your sheds.",
        "Biscuit is home again!",
        "CATEGORY_FORUMS",
        "",
    ),
    (
        "Ines Carvalho",
        "ines@carvalho.example",
        "Photos from the workshop",
        "Here are the best ones. The group picture came out well.",
        "The rest are in the shared folder.",
        "",
        "workshop.zip",
    ),
    (
        "Openhouse",
        "friends@openhouse.example",
        "Leo commented on your photo",
        "\"Great light! Where is this?\"",
        "Leo and 3 others liked your photo.",
        "CATEGORY_SOCIAL",
        "",
    ),
    (
        "Samir Haddad",
        "samir@haddad.example",
        "Budget, please comment",
        "This is the version before it goes to finance. The travel line is the one I am least sure about.",
        "Finance approved it with one change.",
        "",
        "budget-2027.xlsx",
    ),
    (
        "Greta Olsen",
        "greta@fjordline.example",
        "Ferry times for the site visit",
        "The 7:40 gets you there with time for coffee. The return at 18:10 is usually full, so I would reserve it.",
        "Both are reserved. The confirmation is attached.",
        "",
        "ferry.pdf",
    ),
];

pub struct Demo {
    address: String,
    alias: String,
    first: u64,
    start: u64,
}

fn header(n: &str, v: impl Into<String>) -> Value {
    json!({"name": n, "value": v.into()})
}

impl Demo {
    pub fn new(address: &str, total: u64) -> Self {
        let domain = address.split('@').nth(1).unwrap_or("example.com");
        let start = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        Demo { address: address.into(), alias: format!("support@{domain}"), first: total, start }
    }
    fn own_seed(&self) -> u64 {
        self.address.bytes().fold(7, |h, b| mix(h ^ u64::from(b)))
    }
    fn topic(&self, i: u64) -> &'static Topic {
        &TOPICS[((i / 3).wrapping_add(self.own_seed()) % TOPICS.len() as u64) as usize]
    }
    /// Minutes between messages vary, and arrivals after the start get the time they arrive.
    fn date(&self, i: u64) -> u64 {
        if i >= self.first {
            return self.start + (i - self.first) * 1000;
        }
        let back = self.first - i;
        self.start - back * 47 * 60_000 - mix(i) % (40 * 60_000)
    }
    fn to(&self, i: u64) -> &str {
        if mix(i / 3).is_multiple_of(4) { &self.alias } else { &self.address }
    }
    pub fn identities(&self) -> Value {
        json!([
            {"sendAsEmail": self.address, "displayName": "Alex Rivera", "signature": "<b>Alex Rivera</b><br>Sent from home", "isPrimary": true, "isDefault": true},
            {"sendAsEmail": self.alias, "displayName": "Support", "signature": "Support team", "verificationStatus": "accepted"}
        ])
    }
    pub fn labels(&self, i: u64) -> BTreeSet<String> {
        let (h, t) = (mix(i ^ self.own_seed()), self.topic(i));
        let own = i % 3 == 1 && t.5.is_empty();
        let mut l = BTreeSet::new();
        if own {
            l.insert("SENT".to_string());
            return l;
        }
        l.insert(if h.is_multiple_of(97) { "SPAM" } else { "INBOX" }.to_string());
        l.insert(if t.5.is_empty() { "CATEGORY_PERSONAL" } else { t.5 }.to_string());
        if i + 14 > self.first && h.is_multiple_of(2) {
            l.insert("UNREAD".into());
        }
        if h.is_multiple_of(11) {
            l.insert("STARRED".into());
        }
        if (i / 3).is_multiple_of(5) {
            l.insert(FOLDERS[(i / 3 % 4) as usize].0.into());
        }
        l
    }
    pub fn message(&self, i: u64, full: bool, sent: Option<(&Sent, &str)>) -> Value {
        if let Some((s, thread)) = sent {
            return self.sent_message(i, full, s, thread);
        }
        let t = self.topic(i);
        let (name, address, subject, first, answer, category, file) = *t;
        let own = i % 3 == 1 && category.is_empty();
        let part = i % 3;
        let text = match (own, part) {
            (true, _) => "Thank you, I will look at it today and come back to you.".to_string(),
            (_, 0) => first.to_string(),
            _ => answer.to_string(),
        };
        let (from, to) = if own {
            (format!("Alex Rivera <{}>", self.to(i)), format!("{name} <{address}>"))
        } else {
            (format!("{name} <{address}>"), format!("Alex Rivera <{}>", self.to(i)))
        };
        let mut headers = vec![
            header("From", from),
            header("To", to),
            header("Subject", if part == 0 { subject.to_string() } else { format!("Re: {subject}") }),
            header("Message-ID", format!("<demo-{i}@{}>", address.split('@').nth(1).unwrap_or("x"))),
        ];
        if part > 0 {
            headers.push(header("References", format!("<demo-{}@x.example>", i - part)));
        }
        let mut v = json!({
            "threadId": id_of(i - part), "sizeEstimate": 4000, "internalDate": self.date(i).to_string(),
            "snippet": text.replace('\n', " ").replace('&', "&amp;"),
            "payload": {"partId": "", "mimeType": "multipart/mixed", "filename": "", "headers": headers}
        });
        if full {
            let hello = if own { format!("Hi {},", name.split(' ').next().unwrap_or(name)) } else { "Hi Alex,".into() };
            let bye = if own { "Alex" } else { name.split(' ').next().unwrap_or(name) };
            let html = if category.is_empty() {
                let p: String = text.split("\n\n").map(|p| format!("<p>{}</p>", p.replace('\n', "<br>"))).collect();
                format!("<div>{hello}</div>{p}<div>{bye}</div>")
            } else {
                newsletter(name, subject, &text)
            };
            let text = format!("{hello}\n\n{text}\n\n{bye}");
            // One conversation in eight is plain text only.
            let mut inner = vec![leaf("0.0", "text/plain", &text)];
            if !mix(i / 3).is_multiple_of(8) || !category.is_empty() {
                inner.push(leaf("0.1", "text/html", &html));
            }
            let mut parts =
                vec![json!({"partId": "0", "mimeType": "multipart/alternative", "filename": "", "body": {"size": 0}, "parts": inner})];
            if !file.is_empty() && part != 1 {
                parts.push(json!({"partId": "1", "mimeType": "application/octet-stream", "filename": file,
                    "body": {"size": 150_000 + mix(i) % 100_000, "attachmentId": format!("att-{i}-0")}}));
            }
            v["payload"]["parts"] = json!(parts);
        }
        v
    }
    fn sent_message(&self, i: u64, full: bool, s: &Sent, thread: &str) -> Value {
        let m = mail_parser::MessageParser::new().parse(s.raw.as_bytes()).unwrap_or_default();
        let text = m.body_text(0).unwrap_or_default().into_owned();
        let headers: Vec<Value> = ["From", "To", "Cc", "Message-ID", "References", "X-InWatch-ID"]
            .iter()
            .map(|n| header(n, crate::header_of(&s.raw, n)))
            .chain([header("Subject", m.subject().unwrap_or(""))])
            .filter(|h| h["value"] != "")
            .collect();
        let mut v = json!({
            "threadId": thread, "sizeEstimate": s.raw.len(),
            "internalDate": (SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) - s.at.elapsed().as_millis() as u64).to_string(),
            "snippet": text.chars().take(150).collect::<String>().replace('\n', " "),
            "payload": {"partId": "", "mimeType": "multipart/mixed", "filename": "", "headers": headers}
        });
        if full {
            let mut inner = vec![leaf("0.0", "text/plain", &text)];
            inner.extend(m.body_html(0).map(|h| leaf("0.1", "text/html", &h)));
            let mut parts =
                vec![json!({"partId": "0", "mimeType": "multipart/alternative", "filename": "", "body": {"size": 0}, "parts": inner})];
            // Not `attachments()`, which leaves out pictures that are shown in the text.
            for (n, a) in
                m.root().parts().filter(|p| !p.is_multipart() && (p.content_id().is_some() || p.attachment_name().is_some())).enumerate()
            {
                let kind =
                    a.content_type().map_or("application/octet-stream".into(), |c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("")));
                let data = a.decoded();
                let mut headers = vec![];
                headers.extend(a.content_id().map(|c| header("Content-ID", format!("<{c}>"))));
                parts.push(json!({"partId": (n + 1).to_string(), "mimeType": kind, "filename": a.attachment_name().unwrap_or(""), "headers": headers,
                    "body": {"size": data.len(), "data": B64.encode(&data)}}));
            }
            v["payload"]["parts"] = json!(parts);
        }
        let _ = i;
        v
    }
}

fn leaf(id: &str, mime: &str, data: &str) -> Value {
    json!({"partId": id, "mimeType": mime, "filename": "", "headers": [header("Content-Type", format!("{mime}; charset=\"UTF-8\""))],
        "body": {"size": data.len(), "data": B64.encode(data)}})
}

/// The kind of HTML that shops send: as tall as the window, with tables, inline styles and a tracking picture.
fn newsletter(name: &str, title: &str, text: &str) -> String {
    format!(
        "<style>html,body{{height:100%!important;margin:0}}.b{{font-family:Georgia,serif}} a.go{{background:#b5532a;color:#fff;padding:12px 22px;text-decoration:none;border-radius:4px}}</style>\
         <table width=\"100%\" bgcolor=\"#f3ede4\" cellpadding=\"0\" cellspacing=\"0\"><tr><td align=\"center\" style=\"padding:28px 12px\">\
         <table width=\"560\" bgcolor=\"#ffffff\" cellpadding=\"0\" cellspacing=\"0\" class=\"b\"><tr><td style=\"padding:30px 36px;border-top:6px solid #b5532a\">\
         <div style=\"font-size:13px;color:#8a7c6b;letter-spacing:1px\">{name}</div><h1 style=\"font-size:28px;color:#2b2420;margin:10px 0 14px\">{title}</h1>\
         <img src=\"https://pictures.example/header.jpg\" width=\"488\" height=\"180\" alt=\"Picture\"><p style=\"font-size:16px;line-height:1.6;color:#4a403a\">{text}</p>\
         <p style=\"margin:26px 0\"><a class=\"go\" href=\"https://shop.example/offer\">Take a look</a></p>\
         <p style=\"font-size:12px;color:#8a7c6b\">You get this because you signed up. <a href=\"https://shop.example/stop\">Stop these messages</a> or read <a href=\"https://elsewhere.example/terms\">https://shop.example/terms</a></p>\
         </td></tr></table></td></tr></table><img src=\"https://track.example/open.gif\" width=\"1\" height=\"1\">"
    )
}
