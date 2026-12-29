//! Experiment: can a small sync and send core survive the failures in
//! docs/reliability.md? This is a proof, not the final design.
use base64::{Engine, engine::general_purpose::URL_SAFE as B64};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, time::Duration};
use tokio::task::JoinSet;

pub type Res<T> = Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// The server answered with an error status.
    Status(u16),
    /// No answer: the outcome of the request is unknown.
    NoAnswer,
    Db(rusqlite::Error),
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub const MAX_ATTEMPTS: i64 = 3;

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
}

impl Api {
    pub fn new(url: &str, deadline: Duration) -> Self {
        let http = reqwest::Client::builder()
            .timeout(deadline)
            .no_proxy()
            .build()
            .unwrap();
        Api {
            http,
            base: format!("{url}/gmail/v1/users/me/"),
        }
    }
    async fn finish(r: reqwest::RequestBuilder) -> Res<Value> {
        let r = r.send().await.map_err(|_| Error::NoAnswer)?;
        let s = r.status().as_u16();
        if s != 200 {
            return Err(Error::Status(s));
        }
        r.json().await.map_err(|_| Error::NoAnswer)
    }
    async fn get(&self, path: &str, q: &[(&str, &str)]) -> Res<Value> {
        // Reads are safe to repeat, so wait out rate limits here.
        let mut wait = 50;
        loop {
            match Self::finish(self.http.get(format!("{}{path}", self.base)).query(q)).await {
                Err(Error::Status(429)) => {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    wait = (wait * 2).min(5000);
                }
                r => return r,
            }
        }
    }
    async fn post(&self, path: &str, body: Value) -> Res<Value> {
        Self::finish(self.http.post(format!("{}{path}", self.base)).json(&body)).await
    }
}

/// A saved position. It cannot be empty or zero, so a request
/// without a saved position cannot be built.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position(std::num::NonZeroU64);
impl Position {
    pub fn parse(s: &str) -> Option<Self> {
        s.parse().ok().map(Position)
    }
}

pub struct Store {
    pub db: Connection,
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub fetched: usize,
    pub set_aside: usize,
    pub removed: usize,
    pub resynced: bool,
}

impl Store {
    pub fn open(path: &Path) -> Res<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(10))?;
        db.execute_batch(
            "PRAGMA key = \"x'2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b'\";
             PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS msg(id TEXT PRIMARY KEY, labels TEXT, subject TEXT, date INTEGER,
                state TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS pending ON msg(attempts, id DESC) WHERE state='pending';
             CREATE TABLE IF NOT EXISTS seen(id TEXT PRIMARY KEY) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, v TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS outbox(id INTEGER PRIMARY KEY, rfc_id TEXT NOT NULL UNIQUE, raw TEXT NOT NULL,
                draft TEXT, state TEXT NOT NULL DEFAULT 'queued');",
        )?;
        Ok(Store { db })
    }
    pub fn position(&self) -> Res<Option<Position>> {
        let s: Option<String> = self
            .db
            .query_row("SELECT v FROM kv WHERE k='position'", [], |r| r.get(0))
            .optional()?;
        Ok(s.and_then(|s| Position::parse(&s)))
    }
    pub fn count(&self, state: &str) -> i64 {
        self.db
            .query_row("SELECT count(*) FROM msg WHERE state=?", [state], |r| {
                r.get(0)
            })
            .unwrap()
    }
    pub fn ids(&self) -> HashSet<String> {
        let mut s = self.db.prepare("SELECT id FROM msg").unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn kv(&self, k: &str) -> Res<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT v FROM kv WHERE k=?", [k], |r| r.get(0))
            .optional()?)
    }

    /// Lists every ID on the server and repairs local differences.
    ///
    /// Each page commits with its token, so a killed listing continues where it stopped.
    /// The position is read first, so changes made during the listing are replayed later.
    async fn compare_all(&mut self, api: &Api) -> Res<usize> {
        if self.kv("list_position")?.is_none() {
            let p = api.get("profile", &[]).await?;
            let pos =
                Position::parse(p["historyId"].as_str().unwrap_or("")).ok_or(Error::NoAnswer)?;
            let tx = self.db.transaction()?;
            tx.execute("DELETE FROM seen", [])?;
            tx.execute("DELETE FROM kv WHERE k='list_token'", [])?;
            tx.execute(
                "INSERT INTO kv VALUES('list_position',?)",
                [pos.0.to_string()],
            )?;
            tx.commit()?;
        }
        loop {
            let token = self.kv("list_token")?.unwrap_or_default();
            if token == "end" {
                break;
            }
            let mut q = vec![("maxResults", "500")];
            if !token.is_empty() {
                q.push(("pageToken", &token));
            }
            let v = match api.get("messages", &q).await {
                // The saved token was rejected: start the listing again next time.
                Err(Error::Status(400)) if !token.is_empty() => {
                    self.db
                        .execute("DELETE FROM kv WHERE k='list_position'", [])?;
                    return Err(Error::Status(400));
                }
                r => r?,
            };
            let tx = self.db.transaction()?;
            {
                let mut add = tx.prepare_cached("INSERT OR IGNORE INTO seen VALUES(?)")?;
                for m in v["messages"].as_array().into_iter().flatten() {
                    add.execute([m["id"].as_str().unwrap_or("")])?;
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO kv VALUES('list_token',?)",
                [v["nextPageToken"].as_str().unwrap_or("end")],
            )?;
            tx.commit()?;
        }
        let tx = self.db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO msg(id) SELECT id FROM seen", [])?;
        let removed = tx.execute("DELETE FROM msg WHERE id NOT IN (SELECT id FROM seen)", [])?;
        // Labels may have changed while the position was invalid.
        tx.execute(
            "UPDATE msg SET state='pending', attempts=0 WHERE state='done' AND EXISTS(SELECT 1 FROM kv WHERE k='labels_stale')",
            [],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO kv SELECT 'position', v FROM kv WHERE k='list_position'",
            [],
        )?;
        tx.execute(
            "DELETE FROM kv WHERE k IN ('labels_stale','list_position','list_token')",
            [],
        )?;
        tx.execute("DELETE FROM seen", [])?;
        tx.commit()?;
        Ok(removed)
    }

    /// Applies changes page by page. Each page and its position commit together.
    async fn changes(&mut self, api: &Api, mut pos: Position) -> Res<usize> {
        let mut removed = 0;
        loop {
            let v = api
                .get("history", &[("startHistoryId", &pos.0.to_string())])
                .await?;
            let more = v["nextPageToken"].is_string();
            let records = v["history"].as_array().cloned().unwrap_or_default();
            let next = if more {
                records.last().map(|r| &r["id"])
            } else {
                Some(&v["historyId"])
            };
            let next = next
                .and_then(Value::as_str)
                .and_then(Position::parse)
                .ok_or(Error::NoAnswer)?;
            let tx = self.db.transaction()?;
            for r in &records {
                for (kind, list) in r.as_object().into_iter().flatten() {
                    for m in list.as_array().into_iter().flatten() {
                        let id = m["message"]["id"].as_str().unwrap_or("");
                        match kind.as_str() {
                            "messagesDeleted" => {
                                removed += tx
                                    .prepare_cached("DELETE FROM msg WHERE id=?")?
                                    .execute([id])?
                            }
                            "messagesAdded" => {
                                tx.prepare_cached("INSERT OR IGNORE INTO msg(id) VALUES(?)")?
                                    .execute([id])?;
                            }
                            _ => {
                                tx.prepare_cached("UPDATE msg SET labels=? WHERE id=?")?
                                    .execute(params![m["message"]["labelIds"].to_string(), id])?;
                            }
                        }
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO kv VALUES('position',?)",
                [next.0.to_string()],
            )?;
            tx.commit()?;
            pos = next;
            if !more {
                return Ok(removed);
            }
        }
    }

    /// Fetches headers newest first. An item that keeps failing is set aside.
    async fn backfill(&mut self, api: &Api, parallel: usize, batch: usize) -> Res<usize> {
        let mut fetched = 0;
        loop {
            let ids: Vec<String> = self
                .db
                .prepare_cached(
                    "SELECT id FROM msg WHERE state='pending' ORDER BY attempts, id DESC LIMIT ?",
                )?
                .query_map([batch as i64], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            if ids.is_empty() {
                return Ok(fetched);
            }
            let mut todo = ids.into_iter();
            let mut set = JoinSet::new();
            let mut results = vec![];
            loop {
                while set.len() < parallel {
                    let Some(id) = todo.next() else { break };
                    let api = api.clone();
                    set.spawn(async move {
                        let r = api
                            .get(&format!("messages/{id}"), &[("format", "metadata")])
                            .await;
                        (id, r)
                    });
                }
                match set.join_next().await {
                    Some(r) => results.push(r.unwrap()),
                    None => break,
                }
            }
            let tx = self.db.transaction()?;
            for (id, r) in results {
                match r {
                    Ok(v) => {
                        let subject = v["payload"]["headers"]
                            .as_array()
                            .and_then(|h| h.iter().find(|h| h["name"] == "Subject"))
                            .and_then(|h| h["value"].as_str());
                        let date = v["internalDate"]
                            .as_str()
                            .and_then(|d| d.parse::<i64>().ok());
                        fetched += tx
                            .prepare_cached("UPDATE msg SET state='done', labels=?, subject=?, date=? WHERE id=?")?
                            .execute(params![v["labelIds"].to_string(), subject, date, id])?;
                    }
                    Err(Error::Status(404)) => {
                        tx.execute("DELETE FROM msg WHERE id=?", [id])?;
                    }
                    Err(_) => {
                        tx.execute(
                            "UPDATE msg SET attempts=attempts+1, state=iif(attempts+1>=?,'set_aside','pending') WHERE id=?",
                            params![MAX_ATTEMPTS, id],
                        )?;
                    }
                }
            }
            tx.commit()?;
        }
    }

    pub async fn sync(&mut self, api: &Api, parallel: usize, batch: usize) -> Res<Report> {
        let mut rep = Report::default();
        match self.position()? {
            None => {
                rep.removed = self.compare_all(api).await?;
                rep.resynced = true;
            }
            Some(p) => match self.changes(api, p).await {
                Ok(n) => rep.removed = n,
                // The position was rejected: one repair, never the same request again.
                Err(Error::Status(400 | 404)) => {
                    self.db
                        .execute("INSERT OR REPLACE INTO kv VALUES('labels_stale','1')", [])?;
                    rep.removed = self.compare_all(api).await?;
                    rep.resynced = true;
                }
                Err(e) => return Err(e),
            },
        }
        rep.fetched = self.backfill(api, parallel, batch).await?;
        rep.set_aside = self.count("set_aside") as usize;
        Ok(rep)
    }

    // ---- Sending ----

    pub fn enqueue(&self, rfc_id: &str) -> Res<i64> {
        let raw =
            format!("Message-ID: <{rfc_id}>\r\nTo: you@example.com\r\nSubject: test\r\n\r\nHello");
        self.db.execute(
            "INSERT INTO outbox(rfc_id,raw) VALUES(?,?)",
            params![rfc_id, raw],
        )?;
        Ok(self.db.last_insert_rowid())
    }
    pub fn outbox(&self, state: &str) -> i64 {
        self.db
            .query_row("SELECT count(*) FROM outbox WHERE state=?", [state], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn set(&self, id: i64, state: &str) -> Res<()> {
        self.db
            .execute("UPDATE outbox SET state=? WHERE id=?", params![state, id])?;
        Ok(())
    }
    async fn in_sent(&self, api: &Api, rfc: &str) -> Res<bool> {
        let v = api
            .get("messages", &[("q", &format!("rfc822msgid:{rfc}"))])
            .await?;
        Ok(v["messages"].as_array().is_some_and(|a| !a.is_empty()))
    }

    /// Moves every unfinished message forward one step. Safe to run after a crash at any point.
    ///
    /// `Direct` sends in one request, so a lost request looks the same as a lost reply.
    /// `Draft` stores a server draft first. Sending consumes it, so its presence shows
    /// that the message was not sent.
    pub async fn flush(&self, api: &Api, how: How) -> Res<()> {
        type Row = (i64, String, String, Option<String>, String);
        let rows: Vec<Row> = self
            .db
            .prepare("SELECT id,rfc_id,raw,draft,state FROM outbox WHERE state IN ('queued','submitting')")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        for (id, rfc, raw, draft, state) in rows {
            let raw = json!({"raw": B64.encode(raw)});
            if state == "submitting" {
                // An earlier attempt may have worked: ask before doing anything else.
                if self.in_sent(api, &rfc).await? {
                    self.set(id, "confirmed")?;
                    continue;
                }
                match (how, &draft) {
                    (How::Draft, Some(d)) => match api.get(&format!("drafts/{d}"), &[]).await {
                        Ok(_) => {} // Still a draft, so it was not sent. Continue below.
                        Err(Error::Status(404)) => {
                            self.set(id, "uncertain")?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    },
                    _ => {
                        self.set(id, "uncertain")?;
                        continue;
                    }
                }
            }
            let sent = match how {
                How::Direct => {
                    self.set(id, "submitting")?;
                    api.post("messages/send", raw).await
                }
                How::Draft => {
                    let d = match draft {
                        Some(d) => d,
                        None => {
                            // Losing this reply can leave a spare draft, never a second send.
                            let v = api.post("drafts", json!({"message": raw})).await?;
                            let d = v["id"].as_str().ok_or(Error::NoAnswer)?.to_string();
                            self.db
                                .execute("UPDATE outbox SET draft=? WHERE id=?", params![d, id])?;
                            d
                        }
                    };
                    self.set(id, "submitting")?;
                    api.post("drafts/send", json!({"id": d})).await
                }
            };
            match sent {
                Ok(_) => self.set(id, "confirmed")?,
                Err(Error::NoAnswer) => {} // Stays 'submitting' and is checked next time.
                Err(Error::Status(429)) => self.set(id, "queued")?,
                Err(Error::Status(404)) if matches!(how, How::Draft) => {} // Draft gone: check next time.
                Err(Error::Status(_)) => self.set(id, "failed")?,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum How {
    Direct,
    Draft,
}
