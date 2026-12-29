//! The IMAP protocol itself: one connection, commands and answers.
//!
//! Reading is forgiving. An answer that makes no sense is counted and skipped, because one strange
//! message must never stop the others (SYNC-3).
use crate::{
    line::{Host, Lines, Security},
    provider::{Error, Result},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Nil,
    Atom(String),
    Text(Vec<u8>),
    List(Vec<Value>),
}
impl Value {
    pub fn text(&self) -> Option<String> {
        match self {
            Value::Atom(a) => Some(a.clone()),
            Value::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
            _ => None,
        }
    }
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Atom(a) => Some(a.as_bytes()),
            Value::Text(t) => Some(t),
            _ => None,
        }
    }
    pub fn number(&self) -> Option<u64> {
        if let Value::Atom(a) = self { a.parse().ok() } else { None }
    }
    pub fn list(&self) -> Option<&[Value]> {
        if let Value::List(l) = self { Some(l) } else { None }
    }
    pub fn is(&self, word: &str) -> bool {
        matches!(self, Value::Atom(a) if a.eq_ignore_ascii_case(word))
    }
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
    depth: usize,
}
impl Parser<'_> {
    fn values(&mut self, end: Option<u8>) -> Option<Vec<Value>> {
        let mut out = vec![];
        loop {
            match self.b.get(self.at) {
                Some(b' ' | b'\r' | b'\n') => self.at += 1,
                Some(c) if Some(*c) == end => {
                    self.at += 1;
                    return Some(out);
                }
                None => return end.is_none().then_some(out),
                Some(_) => out.push(self.value()?),
            }
        }
    }
    fn value(&mut self) -> Option<Value> {
        match self.b[self.at] {
            b'(' => {
                self.at += 1;
                self.depth += 1;
                let l = if self.depth > 100 { None } else { self.values(Some(b')')) };
                self.depth -= 1;
                l.map(Value::List)
            }
            b'"' => {
                let mut t = vec![];
                loop {
                    self.at += 1;
                    match *self.b.get(self.at)? {
                        b'"' => break,
                        b'\\' => {
                            self.at += 1;
                            t.push(*self.b.get(self.at)?);
                        }
                        c => t.push(c),
                    }
                }
                self.at += 1;
                Some(Value::Text(t))
            }
            b'{' | b'~' => {
                let n = literal(self.b, self.at)?;
                let start = self.b[self.at..].iter().position(|c| *c == b'\n')? + self.at + 1;
                self.at = start + n;
                Some(Value::Text(self.b.get(start..self.at)?.to_vec()))
            }
            b')' => None,
            _ => {
                let start = self.at;
                while let Some(c) = self.b.get(self.at) {
                    match c {
                        b' ' | b'(' | b')' | b'\r' | b'\n' | b'"' => break,
                        // As in BODY[HEADER.FIELDS (FROM TO)].
                        b'[' => self.at += self.b[self.at..].iter().position(|c| *c == b']')?,
                        _ => {}
                    }
                    self.at += 1;
                }
                if self.at == start {
                    return None;
                }
                let a = String::from_utf8_lossy(&self.b[start..self.at]).into_owned();
                Some(if a.eq_ignore_ascii_case("NIL") { Value::Nil } else { Value::Atom(a) })
            }
        }
    }
}
/// The length in `{123}` at this place.
fn literal(b: &[u8], at: usize) -> Option<usize> {
    let s = b[at..].strip_prefix(b"~").unwrap_or(&b[at..]).strip_prefix(b"{")?;
    let end = s.iter().position(|c| *c == b'}')?;
    std::str::from_utf8(&s[..end]).ok()?.trim_end_matches('+').parse().ok()
}
/// The length of the data that follows a line, if any does.
fn follows(line: &[u8]) -> Option<usize> {
    let l = line.strip_suffix(b"\n")?;
    let l = l.strip_suffix(b"\r").unwrap_or(l);
    if !l.ends_with(b"}") {
        return None;
    }
    literal(l, l.iter().rposition(|c| *c == b'{')?)
}
pub fn parse(b: &[u8]) -> Option<Vec<Value>> {
    Parser { b, at: 0, depth: 0 }.values(None)
}

/// The words in square brackets that say what an answer means, and the text for people.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub word: String,
    pub code: Vec<Value>,
    pub text: String,
}
impl Status {
    fn read(rest: &str) -> Self {
        let (word, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut s = Status { word: word.to_ascii_uppercase(), text: rest.trim().into(), ..Status::default() };
        if let Some((code, text)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            s.code = parse(code.as_bytes()).unwrap_or_default();
            s.text = text.trim().into();
        }
        s
    }
    /// What a refusal means for InWatch.
    pub fn error(&self) -> Error {
        let code = self.code.first().and_then(Value::text).unwrap_or_default().to_ascii_uppercase();
        let t = self.text.to_ascii_lowercase();
        let says = |l: &[&str]| l.iter().any(|x| t.contains(x));
        match code.as_str() {
            "UNAVAILABLE" | "INUSE" | "CONTACTADMIN" => Error::Server(503),
            "SERVERBUG" | "CORRUPTION" => Error::Server(500),
            "LIMIT" | "THROTTLED" => Error::RateLimited,
            "AUTHENTICATIONFAILED" | "EXPIRED" => Error::SignIn(self.words()),
            "AUTHORIZATIONFAILED" | "PRIVACYREQUIRED" => Error::Denied(self.words()),
            "NONEXISTENT" | "TRYCREATE" => Error::NotFound,
            "OVERQUOTA" | "NOPERM" | "CANNOT" | "READ-ONLY" | "TOOBIG" | "EXPUNGEISSUED" => Error::Refused(self.words()),
            _ if says(&["too many", "throttl", "rate limit", "try again later", "slow down"]) => Error::RateLimited,
            _ if says(&["unavailable", "temporar", "internal error"]) => Error::Server(503),
            _ => Error::Server(500),
        }
    }
    pub fn words(&self) -> String {
        if self.text.is_empty() { "no reason given".into() } else { self.text.clone() }
    }
}

/// Everything one command brought back, also when it ended badly.
#[derive(Debug)]
pub struct Outcome {
    pub data: Vec<Vec<Value>>,
    /// Response codes that came along, as in `* OK [UIDNEXT 5]`.
    pub codes: Vec<Vec<Value>>,
    /// Lines that made no sense.
    pub unreadable: usize,
    pub end: Result<Status>,
    /// The server knows the command but turned it down (NO), or does not know it at all (BAD).
    pub unknown: bool,
}
impl Outcome {
    pub fn ok(self) -> Result<Outcome> {
        match self.end {
            Err(e) => Err(e),
            Ok(_) => Ok(self),
        }
    }
    pub fn code(&self, word: &str) -> Option<&[Value]> {
        let done = self.end.iter().map(|s| &s.code);
        self.codes.iter().chain(done).find(|c| c.first().is_some_and(|x| x.is(word))).map(|c| &c[1..])
    }
    /// The answers that begin with this word, or have it after a number, as in `* 5 FETCH`.
    pub fn named<'a>(&'a self, word: &'a str) -> impl Iterator<Item = &'a [Value]> + 'a {
        self.data.iter().filter_map(move |d| match d.first() {
            Some(x) if x.is(word) => Some(&d[1..]),
            Some(x) if x.number().is_some() && d.get(1).is_some_and(|y| y.is(word)) => Some(&d[2..]),
            _ => None,
        })
    }
}

pub struct Conn {
    io: Lines,
    n: u32,
    caps: HashSet<String>,
    pub used: tokio::time::Instant,
    /// A command is under way. If its caller goes away, the answer would be taken for another one's.
    busy: bool,
    dead: bool,
    /// How commands ended that were done before the ones ahead of them.
    early: HashMap<u32, Status>,
}

pub fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace(['\r', '\n'], " "))
}

impl Conn {
    /// Connects and signs in.
    pub async fn open(h: &Host, password: &str, wait: Duration) -> Result<Self> {
        let io = Lines::connect(h, wait).await?;
        let mut c =
            Conn { io, n: 0, caps: HashSet::new(), used: tokio::time::Instant::now(), busy: false, dead: false, early: HashMap::new() };
        let mut hello = vec![];
        c.io.line(&mut hello).await?;
        let hello = String::from_utf8_lossy(&hello).trim_end().to_string();
        let s = Status::read(hello.strip_prefix("* ").ok_or_else(|| Error::BadAnswer("this is not an IMAP server".into()))?);
        match s.word.as_str() {
            "OK" => {}
            "BYE" => return Err(s.error()),
            _ => return Err(Error::BadAnswer("this is not an IMAP server".into())),
        }
        c.learn(&s.code);
        if h.security == Security::StartTls {
            c.run("STARTTLS").await.ok()?;
            c.io = c.io.protect(&h.name).await?;
            c.caps.clear(); // What was said in the open does not count.
        }
        if c.caps.is_empty() {
            c.ask_capabilities().await?;
        }
        c.sign_in(&h.user, password).await?;
        Ok(c)
    }
    async fn sign_in(&mut self, user: &str, password: &str) -> Result<()> {
        self.caps.retain(|c| !c.is_empty());
        let before = std::mem::take(&mut self.caps);
        let o = if before.contains("AUTH=PLAIN") {
            let secret = STANDARD.encode(format!("\0{user}\0{password}"));
            if before.contains("SASL-IR") {
                self.run(&format!("AUTHENTICATE PLAIN {secret}")).await
            } else {
                self.run_with("AUTHENTICATE PLAIN", Some(format!("{secret}\r\n").as_bytes()), |_| {}).await
            }
        } else if before.contains("LOGINDISABLED") {
            return Err(Error::Denied("the server does not accept passwords".into()));
        } else {
            self.run(&format!("LOGIN {} {}", quoted(user), quoted(password))).await
        };
        if let Err(e) = o.end {
            return Err(match e {
                Error::Server(500) | Error::NotFound | Error::Refused(_) => {
                    Error::SignIn("the user name or password was not accepted".into())
                }
                e => e,
            });
        }
        // Many servers offer more once someone has signed in, and some do not say so by themselves.
        if self.caps.is_empty() {
            self.ask_capabilities().await?;
        }
        if self.can("QRESYNC") && self.can("ENABLE") && self.run("ENABLE QRESYNC").await.ok().is_err() {
            self.caps.remove("QRESYNC");
        }
        Ok(())
    }
    async fn ask_capabilities(&mut self) -> Result<()> {
        self.run("CAPABILITY").await.ok().map(drop)
    }
    fn learn(&mut self, v: &[Value]) {
        if v.first().is_some_and(|x| x.is("CAPABILITY")) {
            self.caps = v[1..].iter().filter_map(Value::text).map(|c| c.to_ascii_uppercase()).collect();
        }
    }
    /// Whether another command can follow.
    pub fn usable(&self) -> bool {
        !self.busy && !self.dead
    }
    pub fn can(&self, what: &str) -> bool {
        self.caps.contains(what)
    }

    pub async fn run(&mut self, command: &str) -> Outcome {
        self.run_with(command, None, |_| {}).await
    }
    /// Sends several commands at once and waits for all of them. A server may work on them side by side and
    /// answer the second before it says that the first is done, as Dovecot does. So nobody can tell which
    /// answer belongs to which command, and they come together. The other list says how each command ended.
    pub async fn run_all(&mut self, commands: &[String]) -> (Outcome, Vec<Result<Status>>) {
        let mut all = failed(Error::NoAnswer);
        let mut ends = vec![];
        self.busy = true;
        for part in commands.chunks(50) {
            let mut text = String::new();
            for c in part {
                self.n += 1;
                text += &format!("i{} {c}\r\n", self.n);
            }
            let first = self.n + 1 - part.len() as u32;
            let sent = self.io.write(text.as_bytes()).await;
            for i in 0..part.len() as u32 {
                let o = match (&sent, self.dead) {
                    (Ok(()), false) => self.answer(first + i, None, |_| {}).await,
                    _ => failed(Error::NoAnswer),
                };
                all.data.extend(o.data);
                all.codes.extend(o.codes);
                all.unreadable += o.unreadable;
                ends.push(o.end);
            }
            self.dead |= sent.is_err();
        }
        self.busy = false;
        (all, ends)
    }
    /// Sends a command. `more` goes out once the server asks for it. `each` sees every answer to it
    /// first and may take its contents, which keeps long lists out of memory.
    pub async fn run_with(&mut self, command: &str, more: Option<&[u8]>, each: impl FnMut(&mut Vec<Value>)) -> Outcome {
        self.n += 1;
        self.busy = true;
        if let Err(e) = self.io.write(format!("i{} {command}\r\n", self.n).as_bytes()).await {
            self.dead = true;
            return failed(e);
        }
        let o = self.answer(self.n, more, each).await;
        self.busy = false;
        o
    }
    async fn answer(&mut self, n: u32, mut more: Option<&[u8]>, mut each: impl FnMut(&mut Vec<Value>)) -> Outcome {
        let mut o = Outcome { data: vec![], codes: vec![], unreadable: 0, end: Err(Error::NoAnswer), unknown: false };
        let tag = format!("i{n}");
        self.used = tokio::time::Instant::now();
        if let Some(s) = self.early.remove(&n) {
            o.end = if s.word == "OK" { Ok(s) } else { Err(s.error()) };
            return o;
        }
        loop {
            let mut b = vec![];
            let read = async {
                self.io.line(&mut b).await?;
                while let Some(n) = follows(&b) {
                    self.io.exactly(n, &mut b).await?;
                    self.io.line(&mut b).await?;
                }
                Ok(())
            };
            if let Err(e) = read.await {
                self.dead = true;
                o.end = Err(e);
                return o;
            }
            if b.starts_with(b"+") {
                match more.take() {
                    Some(m) => {
                        if let Err(e) = self.io.write(m).await {
                            self.dead = true;
                            o.end = Err(e);
                            return o;
                        }
                    }
                    // The server wants to go on with something that makes no sense here.
                    None => drop(self.io.write(b"*\r\n").await),
                }
                continue;
            }
            if let Some(rest) = b.strip_prefix(b"* ") {
                let word = rest.split(|c| c.is_ascii_whitespace()).next().unwrap_or(b"").to_ascii_uppercase();
                if [&b"OK"[..], b"NO", b"BAD", b"BYE", b"PREAUTH"].contains(&&word[..]) {
                    let s = Status::read(String::from_utf8_lossy(rest).trim_end());
                    if s.word == "BYE" {
                        self.dead = true;
                        // Said in answer to this command, or before it arrived.
                        o.end = Err(match s.error() {
                            e @ (Error::RateLimited | Error::SignIn(_) | Error::Denied(_)) => e,
                            _ => Error::NoAnswer,
                        });
                        return o;
                    }
                    self.learn(&s.code);
                    o.codes.push(s.code);
                    continue;
                }
                match parse(rest) {
                    Some(mut v) => {
                        self.learn(&v);
                        each(&mut v);
                        if !v.is_empty() {
                            o.data.push(v);
                        }
                    }
                    None => o.unreadable += 1,
                }
                continue;
            }
            let text = String::from_utf8_lossy(&b);
            match text.trim_end().split_once(' ') {
                Some((t, rest)) if t == tag => {
                    let s = Status::read(rest);
                    self.learn(&s.code);
                    o.unknown = s.word == "BAD";
                    o.end = if s.word == "OK" { Ok(s) } else { Err(s.error()) };
                    return o;
                }
                // Later commands may be done first.
                Some((t, rest)) if t.strip_prefix('i').and_then(|t| t.parse().ok()).is_some_and(|t: u32| t > n && t <= self.n) => {
                    let t = t.trim_start_matches('i').parse().expect("it is a number");
                    self.early.insert(t, Status::read(rest));
                }
                _ => o.unreadable += 1,
            }
        }
    }
}
fn failed(e: Error) -> Outcome {
    Outcome { data: vec![], codes: vec![], unreadable: 0, end: Err(e), unknown: false }
}

// ---- Folder names ----

/// Folder names travel in a form of their own, where `&` begins a piece of base64 with UTF-16.
pub fn decode_name(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('&') {
        out += before;
        let Some((coded, r)) = after.split_once('-') else { return s.into() };
        if coded.is_empty() {
            out.push('&');
        } else {
            let b = coded.replace(',', "/");
            let Ok(b) = base64::engine::general_purpose::STANDARD_NO_PAD.decode(b) else { return s.into() };
            let units: Vec<u16> = b.as_chunks().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
            out += &String::from_utf16_lossy(&units);
        }
        rest = r;
    }
    out + rest
}
// ---- Lists of numbers ----

/// Message numbers as sorted ranges, written `1:5,9`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Uids(pub Vec<(u32, u32)>);
impl Uids {
    pub fn parse(s: &str) -> Option<Self> {
        let mut v = vec![];
        for p in s.split(',').filter(|p| !p.is_empty()) {
            let (a, b) = p.split_once(':').unwrap_or((p, p));
            let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
            v.push((a.min(b), a.max(b)));
        }
        v.sort_unstable();
        Some(Self::joined(v))
    }
    pub fn from_list(mut l: Vec<u32>) -> Self {
        l.sort_unstable();
        Self::joined(l.into_iter().map(|u| (u, u)).collect())
    }
    fn joined(v: Vec<(u32, u32)>) -> Self {
        let mut out: Vec<(u32, u32)> = vec![];
        for (a, b) in v {
            match out.last_mut() {
                Some(l) if a <= l.1.saturating_add(1) => l.1 = l.1.max(b),
                _ => out.push((a, b)),
            }
        }
        Uids(out)
    }
    pub fn len(&self) -> u64 {
        self.0.iter().map(|(a, b)| u64::from(b - a) + 1).sum()
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = u32> + '_ {
        self.0.iter().flat_map(|(a, b)| *a..=*b)
    }
    /// Those that are not in `other`.
    pub fn without(&self, other: &Uids) -> Uids {
        let (mut out, mut n) = (vec![], 0);
        for &(mut a, b) in &self.0 {
            while n < other.0.len() && other.0[n].1 < a {
                n += 1;
            }
            let mut k = n;
            while a <= b {
                match other.0.get(k) {
                    Some(&(x, y)) if x <= b => {
                        if x > a {
                            out.push((a, x - 1));
                        }
                        k += 1;
                        match y.checked_add(1) {
                            Some(next) => a = a.max(next),
                            None => break,
                        }
                    }
                    _ => {
                        out.push((a, b));
                        break;
                    }
                }
            }
        }
        Uids(out)
    }
    /// Takes up to `n` from the high end.
    pub fn take_newest(&mut self, mut n: u32) -> Uids {
        let mut out = vec![];
        while n > 0 {
            let Some((a, b)) = self.0.pop() else { break };
            let len = b - a + 1;
            if len > n {
                self.0.push((a, b - n));
                out.push((b - n + 1, b));
                break;
            }
            out.push((a, b));
            n -= len;
        }
        out.reverse();
        Uids(out)
    }
}
impl std::fmt::Display for Uids {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (n, (a, b)) in self.0.iter().enumerate() {
            if n > 0 {
                f.write_str(",")?;
            }
            if a == b { write!(f, "{a}")? } else { write!(f, "{a}:{b}")? }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_with_all_their_oddities() {
        let v =
            parse(b"5 FETCH (UID 7 FLAGS (\\Seen $x) BODY[HEADER.FIELDS (FROM TO)] {6}\r\nab\r\n) X \"q\\\"\\\\\" NIL ENV (() ()))\r\n")
                .unwrap();
        let l = v[2].list().unwrap();
        assert_eq!((l[1].number(), l[3].list().unwrap().len()), (Some(7), 2));
        assert_eq!(l[4], Value::Atom("BODY[HEADER.FIELDS (FROM TO)]".into()));
        assert_eq!(l[5], Value::Text(b"ab\r\n) ".to_vec()));
        assert_eq!((l[7].text().unwrap().as_str(), &l[8]), ("q\"\\", &Value::Nil));
        for bad in [&b"5 FETCH (UID"[..], b"a )", b"{9}\r\nab", b"\"abc", &[b'('; 5000]] {
            assert_eq!(parse(bad), None);
        }
        assert_eq!(follows(b"* 1 FETCH (BODY[] {12}\r\n"), Some(12));
        assert_eq!(follows(b"* OK {no}\r\n"), None);
        let s = Status::read("NO [AUTHENTICATIONFAILED] Wrong");
        assert!(matches!(s.error(), Error::SignIn(e) if e == "Wrong"));
    }

    #[test]
    fn folder_names_in_any_script() {
        for (plain, coded) in
            [("Entw\u{fc}rfe", "Entw&APw-rfe"), ("A & B", "A &- B"), ("\u{53f0}\u{5317}", "&U,BTFw-"), ("\u{1f600}x", "&2D3eAA-x")]
        {
            assert_eq!(decode_name(coded), plain);
        }
        assert_eq!(decode_name("broken &x"), "broken &x");
    }

    #[test]
    fn number_ranges() {
        let u = |s: &str| Uids::parse(s).unwrap();
        assert_eq!(u("9,1:3,4,7:6").to_string(), "1:4,6:7,9");
        assert_eq!(u("1:10,20:30").without(&u("3:4,10:22,30")).to_string(), "1:2,5:9,23:29");
        assert_eq!(u("1:4294967295").without(&u("5:4294967295")).to_string(), "1:4");
        assert_eq!(u("1:3,9").len(), 4);
        let mut x = u("1:5,8:9");
        assert_eq!((x.take_newest(4).to_string(), x.to_string()), ("4:5,8:9".into(), "1:3".into()));
        assert_eq!(Uids::from_list(vec![5, 1, 2]).to_string(), "1:2,5");
    }
}
