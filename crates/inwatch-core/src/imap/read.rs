//! Checking for changes, listing and downloading.
use super::{message::*, wire::*, *};
use crate::provider::{Change, Changes, Content, MailProvider, Page, Position};
use crate::{microsoft::FOCUSED, search::Search, text::pieces};
use std::{collections::BTreeMap, future::Future};

/// Changes in one answer to the sync engine, and messages in one page of a list.
const BATCH: u32 = 2000;
const CHUNK: u32 = 5000;
/// Headers fetched with one request.
const TOGETHER: usize = 200;
/// Without a list of changes, the marks of this many of the newest messages are looked at each time.
const NEWEST: u32 = 500;
/// Results that nobody asked for yet are kept this long.
const KEEP: Duration = Duration::from_secs(300);

/// Where every folder stood. This is what a saved position holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Places(BTreeMap<String, Place>);
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    v: u32,
    n: u32,
    m: u64,
    c: u32,
    /// The messages that were there, where the server cannot list the ones that are gone.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    u: String,
}

enum Work {
    Gone(String, u32, Uids),
    Items(Vec<Change>),
}
/// One round of checking every folder.
struct Round {
    /// The position the engine has to ask from for this round to go on.
    at: String,
    places: Places,
    states: HashMap<String, State>,
    left: VecDeque<Folder>,
    queue: VecDeque<Work>,
    /// The places once the queue has been delivered.
    after: Option<Places>,
}

/// One message in a list: its number, whether it is unread or flagged, and which set of keywords it has.
#[derive(Clone, Copy)]
struct Entry {
    uid: u32,
    marks: u32,
}
struct Chunk {
    folder: usize,
    validity: u32,
    entries: Vec<Entry>,
}
/// A list of everything, made piece by piece and then used for every label.
struct Listing {
    folders: Arc<Vec<Folder>>,
    chunks: Vec<Chunk>,
    folder: usize,
    left: Option<Uids>,
    sets: Vec<Vec<String>>,
    /// Folders in the order they are read. One that fails goes to the end.
    order: Vec<usize>,
}
struct Slate {
    number: u64,
    began: Instant,
    listing: Arc<tokio::sync::Mutex<Listing>>,
}

/// Requests for single messages, gathered into larger ones.
struct Queue<T> {
    wanted: Vec<(String, Lane)>,
    done: HashMap<String, (Instant, Result<T>)>,
    /// Fetched alone, because something went wrong when they were fetched with others.
    suspects: HashSet<String>,
}
impl<T> Default for Queue<T> {
    fn default() -> Self {
        Queue { wanted: vec![], done: HashMap::new(), suspects: HashSet::new() }
    }
}

#[derive(Default)]
pub(super) struct Reader {
    round: tokio::sync::Mutex<Option<Round>>,
    slates: Mutex<VecDeque<Slate>>,
    headers: Mutex<Queue<Header>>,
    contents: Mutex<Queue<Content>>,
    /// Messages that changed, and when that was noticed. Older headers of theirs are not kept.
    changed: Mutex<HashMap<String, Instant>>,
    /// Folders that failed, and how often in a row. They are checked last.
    trouble: Mutex<HashMap<String, u32>>,
    /// Marks seen last, where the server does not say what changed.
    marks: Mutex<HashMap<(String, u32), Flags>>,
    seen_states: Mutex<HashMap<String, State>>,
    /// The length a file had when it did not match what was announced.
    lengths: Mutex<HashMap<(String, String), usize>>,
}

/// Takes a request off the list again, whatever happens to its caller.
struct Wanted<'a, T>(&'a Mutex<Queue<T>>, &'a str, Lane);
impl<T> Drop for Wanted<'_, T> {
    fn drop(&mut self) {
        let mut q = self.0.lock();
        if let Some(n) = q.wanted.iter().position(|w| w.0 == self.1 && w.1 == self.2) {
            q.wanted.swap_remove(n);
        }
    }
}

fn is_plain(s: &Slot) -> bool {
    !s.conn.can("CONDSTORE") && !s.conn.can("QRESYNC")
}
async fn everything(s: &mut Slot) -> Result<Uids> {
    let o = if s.conn.can("ESEARCH") { s.conn.run("UID SEARCH RETURN (ALL) ALL").await } else { s.conn.run("UID SEARCH ALL").await };
    let o = o.ok()?;
    if o.unreadable > 0 {
        return Err(Error::BadAnswer("the list of messages".into()));
    }
    Ok(Uids::from_list(numbers(&o)))
}
/// Fetches the marks of messages without holding on to the long form of the answer.
async fn flags(s: &mut Slot, command: &str) -> (Vec<(u32, Flags)>, Outcome) {
    let mut l = vec![];
    let o = s
        .conn
        .run_with(command, None, |v| {
            if let (true, Some(Value::List(f))) = (v.get(1).is_some_and(|x| x.is("FETCH")), v.get(2))
                && let (Some(uid), Some(marks)) = (field(f, "UID").and_then(Value::number), field(f, "FLAGS"))
            {
                l.push((uid as u32, Flags::read(Some(marks))));
                v.clear();
            }
        })
        .await;
    (l, o)
}

impl Imap {
    async fn position_of(&self) -> Result<Position> {
        let s = &mut *self.shared.slot(Lane::Check).await?;
        let mut places = Places::default();
        for (f, st) in self.shared.survey(s, true).await? {
            let u = if s.conn.can("QRESYNC") {
                String::new()
            } else {
                self.shared.open(s, &f, false, true).await?;
                everything(s).await?.to_string()
            };
            places.0.insert(f.key, Place { v: st.validity, n: st.next, m: st.modseq, c: st.count, u });
        }
        places.position()
    }

    async fn next_changes(&self, since: &Position) -> Result<Changes> {
        let mut round = self.reader.round.lock().await;
        self.shared.tidy();
        let gone = std::mem::take(&mut self.shared.memory.lock().moves.gone);
        if !gone.is_empty() {
            return Ok(Changes { items: gone.into_iter().map(Change::Deleted).collect(), next: since.clone(), more: true });
        }
        if round.as_ref().is_none_or(|r| r.at != since.as_str()) {
            *round = None;
            *round = Some(self.begin_round(since).await?);
        }
        let r = round.as_mut().expect("it was just made");
        loop {
            if let Some(items) = r.take(BATCH) {
                let mut next = since.clone();
                if r.queue.is_empty()
                    && let Some(p) = r.after.take()
                {
                    next = p.position()?;
                    r.at = next.as_str().into();
                    r.places = p;
                }
                let more = !r.queue.is_empty() || !r.left.is_empty();
                if !more {
                    *round = None;
                }
                return Ok(Changes { items: self.checked(items), next, more });
            }
            let Some(f) = r.left.pop_front() else {
                *round = None;
                return Ok(Changes { items: vec![], next: since.clone(), more: false });
            };
            let place = r.places.0.get(&f.key).cloned().unwrap_or_default();
            let checked = async {
                let s = &mut *self.shared.slot(Lane::Check).await?;
                self.check_folder(s, &f, &place, r.states.get(&f.key)).await
            };
            match checked.await {
                Ok((work, place)) => {
                    self.reader.trouble.lock().remove(&f.key);
                    if let Some(st) = r.states.get(&f.key) {
                        self.reader.seen_states.lock().insert(f.key.clone(), st.clone());
                    }
                    let mut p = r.places.clone();
                    if p.0.get(&f.key) == Some(&place) && work.is_empty() {
                        continue;
                    }
                    p.0.insert(f.key, place);
                    r.queue = work.into();
                    r.queue.push_back(Work::Items(vec![])); // Even without changes, there is a new place to save.
                    r.after = Some(p);
                }
                Err(e) => {
                    *self.reader.trouble.lock().entry(f.key).or_default() += 1;
                    *round = None;
                    return Err(e);
                }
            }
        }
    }
    /// Leaves out what is no longer true, and remembers which messages changed.
    fn checked(&self, mut items: Vec<Change>) -> Vec<Change> {
        let id = |c: &Change| match c {
            Change::Added(i)
            | Change::Edited(i)
            | Change::Deleted(i)
            | Change::LabelsAdded(i, _)
            | Change::LabelsRemoved(i, _)
            | Change::Marks(i, _) => i.clone(),
        };
        let m = self.shared.memory.lock();
        items.retain(|c| m.moves.away.is_empty() || !m.moves.away.contains(&id(c)));
        drop(m);
        let now = Instant::now();
        // In the same order as in `settle`, or the two could wait for each other forever.
        let mut q = self.reader.headers.lock();
        let mut changed = self.reader.changed.lock();
        changed.retain(|_, t| now - *t < KEEP);
        for i in items.iter().map(id) {
            q.done.remove(&i);
            changed.insert(i, now);
        }
        items
    }

    async fn begin_round(&self, since: &Position) -> Result<Round> {
        let places: Places = serde_json::from_str(since.as_str()).map_err(|_| Error::PositionRejected)?;
        let s = &mut *self.shared.slot(Lane::Check).await?;
        let plain = is_plain(s);
        let survey = self.shared.survey(s, true).await?;
        // A folder that is gone took its messages with it. Which ones those were, only a comparison can tell.
        if places.0.keys().any(|k| !survey.iter().any(|(f, _)| f.key == *k)) {
            return Err(Error::PositionRejected);
        }
        let mut left = vec![];
        let seen = self.reader.seen_states.lock();
        for (f, st) in &survey {
            let same = |p: &Place| (p.v, p.n, p.m, p.c) == (st.validity, st.next, st.modseq, st.count);
            let quiet = if plain || st.modseq == 0 {
                // Nothing tells about marks that changed, except the number of unread messages. So the
                // inbox is always looked at.
                f.label != "INBOX" && seen.get(&f.key) == Some(st)
            } else {
                true
            };
            if !(quiet && places.0.get(&f.key).is_some_and(same)) {
                left.push(f.clone());
            }
        }
        drop(seen);
        let trouble = self.reader.trouble.lock();
        left.sort_by_key(|f| trouble.get(&f.key).copied().unwrap_or(0));
        drop(trouble);
        Ok(Round {
            at: since.as_str().into(),
            places,
            states: survey.into_iter().map(|(f, s)| (f.key, s)).collect(),
            left: left.into(),
            queue: VecDeque::new(),
            after: None,
        })
    }

    /// What happened in one folder since `p`, and its new place.
    async fn check_folder(&self, s: &mut Slot, f: &Folder, p: &Place, outside: Option<&State>) -> Result<(Vec<Work>, Place)> {
        self.shared.open(s, f, false, true).await?;
        let sel = s.selected.as_ref().expect("a folder is open");
        let (v, next, count) = (sel.validity, sel.next, sel.count);
        let modseq = if is_plain(s) { 0 } else { sel.modseq };
        if p.v != 0 && p.v != v {
            return Err(Error::PositionRejected);
        }
        let mut place = Place { v, n: next, m: modseq, c: count, u: String::new() };
        let mut work = vec![];
        let mut items = vec![];
        let id = |u: u32| make_id(u, v, &f.key);
        let tell = |items: &mut Vec<Change>, u: u32, m: &Flags| {
            if m.deleted {
                items.push(Change::Deleted(id(u)));
                return;
            }
            // Harmless if it is known. If it was marked for removal before, it is back.
            items.push(Change::Added(id(u)));
            items.push(Change::Marks(id(u), m.labels()));
        };
        let lists_gone = s.conn.can("QRESYNC") && modseq > 0;
        if modseq > 0 && p.m > modseq {
            return Err(Error::PositionRejected); // The server started counting again.
        }
        let mut newest = p.n;
        if modseq > 0 && p.m > 0 {
            let vanished = if lists_gone { " VANISHED" } else { "" };
            let (l, o) = flags(s, &format!("UID FETCH 1:* (UID FLAGS) (CHANGEDSINCE {}{vanished})", p.m)).await;
            let o = o.ok()?;
            for gone in o.named("VANISHED") {
                let gone = gone.iter().filter_map(Value::text).filter_map(|t| Uids::parse(&t)).next().unwrap_or_default();
                // Only numbers InWatch can have seen. Servers may name others as well.
                let gone = gone.without(&Uids(vec![(next.max(p.n).max(1), u32::MAX)]));
                if !gone.0.is_empty() {
                    work.push(Work::Gone(f.key.clone(), v, gone));
                }
            }
            for (u, m) in &l {
                newest = newest.max(u + 1);
                tell(&mut items, *u, m);
            }
        } else if modseq == 0 && count > 0 {
            // The server cannot say what changed, so look at the newest messages.
            let mut all = everything(s).await?;
            let near = all.take_newest(NEWEST);
            let (l, o) = flags(s, &format!("UID FETCH {near} (UID FLAGS)")).await;
            o.ok()?;
            let mut marks = self.reader.marks.lock();
            for (u, m) in &l {
                let key = (f.key.clone(), *u);
                if marks.get(&key) != Some(m) {
                    tell(&mut items, *u, m);
                    marks.insert(key, m.clone());
                }
            }
        }
        if !lists_gone {
            let before = Uids::parse(&p.u).unwrap_or_default();
            let gone_or_new = p.v == 0 || (p.n, p.c) != (next, count) || outside.is_some_and(|o| o.count != p.c) || is_plain(s);
            let now = if gone_or_new { everything(s).await? } else { before.clone() };
            let gone = before.without(&now);
            if !gone.0.is_empty() {
                work.push(Work::Gone(f.key.clone(), v, gone));
            }
            items.extend(now.without(&before).iter().map(|u| Change::Added(id(u))));
            place.u = now.to_string();
        } else if next > newest || p.m == 0 {
            // New messages that the list of changes left out, or a folder that is new itself.
            let from = newest.max(1);
            let o = s.conn.run(&format!("UID SEARCH UID {from}:*")).await.ok()?;
            // The star always stands for the last message, even an old one.
            items.extend(numbers(&o).into_iter().filter(|u| *u >= from).map(|u| Change::Added(id(u))));
        }
        work.extend((!items.is_empty()).then_some(Work::Items(items)));
        // Leave the folder, or the server may hold back what it says about it from outside.
        s.selected = None;
        s.conn.run(if s.conn.can("UNSELECT") { "UNSELECT" } else { "CLOSE" }).await.ok()?;
        Ok((work, place))
    }

    // ---- Listing ----

    async fn page(&self, label: Option<&str>, page: Option<&str>) -> Result<Page> {
        let (number, mut at) = match page {
            Some(p) => p.split_once(':').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))).ok_or(Error::PositionRejected)?,
            // A list of everything is always a new one. The labels that follow are read off it.
            None => (self.slate(label.is_none()).await?, 0usize),
        };
        let listing = self.reader.slates.lock().iter().find(|s| s.number == number).map(|s| s.listing.clone());
        let listing = listing.ok_or(Error::PositionRejected)?;
        let mut l = listing.lock().await;
        loop {
            if at == l.chunks.len() && !self.add_chunk(&mut l).await? {
                return Ok(Page::default());
            }
            let c = l.chunks.get(at).ok_or(Error::PositionRejected)?;
            at += 1;
            let f = &l.folders[c.folder];
            let fits = |e: &&Entry| match label {
                None => true,
                Some(UNREAD) => e.marks & 1 != 0,
                Some(STARRED) => e.marks & 2 != 0,
                Some(x) => match x.strip_prefix(CATEGORY) {
                    Some(k) => l.sets[(e.marks >> 2) as usize].iter().any(|y| y == k),
                    None => f.label == x,
                },
            };
            let ids: Vec<String> = c.entries.iter().filter(fits).map(|e| make_id(e.uid, c.validity, &f.key)).collect();
            // Pages without a match are passed over, as long as that costs nothing.
            if !ids.is_empty() || at == l.chunks.len() {
                return Ok(Page { ids, next: Some(format!("{number}:{at}")) });
            }
        }
    }
    /// The number of a list to read from.
    async fn slate(&self, new: bool) -> Result<u64> {
        const OLD: Duration = Duration::from_secs(900);
        {
            let mut l = self.reader.slates.lock();
            l.retain(|s| s.began.elapsed() < OLD);
            if let Some(s) = l.back().filter(|_| !new) {
                return Ok(s.number);
            }
        }
        let folders: Vec<Folder> = {
            let s = &mut *self.shared.slot(Lane::List).await?;
            self.shared.survey(s, true).await?.into_iter().map(|f| f.0).collect()
        };
        let listing = Listing {
            order: (0..folders.len()).collect(),
            folders: Arc::new(folders),
            chunks: vec![],
            folder: 0,
            left: None,
            sets: vec![vec![]],
        };
        let mut l = self.reader.slates.lock();
        let number = l.back().map_or(0, |s| s.number) + 1 + u64::from(std::process::id()) * 1_000_000 * u64::from(l.is_empty());
        l.push_back(Slate { number, began: Instant::now(), listing: Arc::new(tokio::sync::Mutex::new(listing)) });
        while l.len() > 3 {
            l.pop_front();
        }
        Ok(number)
    }
    /// Reads the next piece. Returns false at the end.
    async fn add_chunk(&self, l: &mut Listing) -> Result<bool> {
        let Some(&n) = l.order.get(l.folder) else { return Ok(false) };
        let f = l.folders[n].clone();
        let r = async {
            let s = &mut *self.shared.slot(Lane::List).await?;
            self.shared.open(s, &f, false, l.left.is_none()).await?;
            let validity = s.selected.as_ref().map_or(0, |x| x.validity);
            let mut left = match &l.left {
                Some(u) => u.clone(),
                None => everything(s).await?,
            };
            let part = left.take_newest(CHUNK);
            let mut found = vec![];
            if !part.0.is_empty() {
                let (marks, o) = flags(s, &format!("UID FETCH {part} (UID FLAGS)")).await;
                let unreadable = o.ok()?.unreadable;
                found = marks;
                if unreadable > 0 {
                    // They are there, even if the server cannot describe them.
                    let had: HashSet<u32> = found.iter().map(|f| f.0).collect();
                    found.extend(part.iter().filter(|u| !had.contains(u)).map(|u| (u, Flags { seen: true, ..Flags::default() })));
                }
            }
            Ok((validity, left, found))
        };
        let (validity, left, mut found) = match r.await {
            Ok(r) => r,
            // It was deleted a moment ago.
            Err(Error::NotFound) => (0, Uids::default(), vec![]),
            Err(e) => {
                if l.left.is_none() && !e.affects_account() {
                    // The others need not wait for this one.
                    let x = l.order.remove(l.folder);
                    l.order.push(x);
                }
                return Err(e);
            }
        };
        found.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
        let mut entries = Vec::with_capacity(found.len());
        for (uid, m) in found.into_iter().filter(|f| !f.1.deleted) {
            let set = match l.sets.iter().position(|s| *s == m.keywords) {
                Some(n) => n,
                None => {
                    l.sets.push(m.keywords.clone());
                    l.sets.len() - 1
                }
            };
            entries.push(Entry { uid, marks: u32::from(!m.seen) | u32::from(m.flagged) << 1 | (set as u32) << 2 });
        }
        if left.0.is_empty() {
            l.folder += 1;
            l.left = None;
        } else {
            l.left = Some(left);
        }
        l.chunks.push(Chunk { folder: n, validity, entries });
        self.shared.memory.lock().keywords.extend(l.sets.iter().flatten().cloned());
        Ok(true)
    }

    // ---- Downloading ----

    /// Gets one message's part of a larger request.
    async fn gather<T: Clone>(&self, q: &Mutex<Queue<T>>, id: &str, lane: Lane, all: impl AsyncFetch<T>) -> Result<T> {
        q.lock().wanted.push((id.into(), lane));
        let _mine = Wanted(q, id, lane);
        let begin = Instant::now();
        loop {
            // Whoever gets the connection works for everyone who waits for it.
            let mut s = self.shared.slot(lane).await?;
            if let Some((_, r)) = q.lock().done.remove(id) {
                return r;
            }
            if begin.elapsed() > self.shared.wait * 10 {
                return Err(Error::NoAnswer);
            }
            all.fetch(self, &mut s, id, lane).await;
        }
    }
    /// Stores the results of a request for several messages, and decides who else has to try again.
    fn settle<T: Clone>(
        &self,
        q: &Mutex<Queue<T>>,
        asked: &[String],
        began: Instant,
        mut got: HashMap<String, Result<T>>,
        end: Result<bool>,
    ) {
        let mut q = q.lock();
        let now = Instant::now();
        q.done.retain(|_, (t, _)| now - *t < KEEP);
        let nothing = got.is_empty();
        let changed = self.reader.changed.lock();
        let wanted: HashSet<String> = q.wanted.iter().map(|w| w.0.clone()).collect();
        for id in asked {
            if let Some(r) = got.remove(id) {
                q.suspects.remove(id);
                // Nobody waits for this one yet, and it may already be out of date.
                if wanted.contains(id) || changed.get(id).is_none_or(|t| *t < began) {
                    q.done.insert(id.clone(), (now, r));
                }
                continue;
            }
            let alone = asked.len() == 1;
            let why = match &end {
                Ok(true) => Some(Error::NotFound),
                // Something in the answer made no sense. Only a message that was asked for alone is to blame.
                Ok(false) => alone.then(|| Error::BadAnswer("this message".into())),
                Err(e) if alone || e.affects_account() || (*e == Error::NoAnswer && nothing) => Some(e.clone()),
                Err(_) => None,
            };
            if let Some(e) = why
                && wanted.contains(id)
            {
                q.done.insert(id.clone(), (now, Err(e)));
            }
        }
        if asked.len() > 1 && !matches!(&end, Ok(true)) {
            let missing = asked.iter().filter(|i| !q.done.contains_key(*i) || q.done[*i].1.is_err()).cloned();
            // Servers answer in order, so the first one missing is the one that stopped it. Otherwise it could be any.
            let first = if nothing || end.is_ok() { usize::MAX } else { 1 };
            let l: Vec<String> = missing.take(first).collect();
            q.suspects.extend(l);
        }
    }
    /// What to fetch together with `id`, lowest number first.
    fn together<T>(&self, q: &Mutex<Queue<T>>, id: &str, lane: Lane, most: usize, ahead: bool) -> Vec<String> {
        let Ok((uid, v, key)) = read_id(id) else { return vec![id.into()] };
        let q = q.lock();
        if q.suspects.contains(id) {
            return vec![id.into()];
        }
        let mut l = BTreeMap::from([(uid, id.to_string())]);
        for (w, _) in q.wanted.iter().filter(|w| w.1 == lane && !q.suspects.contains(&w.0) && !q.done.contains_key(&w.0)) {
            if let Ok((u, v2, k2)) = read_id(w)
                && (v2, k2) == (v, key)
                && l.len() < most
            {
                l.insert(u, w.clone());
            }
        }
        if ahead {
            // The engine asks for older messages one after the other, so fetch the next ones with this one.
            let near = self.after(uid, v, key, most).unwrap_or_else(|| (uid.saturating_sub(most as u32).max(1)..uid).rev().collect());
            for u in near {
                if l.len() >= most {
                    break;
                }
                let i = make_id(u, v, key);
                if !q.done.contains_key(&i) && !q.suspects.contains(&i) {
                    l.entry(u).or_insert(i);
                }
            }
        }
        l.into_values().collect()
    }
    /// The messages after this one in the newest list.
    fn after(&self, uid: u32, v: u32, key: &str, most: usize) -> Option<Vec<u32>> {
        let slates = self.reader.slates.lock();
        let l = slates.back()?.listing.try_lock().ok()?;
        let mut out = vec![];
        for c in l.chunks.iter().filter(|c| c.validity == v && l.folders[c.folder].key == key) {
            let from = c.entries.partition_point(|e| e.uid >= uid);
            out.extend(c.entries[from..].iter().take(most - out.len()).map(|e| e.uid));
        }
        (!out.is_empty()).then_some(out)
    }
}

/// How to fetch several messages at once.
trait AsyncFetch<T>: Send + Sync {
    fn fetch(&self, me: &Imap, s: &mut Slot, id: &str, lane: Lane) -> impl Future<Output = ()> + Send;
}

struct Heads;
impl AsyncFetch<Header> for Heads {
    async fn fetch(&self, me: &Imap, s: &mut Slot, id: &str, lane: Lane) {
        let q = &me.reader.headers;
        let ids = me.together(q, id, lane, TOGETHER, lane != Lane::Urgent);
        let began = Instant::now();
        let mut got = HashMap::new();
        let end = me.heads(s, &ids, &mut got).await;
        me.settle(q, &ids, began, got, end);
    }
}
struct Bodies;
impl AsyncFetch<Content> for Bodies {
    async fn fetch(&self, me: &Imap, s: &mut Slot, id: &str, lane: Lane) {
        let q = &me.reader.contents;
        let ids = me.together(q, id, lane, 16, false);
        let began = Instant::now();
        let mut got = HashMap::new();
        let end = me.bodies(s, &ids, &mut got).await;
        me.settle(q, &ids, began, got, end);
    }
}

fn set_of(ids: &[String]) -> (Uids, u32, String) {
    let l: Vec<_> = ids.iter().filter_map(|i| read_id(i).ok()).collect();
    let (v, k) = l.first().map_or((0, ""), |x| (x.1, x.2));
    (Uids::from_list(l.iter().map(|x| x.0).collect()), v, k.into())
}

impl Imap {
    /// Runs a FETCH. A message that is missing from the answer may only be too new for a folder that has
    /// been open for a while, so the folder is opened again before anything is called gone.
    async fn fetch(&self, s: &mut Slot, set: &Uids, v: u32, key: &str, what: &str) -> Result<(Folder, Outcome)> {
        let began = Instant::now();
        let f = self.shared.open_by_key(s, key, v, false).await?;
        let command = format!("UID FETCH {set} ({what})");
        // Another request may have opened it only a moment before the message arrived.
        let just_opened = s.selected.as_ref().is_some_and(|x| x.at >= began);
        let o = s.conn.run(&command).await;
        let complete = o.named("FETCH").count() as u64 >= set.len();
        if o.end.is_err() || complete || o.unreadable > 0 || just_opened {
            return Ok((f, o));
        }
        let f = self.shared.open_by_key(s, key, v, true).await?;
        Ok((f, s.conn.run(&command).await))
    }

    /// Returns whether everything that is missing from the answer is certainly gone.
    async fn heads(&self, s: &mut Slot, ids: &[String], got: &mut HashMap<String, Result<Header>>) -> Result<bool> {
        let (set, v, key) = set_of(ids);
        let threads = if s.conn.can("OBJECTID") { " THREADID" } else { "" };
        let preview = if s.conn.can("PREVIEW") { " PREVIEW" } else { "" };
        let what = format!("UID FLAGS INTERNALDATE RFC822.SIZE{threads}{preview} {HEADERS}");
        let (f, o) = self.fetch(s, &set, v, &key, &what).await?;
        for l in o.named("FETCH").filter_map(|l| l.first()?.list()) {
            // A change of marks can be reported in between, without the rest.
            let (Some(uid), true) = (field(l, "UID").and_then(Value::number), body(l).is_some()) else { continue };
            let id = make_id(uid as u32, v, &key);
            let marks = Flags::read(field(l, "FLAGS"));
            let h = if marks.deleted {
                Err(Error::NotFound)
            } else {
                header(l, &id).ok_or(Error::BadAnswer("this message's headers".into())).map(|h| {
                    let mut labels = marks.labels();
                    labels.push(f.label.clone());
                    Header { labels, ..h }
                })
            };
            got.insert(id, h);
        }
        o.end.map(|_| o.unreadable == 0)
    }

    async fn bodies(&self, s: &mut Slot, ids: &[String], got: &mut HashMap<String, Result<Content>>) -> Result<bool> {
        let (set, v, key) = set_of(ids);
        let (_, o) = self.fetch(s, &set, v, &key, "UID BODYSTRUCTURE").await?;
        let mut plans: Vec<(u32, Vec<Part>)> = vec![];
        let mut strange = vec![];
        for l in o.named("FETCH").filter_map(|l| l.first()?.list()) {
            let Some(uid) = field(l, "UID").and_then(Value::number) else { continue };
            match field(l, "BODYSTRUCTURE").map(parts) {
                Some(Some(p)) => plans.push((uid as u32, p)),
                Some(None) => strange.push(uid as u32),
                None => {}
            }
        }
        if o.unreadable > 0 && ids.len() == 1 && plans.is_empty() {
            strange.extend(set.iter());
        }
        let certain = o.unreadable == 0;
        o.end?;
        let command = |(uid, p): &(u32, Vec<Part>)| {
            let l: Vec<String> = p.iter().filter(|p| p.is_text()).map(|p| format!("BODY.PEEK[{}]", p.section)).collect();
            format!("UID FETCH {uid} (UID {})", if l.is_empty() { "FLAGS".into() } else { l.join(" ") })
        };
        let commands: Vec<String> = plans.iter().map(command).collect();
        let mut end = Ok(certain);
        let (answers, ends) = s.conn.run_all(&commands).await;
        let mut by_uid: HashMap<u64, Vec<&[Value]>> = HashMap::new();
        for l in answers.named("FETCH").filter_map(|l| l.first()?.list()) {
            if let Some(uid) = field(l, "UID").and_then(Value::number) {
                by_uid.entry(uid).or_default().push(l);
            }
        }
        for ((uid, p), done) in plans.iter().zip(ends) {
            let id = make_id(*uid, v, &key);
            if let Err(e) = &done {
                if e.affects_account() || *e == Error::NoAnswer {
                    end = Err(e.clone());
                } else {
                    got.insert(id, Err(e.clone()));
                }
                continue;
            }
            let answer = by_uid.remove(&u64::from(*uid)).unwrap_or_default();
            let texts: HashMap<String, &[u8]> = answer.iter().flat_map(|l| sections(l)).collect();
            let mut c = Content::default();
            let mut missing = false;
            for p in p {
                match (p.is_text(), texts.get(&p.section)) {
                    (true, Some(t)) => add_text(&mut c, p.mime == "text/html", &p.read(t)),
                    (true, None) => missing = true,
                    _ => c.attachments.push(p.attachment()),
                }
            }
            got.insert(
                id,
                if missing {
                    Err(if answer.is_empty() && answers.unreadable == 0 {
                        Error::NotFound
                    } else {
                        Error::BadAnswer("this message's text".into())
                    })
                } else {
                    Ok(c)
                },
            );
        }
        for uid in strange {
            let o = s.conn.run(&format!("UID FETCH {uid} (UID BODY.PEEK[])")).await;
            let raw = o.named("FETCH").filter_map(|l| body(l.first()?.list()?)).next();
            let c = match (&o.end, raw) {
                (Err(e), _) => Err(e.clone()),
                (_, Some(raw)) => whole(raw).ok_or(Error::BadAnswer("this message".into())),
                (_, None) => Err(Error::BadAnswer("this message".into())),
            };
            got.insert(make_id(uid, v, &key), c);
        }
        end
    }

    /// Folder by folder, because a server only searches the one that is open.
    async fn find_mail(&self, q: &Search, most: usize) -> Result<Vec<String>> {
        let asked = questions(q);
        let s = &mut *self.shared.slot(Lane::List).await?;
        let folder = q.label.as_deref().filter(|l| *l != UNREAD && *l != STARRED && !l.starts_with(CATEGORY));
        let folder = folder.map(|l| if l == FOCUSED { "INBOX" } else { l });
        let apart = |l: &str| ["SPAM", "TRASH", DRAFT].contains(&l);
        let folders = self.shared.folders(s).await?;
        let mut found: Vec<(i64, String)> = vec![];
        for f in folders.iter().filter(|f| folder.map_or(!apart(&f.label), |l| f.label == l)) {
            match self.shared.open(s, f, false, true).await {
                Err(Error::Server(500)) => continue, // It is gone, or closed to everyone.
                r => r?,
            }
            let Some((v, count)) = s.selected.as_ref().map(|x| (x.validity, x.count)) else { continue };
            if count == 0 {
                continue;
            }
            let mut here: Option<Vec<u32>> = None;
            for (words, last) in &asked {
                let l = numbers(&s.conn.run_with(&format!("UID SEARCH {words}"), last.as_deref(), |_| {}).await.ok()?);
                here = Some(match here {
                    Some(h) => h.into_iter().filter(|u| l.binary_search(u).is_ok()).collect(),
                    None => l,
                });
            }
            // Higher numbers arrived later.
            let mut l = here.unwrap_or_default();
            l.drain(..l.len().saturating_sub(most));
            if l.is_empty() {
                continue;
            }
            let o = s.conn.run(&format!("UID FETCH {} (UID INTERNALDATE)", Uids::from_list(l))).await.ok()?;
            for x in o.named("FETCH").filter_map(|x| x.first()?.list()) {
                if let (Some(u), Some(d)) = (field(x, "UID").and_then(Value::number), field(x, "INTERNALDATE").and_then(Value::text)) {
                    found.push((date(&d).unwrap_or(0), make_id(u as u32, v, &f.key)));
                }
            }
        }
        found.sort_unstable_by(|a, b| b.cmp(a));
        found.truncate(most);
        Ok(found.into_iter().map(|x| x.1).collect())
    }

    async fn download(&self, message: &str, id: &str, lane: Lane) -> Result<Vec<u8>> {
        let (uid, v, key) = read_id(message)?;
        let mut p = id.splitn(3, ' ');
        let (Some(section), Some(octets), Some(encoding)) = (p.next(), p.next().and_then(|n| n.parse::<usize>().ok()), p.next()) else {
            return Err(Error::NotFound);
        };
        let s = &mut *self.shared.slot(lane).await?;
        let (_, o) = self.fetch(s, &Uids(vec![(uid, uid)]), v, key, &format!("UID BODY.PEEK[{section}]")).await?;
        let o = o.ok()?;
        let data = o.named("FETCH").filter_map(|l| body(l.first()?.list()?)).next().ok_or(Error::NotFound)?;
        if data.len() != octets {
            // Some servers announce a wrong length. If the file comes out the same twice, it is whole.
            let before = self.reader.lengths.lock().insert((message.into(), id.into()), data.len());
            if before != Some(data.len()) {
                return Err(Error::BadAnswer(format!("expected {octets} bytes and got {}", data.len())));
            }
        }
        Ok(file(encoding, data))
    }
}

/// A search in IMAP's own words. Everything typed is quoted, so that it can only mean itself. Text beyond
/// ASCII has to follow by itself at the end, so each such piece takes a request of its own. Only messages
/// that all requests find fit.
fn questions(q: &Search) -> Vec<(String, Option<Vec<u8>>)> {
    let mut plain = vec![];
    let mut out = vec![];
    for (names, typed) in [(&["TEXT"][..], &q.text), (&["FROM"], &q.from), (&["TO", "CC"], &q.to)] {
        for (p, _) in pieces(typed) {
            if p.is_ascii() {
                let l: Vec<String> = names.iter().map(|n| format!("{n} {}", quoted(p))).collect();
                plain.push(if l.len() > 1 { format!("OR {}", l.join(" ")) } else { l.concat() });
            } else {
                // Two names would take two texts. A search through everything finds both.
                let name = if names.len() > 1 { "TEXT" } else { names[0] };
                out.push((format!("CHARSET UTF-8 {name} {{{}}}", p.len()), Some([p.as_bytes(), b"\r\n"].concat())));
            }
        }
    }
    // Only whole days are possible, in the server's own time zone. A day more on each side is safe.
    let day = |ms: i64, more: i64| {
        let t = jiff::Timestamp::from_millisecond(ms.saturating_add(more * 86_400_000)).ok()?;
        Some(t.strftime("%-d-%b-%Y").to_string())
    };
    plain.extend(q.after.and_then(|a| day(a, -1)).map(|d| format!("SINCE {d}")));
    plain.extend(q.before.and_then(|b| day(b, 2)).map(|d| format!("BEFORE {d}")));
    let label = |l: &str| q.label.as_deref() == Some(l);
    plain.extend((q.unread || label(UNREAD)).then(|| "UNSEEN".to_string()));
    plain.extend((q.flagged || label(STARRED)).then(|| "FLAGGED".to_string()));
    let word = q.label.as_deref().and_then(|l| l.strip_prefix(CATEGORY)).filter(|k| k.bytes().all(|b| b.is_ascii_graphic()));
    plain.extend(word.map(|k| format!("KEYWORD {k}")));
    // There is no question about files. Messages with files are nearly always built like this.
    plain.extend(q.with_files.then(|| "HEADER Content-Type \"multipart/mixed\"".to_string()));
    if !plain.is_empty() || out.is_empty() {
        plain.extend(plain.is_empty().then(|| "ALL".to_string()));
        out.insert(0, (plain.join(" "), None));
    }
    out
}

impl Places {
    fn position(&self) -> Result<Position> {
        Position::new(&serde_json::to_string(self).unwrap_or_default()).ok_or(Error::BadAnswer("no folders".into()))
    }
}
impl Round {
    /// Up to `most` changes from the front of the queue.
    fn take(&mut self, most: u32) -> Option<Vec<Change>> {
        Some(match self.queue.pop_front()? {
            Work::Gone(key, v, mut uids) => {
                let l = uids.take_newest(most).iter().map(|u| Change::Deleted(make_id(u, v, &key))).collect();
                if !uids.0.is_empty() {
                    self.queue.push_front(Work::Gone(key, v, uids));
                }
                l
            }
            Work::Items(mut l) => {
                if l.len() > most as usize {
                    let rest = l.split_off(most as usize);
                    self.queue.push_front(Work::Items(rest));
                }
                l
            }
        })
    }
}

impl MailProvider for Imap {
    async fn position(&self) -> Result<Position> {
        self.shared.note(self.position_of().await)
    }
    async fn labels(&self) -> Result<Vec<Label>> {
        let r = async {
            let s = &mut *self.shared.slot(Lane::Check).await?;
            let f: Vec<Folder> = self.shared.survey(s, true).await?.into_iter().map(|f| f.0).collect();
            Ok(labels(&f, &self.shared.memory.lock().keywords))
        };
        self.shared.note(r.await)
    }
    async fn list(&self, label: Option<&str>, page: Option<&str>) -> Result<Page> {
        self.shared.note(self.page(label, page).await)
    }
    async fn changes(&self, since: &Position) -> Result<Changes> {
        self.shared.note(self.next_changes(since).await)
    }
    async fn header(&self, id: &str, p: Priority) -> Result<Header> {
        self.shared.note(self.gather(&self.reader.headers, id, lane(p), Heads).await)
    }
    async fn content(&self, id: &str, p: Priority) -> Result<Content> {
        let lane = if p == Priority::Background { Lane::Content } else { lane(p) };
        self.shared.note(self.gather(&self.reader.contents, id, lane, Bodies).await)
    }
    async fn attachment(&self, message: &str, id: &str, p: Priority) -> Result<Vec<u8>> {
        // Files that only search wants must not hold up one that the person opens.
        let lane = if p == Priority::Background { Lane::Content } else { Lane::Files };
        self.shared.note(self.download(message, id, lane).await)
    }
    async fn search(&self, q: &Search, most: usize) -> Result<Option<Vec<String>>> {
        self.shared.note(self.find_mail(q, most.min(500)).await).map(Some)
    }
    /// The size of a file is worked out from its size on the way, which is not always exact.
    fn exact_sizes(&self) -> bool {
        false
    }
    fn waiting_for_quota(&self) -> bool {
        self.shared.memory.lock().blocked.is_some_and(|t| t > Instant::now())
    }
}
