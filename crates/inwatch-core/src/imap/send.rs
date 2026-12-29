//! Sending without ever sending twice (SEND-1, SEND-2).
//!
//! The message waits in Drafts first. Just before the last step of handing it over, the draft is marked
//! as deleted. So a draft without the mark was certainly not sent, and one with the mark may have been.
//! In that case only the person can decide (SEND-3), because the protocol has no way to ask afterwards.
//! Once the server has taken the message, the draft moves to Sent.
use super::{message::field, wire::*, *};
use crate::{
    provider::{Identity, SendProvider},
    smtp::{Handed, Smtp},
};
use mail_parser::{HeaderName, MessageParser};

pub struct ImapSender {
    shared: Arc<Shared>,
    /// Messages that were just saved, so that they need not be downloaded to be sent.
    raw: Mutex<VecDeque<(String, Arc<Vec<u8>>)>>,
    /// Marked, although they were certainly not sent.
    unsent: Mutex<HashSet<String>>,
}

/// Header lines, each with the lines that continue it.
fn without_bcc(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let (mut head, mut skip) = (true, false);
    for l in raw.split_inclusive(|c| *c == b'\n') {
        if head {
            head = !l.iter().all(|c| b"\r\n".contains(c));
            if !l.starts_with(b" ") && !l.starts_with(b"\t") {
                skip = head && l.get(..4).is_some_and(|n| n.eq_ignore_ascii_case(b"bcc:"));
            }
            if skip {
                continue;
            }
        }
        out.extend_from_slice(l);
    }
    out
}
/// Who it is from and everyone it goes to.
pub(super) fn envelope(raw: &[u8]) -> Result<(String, Vec<String>)> {
    let m = MessageParser::new().parse_headers(raw).ok_or(Error::Refused("the message cannot be read".into()))?;
    let from = m.from().and_then(|f| f.first()?.address()).ok_or(Error::Refused("it has no sender".into()))?;
    let mut to: Vec<String> = vec![];
    let lists = m.headers().iter().filter(|h| matches!(h.name(), HeaderName::To | HeaderName::Cc | HeaderName::Bcc));
    for a in lists.filter_map(|h| h.value().as_address()).flat_map(|l| l.mailboxes()).filter_map(|a| a.address()) {
        if !to.iter().any(|t| t.eq_ignore_ascii_case(a)) {
            to.push(a.into());
        }
    }
    if to.is_empty() { Err(Error::Refused("it has no recipients".into())) } else { Ok((from.into(), to)) }
}

impl ImapSender {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        ImapSender { shared, raw: Mutex::default(), unsent: Mutex::default() }
    }
    async fn special(&self, s: &mut Slot, label: &str, name: &str) -> Result<Folder> {
        if let Some(f) = self.shared.folder(s, |f| f.label == label).await? {
            return Ok(f);
        }
        let o = s.conn.run(&format!("CREATE {name}")).await;
        self.shared.memory.lock().folders = None;
        let f = self.shared.folder(s, |f| f.label == label).await?;
        f.ok_or(o.end.err().unwrap_or(Error::Refused(format!("this account has no {name} folder"))))
    }
    async fn drafts(&self, s: &mut Slot) -> Result<Folder> {
        self.special(s, DRAFT, "Drafts").await
    }
    /// Opens Drafts and returns the number of a draft there.
    async fn at(&self, s: &mut Slot, draft: &str) -> Result<Option<u32>> {
        let (uid, v, _) = read_id(draft)?;
        let f = self.drafts(s).await?;
        self.shared.open(s, &f, true, true).await?;
        Ok(s.selected.as_ref().is_some_and(|x| x.validity == v).then_some(uid))
    }
    /// The marks of a message in the open folder, if it is there. `change` is made first.
    async fn marks(&self, s: &mut Slot, uid: u32, change: Option<&str>) -> Result<Option<Flags>> {
        if let Some(c) = change {
            s.conn.run(&format!("UID STORE {uid} {c}")).await.ok()?;
        }
        let o = s.conn.run(&format!("UID FETCH {uid} (UID FLAGS)")).await.ok()?;
        let mine = |l: &&[Value]| field(l, "UID").and_then(Value::number) == Some(uid.into());
        Ok(o.named("FETCH").filter_map(|l| l.first()?.list()).find(mine).map(|l| Flags::read(field(l, "FLAGS"))))
    }
    async fn append(&self, s: &mut Slot, f: &Folder, marks: &str, raw: &[u8], message_id: &str) -> Result<String> {
        let mut data = raw.to_vec();
        data.extend(b"\r\n");
        let o = s.conn.run_with(&format!("APPEND {} ({marks}) {{{}}}", quoted(&f.name), raw.len()), Some(&data), |_| {}).await.ok()?;
        let at = o.code("APPENDUID").and_then(|c| Some((c.first()?.number()? as u32, c.get(1)?.number()? as u32)));
        if let Some((v, uid)) = at {
            return Ok(make_id(uid, v, message_id));
        }
        self.shared.open(s, f, true, true).await?;
        let v = s.selected.as_ref().map_or(0, |x| x.validity);
        let uid = self.shared.find(s, message_id).await?.last().copied();
        uid.map(|u| make_id(u, v, message_id)).ok_or(Error::BadAnswer("the saved message cannot be found".into()))
    }
    async fn erase(&self, s: &mut Slot, uid: u32) -> Result<()> {
        s.conn.run(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)")).await.ok()?;
        if s.conn.can("UIDPLUS") {
            s.conn.run(&format!("UID EXPUNGE {uid}")).await.ok()?;
        }
        Ok(())
    }
    async fn slot(&self) -> Result<Held> {
        self.shared.slot(Lane::Send).await
    }
    async fn in_sent(&self, s: &mut Slot, message_id: &str) -> Result<Option<String>> {
        let Some(f) = self.shared.folder(s, |f| f.label == SENT).await? else { return Ok(None) };
        self.shared.open(s, &f, false, true).await?;
        let v = s.selected.as_ref().map_or(0, |x| x.validity);
        Ok(self.shared.find(s, message_id).await?.last().map(|u| make_id(*u, v, &f.key)))
    }
    fn cached(&self, draft: &str) -> Option<Arc<Vec<u8>>> {
        self.raw.lock().iter().find(|r| r.0 == draft).map(|r| r.1.clone())
    }

    async fn send(&self, draft: &str) -> Result<String> {
        let raw = match self.cached(draft) {
            Some(r) => r,
            None => {
                let s = &mut *self.slot().await?;
                let uid = self.at(s, draft).await?.ok_or(Error::NotFound)?;
                let o = s.conn.run(&format!("UID FETCH {uid} (UID BODY.PEEK[])")).await.ok()?;
                let raw = o.named("FETCH").filter_map(|l| super::message::body(l.first()?.list()?)).next().map(<[u8]>::to_vec);
                Arc::new(raw.ok_or(Error::NotFound)?)
            }
        };
        let (from, to) = envelope(&raw)?;
        let out = Smtp::open(&self.shared.settings.smtp, &self.shared.password, self.shared.wait).await?;
        let letter = out.write(&from, &to, &without_bcc(&raw)).await?;
        let s = &mut *self.slot().await?;
        let uid = self.at(s, draft).await?.ok_or(Error::NotFound)?;
        // Marked by an earlier attempt that may have worked, or removed by the person.
        if self.marks(s, uid, None).await?.is_none_or(|m| m.deleted) && !self.unsent.lock().contains(draft) {
            return Err(Error::NotFound);
        }
        self.unsent.lock().insert(draft.into());
        if self.marks(s, uid, Some("+FLAGS.SILENT (\\Deleted)")).await?.is_none() {
            self.unsent.lock().remove(draft);
            return Err(Error::NotFound);
        }
        self.unsent.lock().remove(draft);
        match letter.hand_over().await {
            Handed::Taken => Ok(draft.into()),
            Handed::Unknown => Err(Error::NoAnswer),
            Handed::NotTaken(e) => {
                self.unsent.lock().insert(draft.into());
                if self.marks(s, uid, Some("-FLAGS.SILENT (\\Deleted)")).await.is_ok() {
                    self.unsent.lock().remove(draft);
                }
                Err(e)
            }
        }
    }

    /// Puts a message that was certainly sent into Sent, unless the server did that itself.
    async fn file(&self, draft: &str) -> Result<()> {
        let (_, _, message_id) = read_id(draft)?;
        let s = &mut *self.slot().await?;
        let there = self.in_sent(s, message_id).await?.is_some();
        let uid = match self.at(s, draft).await? {
            Some(u) => self.marks(s, u, None).await?.map(|_| u),
            None => None,
        };
        match (there, uid) {
            (true, Some(u)) => self.erase(s, u).await?,
            (true, None) => {}
            (false, Some(u)) => {
                let f = self.special(s, SENT, "Sent").await?;
                s.conn.run(&format!("UID STORE {u} -FLAGS.SILENT (\\Deleted \\Draft)")).await.ok()?;
                s.conn.run(&format!("UID STORE {u} +FLAGS.SILENT (\\Seen)")).await.ok()?;
                let o = s.conn.run(&format!("UID MOVE {u} {}", quoted(&f.name))).await;
                if o.unknown {
                    s.conn.run(&format!("UID COPY {u} {}", quoted(&f.name))).await.ok()?;
                    self.erase(s, u).await?;
                } else {
                    o.ok()?;
                }
            }
            (false, None) => {
                // Someone emptied Drafts in between.
                if let Some(raw) = self.cached(draft) {
                    let f = self.special(s, SENT, "Sent").await?;
                    self.append(s, &f, "\\Seen", &raw, message_id).await?;
                }
            }
        }
        self.erase_all(s, message_id).await?;
        self.raw.lock().retain(|r| r.0 != draft);
        Ok(())
    }
    /// Removes what earlier attempts at the same message left in Drafts.
    async fn erase_all(&self, s: &mut Slot, message_id: &str) -> Result<()> {
        let f = self.drafts(s).await?;
        self.shared.open(s, &f, true, true).await?;
        for u in self.shared.search(s, message_id).await? {
            self.erase(s, u).await?;
        }
        Ok(())
    }
}

impl SendProvider for ImapSender {
    async fn identities(&self) -> Result<Vec<Identity>> {
        let me = &self.shared.settings;
        Smtp::open(&me.smtp, &self.shared.password, self.shared.wait).await?;
        let s = &mut *self.slot().await?;
        self.drafts(s).await?;
        let one = |a: &String| Identity { address: a.clone(), default: *a == me.address, ..Identity::default() };
        Ok([&me.address].into_iter().chain(me.aliases.iter().filter(|a| !a.eq_ignore_ascii_case(&me.address))).map(one).collect())
    }
    async fn save_draft(&self, raw: &[u8], _thread: Option<&str>) -> Result<String> {
        // Better now than after the message has been waiting.
        envelope(raw)?;
        let m = MessageParser::new().parse_headers(raw);
        let id = m.as_ref().and_then(|m| m.message_id()).ok_or(Error::Refused("it has no ID".into()))?;
        let s = &mut *self.slot().await?;
        let f = self.drafts(s).await?;
        let d = self.append(s, &f, "\\Draft \\Seen", raw, id).await?;
        let mut l = self.raw.lock();
        l.push_back((d.clone(), Arc::new(raw.to_vec())));
        while l.len() > 20 || (l.len() > 1 && l.iter().map(|r| r.1.len()).sum::<usize>() > 60 << 20) {
            l.pop_front();
        }
        Ok(d)
    }
    async fn send_draft(&self, draft: &str) -> Result<String> {
        self.send(draft).await
    }
    async fn draft_exists(&self, draft: &str) -> Result<bool> {
        let s = &mut *self.slot().await?;
        let Some(uid) = self.at(s, draft).await? else { return Ok(false) };
        // InWatch marked it but knows that nothing was sent.
        let again = self.unsent.lock().contains(draft);
        let m = self.marks(s, uid, again.then_some("-FLAGS.SILENT (\\Deleted)")).await?;
        self.unsent.lock().remove(draft);
        Ok(m.is_some_and(|m| !m.deleted))
    }
    async fn delete_draft(&self, draft: &str) -> Result<()> {
        let s = &mut *self.slot().await?;
        let uid = self.at(s, draft).await?.ok_or(Error::NotFound)?;
        let m = self.marks(s, uid, None).await?.ok_or(Error::NotFound)?;
        self.erase(s, uid).await?;
        self.erase_all(s, read_id(draft)?.2).await?;
        // It was marked before, so it may have been sent.
        if m.deleted { Err(Error::NotFound) } else { Ok(()) }
    }
    async fn find_drafts(&self, message_id: &str) -> Result<Vec<String>> {
        let s = &mut *self.slot().await?;
        let f = self.drafts(s).await?;
        self.shared.open(s, &f, true, true).await?;
        let v = s.selected.as_ref().map_or(0, |x| x.validity);
        let mut l = vec![];
        for u in self.shared.find(s, message_id).await? {
            if self.marks(s, u, None).await?.is_some_and(|m| !m.deleted) {
                l.push(make_id(u, v, message_id));
            }
        }
        Ok(l)
    }
    async fn clear_drafts(&self, message_id: &str) -> Result<()> {
        let s = &mut *self.slot().await?;
        self.erase_all(s, message_id).await
    }
    async fn find_sent(&self, message_id: &str, _draft: Option<&str>) -> Result<Option<String>> {
        let s = &mut *self.slot().await?;
        let found = self.in_sent(s, message_id).await?;
        // The ID of the draft leads back to the message as well as this one does.
        Ok(found.map(|i| read_id(&i).map_or(i.clone(), |(u, v, _)| make_id(u, v, message_id))))
    }
    async fn is_sent(&self, id: &str) -> Result<bool> {
        self.file(id).await.map(|()| true)
    }
    async fn file_sent(&self, draft: &str) -> Result<()> {
        self.file(draft).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_recipients_stay_hidden() {
        let raw = b"From: Me <me@x.org>\r\nBcc: a@x.org,\r\n b@x.org\r\nTo: \"C, D\" <c@x.org>, A@x.org\r\nbcc: d@x.org\r\n\r\nBcc: this is text\r\n";
        let (from, to) = envelope(raw).unwrap();
        assert_eq!((from.as_str(), to.len()), ("me@x.org", 4));
        let out = String::from_utf8(without_bcc(raw)).unwrap();
        assert_eq!(out, "From: Me <me@x.org>\r\nTo: \"C, D\" <c@x.org>, A@x.org\r\n\r\nBcc: this is text\r\n");
        assert!(envelope(b"From: me@x.org\r\n\r\n").is_err());
    }
}
