//! Archive, delete, flag and move over IMAP.
use super::{message::field, wire::*, *};
use crate::provider::ChangeProvider;
use std::collections::BTreeMap;

/// Moves and marks messages. It never erases anything: deleting is a move to the trash.
pub struct ImapChanger {
    shared: Arc<Shared>,
    /// Moves whose answer was lost: where the message went, and its permanent ID.
    trail: Mutex<HashMap<String, (String, String)>>,
    /// Moves that worked while something later failed.
    known: Mutex<HashMap<String, String>>,
}

#[derive(Default)]
struct Edit {
    add: Vec<String>,
    remove: Vec<String>,
    folder: Option<String>,
}
impl Edit {
    fn new(add: &[String], remove: &[String]) -> Result<Self> {
        let mut e = Edit::default();
        for (l, on) in add.iter().map(|l| (l, true)).chain(remove.iter().map(|l| (l, false))) {
            let (flag, on) = match l.as_str() {
                UNREAD => ("\\Seen".to_string(), !on),
                STARRED => ("\\Flagged".into(), on),
                SENT | DRAFT if on => return Err(Error::Refused("messages cannot be moved there".into())),
                _ => match l.strip_prefix(CATEGORY) {
                    Some(k) if k.is_empty() || !k.bytes().all(|b| b.is_ascii_graphic() && !b"(){%*\"\\]".contains(&b)) => {
                        return Err(Error::Refused(format!("this mail service cannot use the label {k}")));
                    }
                    Some(k) => (k.into(), on),
                    None => {
                        // Leaving a folder without a destination means the archive.
                        if on {
                            e.folder = Some(l.clone());
                        } else if e.folder.is_none() {
                            e.folder = Some(ARCHIVE.into());
                        }
                        continue;
                    }
                },
            };
            if on { &mut e.add } else { &mut e.remove }.push(flag);
        }
        if let Some(l) = add.iter().find(|l| ![UNREAD, STARRED].contains(&l.as_str()) && !l.starts_with(CATEGORY)) {
            e.folder = Some(l.clone());
        }
        Ok(e)
    }
}

/// Numbers in the order they were written, because the two lists of a COPYUID belong together.
fn in_order(s: &str) -> Option<Vec<u32>> {
    let mut l = vec![];
    for p in s.split(',') {
        let (a, b) = p.split_once(':').unwrap_or((p, p));
        let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
        if a.abs_diff(b) > 1_000_000 {
            return None;
        }
        if a <= b { l.extend(a..=b) } else { l.extend((b..=a).rev()) }
    }
    Some(l)
}

impl ImapChanger {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        ImapChanger { shared, trail: Mutex::default(), known: Mutex::default() }
    }

    async fn apply(&self, ids: &[String], e: &Edit) -> Result<()> {
        let mut by_folder: BTreeMap<(String, u32), Vec<(u32, String)>> = BTreeMap::new();
        for id in ids {
            // A move that worked although a later step failed.
            let now = self.known.lock().get(id).cloned().unwrap_or_else(|| id.clone());
            let (u, v, k) = read_id(&now)?;
            by_folder.entry((k.into(), v)).or_default().push((u, id.clone()));
        }
        let s = &mut *self.shared.slot(Lane::Change).await?;
        for ((key, validity), mut l) in by_folder {
            let f = self.shared.folder(s, |f| f.key == key).await?.ok_or(Error::NotFound)?;
            self.shared.open(s, &f, true, true).await?;
            if s.selected.as_ref().is_none_or(|x| x.validity != validity) {
                return Err(Error::NotFound);
            }
            // Which of them are there, and how to recognize them later?
            let uids = Uids::from_list(l.iter().map(|x| x.0).collect());
            let o = s.conn.run(&format!("UID FETCH {uids} (UID FLAGS BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")).await.ok()?;
            let mut there: HashMap<u32, String> = HashMap::new();
            for x in o.named("FETCH").filter_map(|x| x.first()?.list()) {
                if let (Some(u), false) = (field(x, "UID").and_then(Value::number), Flags::read(field(x, "FLAGS")).deleted) {
                    let raw = super::message::body(x).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
                    let id = raw.split_once(':').map_or("", |r| r.1).split_whitespace().next().unwrap_or("").to_string();
                    there.insert(u as u32, id);
                }
            }
            let missing: Vec<String> = l.iter().filter(|x| !there.contains_key(&x.0)).map(|x| x.1.clone()).collect();
            if !missing.is_empty() {
                // Perhaps an earlier move worked and only its answer was lost.
                for id in &missing {
                    self.look_for(s, id).await?;
                }
                let found = missing.iter().all(|i| self.known.lock().contains_key(i));
                return Err(if found { Error::Server(AGAIN) } else { Error::NotFound });
            }
            self.mark(s, &uids, e).await?;
            let Some(target) = &e.folder else { continue };
            if f.label == *target {
                continue;
            }
            let to = self.destination(s, target).await?;
            l.sort_unstable();
            self.relocate(s, &l, &there, &to).await?;
        }
        Ok(())
    }
    async fn mark(&self, s: &mut Slot, uids: &Uids, e: &Edit) -> Result<()> {
        if let Some(x) = &s.selected
            && !x.new_keywords
            && let Some(k) = e.add.iter().find(|k| !k.starts_with('\\') && !x.keywords.contains(k))
        {
            return Err(Error::Refused(format!("this mail service cannot use the label {k}")));
        }
        for (sign, l) in [('+', &e.add), ('-', &e.remove)] {
            if !l.is_empty() {
                s.conn.run(&format!("UID STORE {uids} {sign}FLAGS.SILENT ({})", l.join(" "))).await.ok()?;
            }
        }
        Ok(())
    }
    async fn destination(&self, s: &mut Slot, label: &str) -> Result<Folder> {
        if let Some(f) = self.shared.folder(s, |f| f.label == label).await? {
            return Ok(f);
        }
        // Common for the archive, which many accounts begin without.
        let Some(name) = [(ARCHIVE, "Archive"), ("TRASH", "Trash"), ("SPAM", "Junk")].iter().find(|x| x.0 == label).map(|x| x.1) else {
            return Err(Error::Refused("that folder no longer exists".into()));
        };
        let o = s.conn.run(&format!("CREATE {name}")).await;
        self.shared.memory.lock().folders = None;
        match self.shared.folder(s, |f| f.label == label).await? {
            Some(f) => Ok(f),
            None => Err(o.end.err().unwrap_or(Error::Refused("that folder could not be created".into()))),
        }
    }

    /// Moves messages of the open folder. `l` holds their numbers and the IDs the store knows them by.
    async fn relocate(&self, s: &mut Slot, l: &[(u32, String)], ids: &HashMap<u32, String>, to: &Folder) -> Result<()> {
        let uids = Uids::from_list(l.iter().map(|x| x.0).collect());
        {
            let mut m = self.shared.memory.lock();
            m.moves.away.extend(l.iter().map(|x| x.1.clone()));
            self.trail.lock().extend(l.iter().map(|x| (x.1.clone(), (to.key.clone(), ids[&x.0].clone()))));
        }
        let name = quoted(&to.name);
        // iCloud moves messages without saying that it can. A server that cannot says so, and nothing happens.
        let mut o = s.conn.run(&format!("UID MOVE {uids} {name}")).await;
        if o.unknown {
            o = s.conn.run(&format!("UID COPY {uids} {name}")).await;
            if o.end.is_ok() {
                let mut r = s.conn.run(&format!("UID STORE {uids} +FLAGS.SILENT (\\Deleted)")).await;
                if r.end.is_ok() && s.conn.can("UIDPLUS") {
                    // Only these. A plain EXPUNGE would erase whatever else is marked.
                    r = s.conn.run(&format!("UID EXPUNGE {uids}")).await;
                }
                if let Err(e) = r.end {
                    o.end = Err(e);
                }
            }
        }
        // Moved or not, a message's old place is settled once the server has answered.
        let back = |lost: bool| {
            let mut m = self.shared.memory.lock();
            for x in l.iter().filter(|_| !lost) {
                m.moves.away.remove(&x.1);
                self.trail.lock().remove(&x.1);
            }
        };
        if let Err(e) = &o.end {
            back(*e == Error::NoAnswer);
            if *e == Error::NotFound {
                self.shared.memory.lock().folders = None; // The destination is gone.
                return Err(Error::Server(AGAIN));
            }
            return Err(e.clone());
        }
        let new: Option<(u32, HashMap<u32, u32>)> = o.code("COPYUID").and_then(|c| {
            let v = c.first()?.number()? as u32;
            let (a, b) = (in_order(&c.get(1)?.text()?)?, in_order(&c.get(2)?.text()?)?);
            (a.len() == b.len()).then(|| (v, a.into_iter().zip(b).collect()))
        });
        let mut found = HashMap::new();
        match new {
            Some((v, map)) => {
                for x in l {
                    if let Some(u) = map.get(&x.0) {
                        found.insert(x.1.clone(), make_id(*u, v, &to.key));
                    }
                }
            }
            // Without new numbers from the server, look for them. More simply arrive as new messages.
            None if l.len() <= 100 => {
                for x in l {
                    if let Some(id) = self.find_in(s, to, &ids[&x.0]).await? {
                        found.insert(x.1.clone(), id);
                    }
                }
            }
            None => {}
        }
        for x in l {
            self.moved(&x.1, found.remove(&x.1));
        }
        Ok(())
    }
    /// The move of `old` is over. Without a new ID, the old one is reported as gone.
    fn moved(&self, old: &str, new: Option<String>) {
        self.trail.lock().remove(old);
        let mut m = self.shared.memory.lock();
        match new {
            Some(n) => {
                // It stays among those on their way until the store knows the new ID. Otherwise sync could
                // report the old one as deleted just before that.
                m.moves.done.push((old.into(), n.clone()));
                self.known.lock().insert(old.into(), n);
            }
            None => {
                m.moves.away.remove(old);
                m.moves.gone.push(old.into());
            }
        }
    }
    async fn find_in(&self, s: &mut Slot, f: &Folder, message_id: &str) -> Result<Option<String>> {
        if message_id.is_empty() {
            return Ok(None);
        }
        self.shared.open(s, f, true, true).await?;
        let v = s.selected.as_ref().map_or(0, |x| x.validity);
        Ok(self.shared.find(s, message_id).await?.last().map(|u| make_id(*u, v, &f.key)))
    }
    /// Finds out what became of a move whose answer was lost.
    async fn look_for(&self, s: &mut Slot, id: &str) -> Result<()> {
        let Some((key, message_id)) = self.trail.lock().get(id).cloned() else { return Ok(()) };
        let new = match self.shared.folder(s, |f| f.key == key).await? {
            Some(f) => self.find_in(s, &f, &message_id).await?,
            None => None,
        };
        self.moved(id, new);
        Ok(())
    }
}
/// Not a server's answer: the change has to be tried again with what is known now.
const AGAIN: u16 = 1;

impl ChangeProvider for ImapChanger {
    const MOST: usize = 500;
    async fn change(&self, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
        let e = Edit::new(add, remove)?;
        for _ in 0..4 {
            match self.shared.note(self.apply(ids, &e).await) {
                Err(Error::Server(AGAIN)) => {}
                r => return r,
            }
        }
        Err(Error::NotFound)
    }
    fn moved<E>(&self, tell: impl FnOnce(&[(String, String)]) -> std::result::Result<(), E>) -> std::result::Result<(), E> {
        let l = std::mem::take(&mut self.shared.memory.lock().moves.done);
        if l.is_empty() {
            return Ok(());
        }
        if let Err(e) = tell(&l) {
            self.shared.memory.lock().moves.done.splice(0..0, l);
            return Err(e);
        }
        // From here on the store knows them by their new IDs only.
        self.known.lock().clear();
        let moves = &mut self.shared.memory.lock().moves;
        for (old, _) in l {
            moves.away.remove(&old);
            moves.gone.push(old);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_in_the_servers_terms() {
        let l = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let e = Edit::new(&l(&["TRASH", STARRED, "category:Work"]), &l(&["INBOX", UNREAD])).unwrap();
        assert_eq!((e.folder.as_deref(), e.add, e.remove), (Some("TRASH"), l(&["\\Flagged", "Work", "\\Seen"]), vec![]));
        let e = Edit::new(&l(&[UNREAD]), &l(&["INBOX"])).unwrap();
        assert_eq!((e.folder.as_deref(), e.remove), (Some(ARCHIVE), l(&["\\Seen"])));
        assert!(Edit::new(&l(&[SENT]), &[]).is_err() && Edit::new(&l(&["category:two words"]), &[]).is_err());
        assert_eq!(in_order("5:7,2,9:8"), Some(vec![5, 6, 7, 2, 9, 8]));
    }
}
