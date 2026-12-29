//! Handing a message to a mail server for delivery.
//!
//! Everything up to the last line can be repeated safely. Only the single dot at the end makes the server
//! take the message, so [`Letter::hand_over`] says exactly on which side of that line a failure was.
use crate::{
    line::{Host, Lines, Security},
    provider::{Error, Result},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::Duration;

struct Answer {
    code: u16,
    text: String,
}
impl Answer {
    fn error(&self) -> Error {
        let t = self.text.to_ascii_lowercase();
        let slow = ["too many", "rate limit", "throttl", "slow down", "sending limit", "exceeded"].iter().any(|x| t.contains(x));
        match self.code {
            535 | 534 | 530 | 538 => Error::SignIn(self.text.clone()),
            421 | 450..=452 if slow => Error::RateLimited,
            400..=499 => Error::Server(503),
            _ => Error::Refused(self.text.clone()),
        }
    }
}

/// A connection to a mail server, signed in.
pub struct Smtp {
    io: Lines,
    offers: Vec<String>,
}

/// How the last step ended.
#[derive(Debug, PartialEq)]
pub enum Handed {
    Taken,
    /// The server said no, so nothing was sent.
    NotTaken(Error),
    /// It may or may not have been sent.
    Unknown,
}

/// Signs in once to see whether that works.
pub async fn check(h: &Host, password: &str, wait: Duration) -> Result<()> {
    let _ = Smtp::open(h, password, wait).await?.ask("QUIT").await;
    Ok(())
}

impl Smtp {
    pub async fn open(h: &Host, password: &str, wait: Duration) -> Result<Self> {
        let mut s = Smtp { io: Lines::connect(h, wait).await?, offers: vec![] };
        s.answer().await?.expect(220)?;
        s.hello().await?;
        if h.security == Security::StartTls {
            s.ask("STARTTLS").await?.expect(220)?;
            s.io = s.io.protect(&h.name).await?;
            s.hello().await?; // What was said in the open does not count.
        }
        let ways = s.offer("AUTH").unwrap_or_default();
        let a = if ways.split(' ').any(|w| w == "PLAIN") {
            s.ask(&format!("AUTH PLAIN {}", STANDARD.encode(format!("\0{}\0{password}", h.user)))).await?
        } else if ways.split(' ').any(|w| w == "LOGIN") {
            s.ask("AUTH LOGIN").await?.expect(334)?;
            s.ask(&STANDARD.encode(&h.user)).await?.expect(334)?;
            s.ask(&STANDARD.encode(password)).await?
        } else {
            return Err(Error::Denied("the server for sending does not accept passwords".into()));
        };
        match a.code {
            235 => Ok(s),
            500..=599 => Err(Error::SignIn(a.text)),
            _ => Err(a.error()),
        }
    }
    async fn hello(&mut self) -> Result<()> {
        // Says nothing about this computer.
        let a = self.ask("EHLO [127.0.0.1]").await?.expect(250)?;
        self.offers = a.text.lines().skip(1).map(|l| l.trim().to_ascii_uppercase()).collect();
        Ok(())
    }
    /// What the server says about one of its abilities.
    fn offer(&self, name: &str) -> Option<String> {
        self.offers.iter().find_map(|l| {
            let rest = l.strip_prefix(name)?;
            if rest.is_empty() { Some(String::new()) } else { rest.strip_prefix([' ', '=']).map(str::to_string) }
        })
    }
    async fn answer(&mut self) -> Result<Answer> {
        let mut text = String::new();
        loop {
            let mut b = vec![];
            self.io.line(&mut b).await?;
            let l = String::from_utf8_lossy(&b).trim_end().to_string();
            let code: u16 = l.get(..3).and_then(|c| c.parse().ok()).ok_or(Error::BadAnswer("this is not a mail server".into()))?;
            text += l.get(4..).unwrap_or("");
            if l.as_bytes().get(3) != Some(&b'-') {
                return Ok(Answer { code, text });
            }
            text += "\n";
            if text.len() > 100_000 {
                return Err(Error::BadAnswer("an answer without an end".into()));
            }
        }
    }
    async fn ask(&mut self, line: &str) -> Result<Answer> {
        self.io.write(format!("{line}\r\n").as_bytes()).await?;
        self.answer().await
    }

    /// Sends everything except the end. Nothing is delivered yet, whatever happens.
    pub async fn write(mut self, from: &str, to: &[String], raw: &[u8]) -> Result<Letter> {
        for a in to.iter().map(String::as_str).chain([from]) {
            if a.is_empty() || a.contains(['<', '>', '\r', '\n', ' ']) {
                return Err(Error::Refused(format!("{a} is not an address")));
            }
        }
        if let Some(most) = self.offer("SIZE").and_then(|s| s.trim().parse::<usize>().ok()).filter(|m| *m > 0)
            && raw.len() > most
        {
            let mb = |n: usize| n.div_ceil(1 << 20);
            return Err(Error::Refused(format!("it is {} MB and this mail service takes at most {} MB", mb(raw.len()), most >> 20)));
        }
        let mut how = String::new();
        if self.offer("SIZE").is_some() {
            how += &format!(" SIZE={}", raw.len());
        }
        if !raw.is_ascii() && self.offer("8BITMIME").is_some() {
            how += " BODY=8BITMIME";
        }
        if to.iter().any(|a| !a.is_ascii()) || !from.is_ascii() {
            if self.offer("SMTPUTF8").is_none() {
                return Err(Error::Refused("this mail service cannot send to addresses with such letters".into()));
            }
            how += " SMTPUTF8";
        }
        self.ask(&format!("MAIL FROM:<{from}>{how}")).await?.expect(250)?;
        for a in to {
            let r = self.ask(&format!("RCPT TO:<{a}>")).await?;
            if !(250..=251).contains(&r.code) {
                // All or nothing. A message that reaches only some people would need a second one.
                return Err(match r.error() {
                    Error::Refused(e) => Error::Refused(format!("{a}: {e}")),
                    e => e,
                });
            }
        }
        self.ask("DATA").await?.expect(354)?;
        let mut b = Vec::with_capacity(raw.len() + 1000);
        for l in raw.split_inclusive(|c| *c == b'\n') {
            if l.starts_with(b".") {
                b.push(b'.');
            }
            let end = l.ends_with(b"\n");
            let l = l.strip_suffix(b"\n").unwrap_or(l);
            // A lone line break inside could be taken for the end of the message by some servers.
            b.extend(l.strip_suffix(b"\r").unwrap_or(l).iter().filter(|c| **c != b'\r'));
            if end {
                b.extend(b"\r\n");
            }
        }
        if !b.ends_with(b"\r\n") {
            b.extend(b"\r\n");
        }
        self.io.write(&b).await?;
        Ok(Letter(self))
    }
}
impl Answer {
    fn expect(self, code: u16) -> Result<Self> {
        if self.code == code { Ok(self) } else { Err(self.error()) }
    }
}

/// A message that is complete except for its end.
pub struct Letter(Smtp);
impl Letter {
    pub async fn hand_over(mut self) -> Handed {
        // Once this is under way, nobody can know.
        if self.0.io.write(b".\r\n").await.is_err() {
            return Handed::Unknown;
        }
        match self.0.answer().await {
            Ok(a) if a.code / 100 == 2 => {
                let _ = self.0.io.write(b"QUIT\r\n").await;
                Handed::Taken
            }
            Ok(a) => Handed::NotTaken(a.error()),
            Err(_) => Handed::Unknown,
        }
    }
}
