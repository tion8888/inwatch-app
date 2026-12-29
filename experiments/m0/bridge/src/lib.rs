//! Experiment: a message list served to Swift from an encrypted database in Rust.
use rusqlite::Connection;
use std::sync::{Arc, Mutex};
uniffi::setup_scaffolding!();

#[derive(uniffi::Record)]
pub struct Row {
    pub id: i64,
    pub sender: String,
    pub subject: String,
    pub snippet: String,
    pub date: i64,
    pub unread: bool,
}

#[derive(uniffi::Object)]
pub struct Mailbox {
    db: Mutex<Connection>,
    /// The list order, held in memory: 8 bytes a message.
    order: Mutex<Vec<i64>>,
}

#[uniffi::export(callback_interface)]
pub trait Listener: Send + Sync {
    fn changed(&self, count: u32);
}

#[uniffi::export]
impl Mailbox {
    #[uniffi::constructor]
    pub fn open(path: String, messages: u32) -> Arc<Self> {
        let mut db = Connection::open(path).unwrap();
        db.execute_batch(&format!(
            "PRAGMA key = \"x'{}'\"; PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS msg(id INTEGER PRIMARY KEY, sender TEXT, subject TEXT, snippet TEXT, date INTEGER, unread INTEGER);",
            "2b".repeat(32)
        ))
        .unwrap();
        let tx = db.transaction().unwrap();
        {
            let mut s = tx
                .prepare("INSERT OR IGNORE INTO msg VALUES(?,?,?,?,?,?)")
                .unwrap();
            for i in 0..messages as i64 {
                s.execute((i, format!("Sender {}", i * 7 % 4000), format!("Subject {} number {i}", i * 31 % 5000),
                    format!("Generated preview text for message {i}, long enough to need cutting off in the list"),
                    1_780_000_000 - (i * 7919 % messages as i64) * 60, i % 5 != 0)).unwrap();
            }
        }
        tx.commit().unwrap();
        db.execute_batch("CREATE INDEX IF NOT EXISTS by_date ON msg(date DESC)")
            .unwrap();
        let order = db
            .prepare("SELECT id FROM msg ORDER BY date DESC")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<i64>, _>>()
            .unwrap();
        Arc::new(Mailbox {
            db: Mutex::new(db),
            order: Mutex::new(order),
        })
    }
    pub fn count(&self) -> u32 {
        self.order.lock().unwrap().len() as u32
    }
    pub fn rows(&self, start: u32, count: u32) -> Vec<Row> {
        let ids: Vec<i64> = self
            .order
            .lock()
            .unwrap()
            .iter()
            .skip(start as usize)
            .take(count as usize)
            .copied()
            .collect();
        let db = self.db.lock().unwrap();
        let mut s = db
            .prepare_cached("SELECT id,sender,subject,snippet,date,unread FROM msg WHERE id=?")
            .unwrap();
        ids.iter()
            .map(|id| {
                s.query_row([id], |r| {
                    Ok(Row {
                        id: r.get(0)?,
                        sender: r.get(1)?,
                        subject: r.get(2)?,
                        snippet: r.get(3)?,
                        date: r.get(4)?,
                        unread: r.get(5)?,
                    })
                })
                .unwrap()
            })
            .collect()
    }
    /// Calls back `times` times from a Rust thread, as sync would.
    pub fn simulate_sync(self: Arc<Self>, times: u32, listener: Box<dyn Listener>) {
        std::thread::spawn(move || {
            for _ in 0..times {
                listener.changed(self.count());
            }
        });
    }
}
