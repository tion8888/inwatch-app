//! The December failures at full size. Run with `--ignored`; it takes most of a minute.
//!
//! The sync runs in its own process, so that its memory can be measured.
mod common;
use common::*;
use inwatch_core::{
    store::{Key, Store},
    sync::{Config, Engine},
};
use std::collections::BTreeSet;
use std::{
    process::{Child, Command},
    sync::Arc,
    time::{Duration, Instant},
};

#[tokio::test(flavor = "multi_thread")]
async fn worker() {
    let Some((k, url, db)) = Kind::from_worker() else { return };
    let st = Arc::new(Store::open(&db, &Key(KEY)).unwrap());
    let a = st.add_account("google", "a").unwrap();
    let mail = k.reader_with(&url, 1_000_000_000, Duration::from_secs(5));
    let _s = Engine::start(st, a, mail, Config { poll: Duration::from_millis(500), parallel: 16, ..Config::default() });
    std::future::pending::<()>().await;
}
fn memory_mb(c: &Child) -> u64 {
    let o = Command::new("ps").args(["-o", "rss=", "-p", &c.id().to_string()]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().unwrap_or(0) / 1024
}

/// Reads like the interface while waiting, recording how long each read takes.
struct Watch {
    peak: u64,
    /// The largest size of the database's log, in MB.
    log: u64,
    page: Vec<f64>,
    folders: Vec<f64>,
}
impl Watch {
    fn until(&mut self, what: &str, st: &Store, c: &Child, mut done: impl FnMut() -> bool) {
        let t = Instant::now();
        let mut looked = Instant::now();
        let mut inbox = None;
        while looked.elapsed() < Duration::from_millis(500) || !done() {
            if looked.elapsed() >= Duration::from_millis(500) {
                looked = Instant::now();
                self.peak = self.peak.max(memory_mb(c));
                let log = format!("{}-wal", st.path().display());
                self.log = self.log.max(std::fs::metadata(log).map_or(0, |m| m.len() >> 20));
                let f = Instant::now();
                inbox = st.folders(1).unwrap().into_iter().find(|f| f.remote_id == "INBOX").map(|f| f.id);
                self.folders.push(f.elapsed().as_secs_f64() * 1000.0);
            }
            if let Some(i) = inbox {
                let f = Instant::now();
                st.messages(i, None, 100).unwrap();
                self.page.push(f.elapsed().as_secs_f64() * 1000.0);
            }
            assert!(t.elapsed() < Duration::from_secs(400), "still waiting: {what} {:?}", st.status(1));
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("{what}: {:.1} s", t.elapsed().as_secs_f64());
    }
    fn show(mut self, name: &str) {
        println!("{name}: peak memory: {} MB, largest log: {} MB", self.peak, self.log);
        for (n, v) in [("100 rows", &mut self.page), ("folder list with counts", &mut self.folders)] {
            v.sort_by(f64::total_cmp);
            println!(
                "{name}: {n}: median {:.1} ms, 95% under {:.1} ms, slowest {:.1} ms",
                v[v.len() / 2],
                v[v.len() * 95 / 100],
                v[v.len() - 1]
            );
        }
        assert!(self.peak < 500, "used too much memory");
        assert!(self.log < 200, "the log is not moved into the database");
        assert!(self.page[self.page.len() * 95 / 100] < 100.0, "reading a folder was too slow");
    }
}

async fn sync_10_mass_delete_reported_as_changes(k: Kind) {
    mass_delete(k, "changes", false).await;
}

async fn sync_10_mass_delete_found_by_comparing(k: Kind) {
    mass_delete(k, "comparing", true).await;
}

async fn mass_delete(k: Kind, name: &str, lose_position: bool) {
    let d = k.dir(name);
    let s = k.start(300_000).await;
    let st = d.store();
    st.add_account("google", "a").unwrap();
    let mut w = Watch { peak: 0, log: 0, page: vec![], folders: vec![] };

    // Interrupted three times on the way.
    for ms in [500, 1500, 3000] {
        let mut c = k.worker("worker", &s, &d);
        std::thread::sleep(Duration::from_millis(ms));
        c.0.kill().unwrap();
        c.0.wait().unwrap();
        println!(
            "{name}: stopped after {ms} ms with {} headers left, {} asked for one by one so far",
            st.status(1).unwrap().headers_left,
            s.lock().count("header")
        );
    }
    let mut c = k.worker("worker", &s, &d);
    w.until(&format!("{name}: every header"), &st, &c.0, || st.status(1).unwrap().complete());
    let single = s.lock().count("header");
    if k == Kind::Gmail {
        println!("{name}: headers downloaded twice: {}", single.saturating_sub(300_000));
    } else {
        println!("{name}: headers that did not come with a list: {single}, lists: {}", s.lock().count("list"));
        // Each of the three interruptions loses the headers in memory, and nothing else may.
        assert!(single < 15_000, "asking for each header would take most of a day");
    }
    if lose_position {
        c.0.kill().unwrap();
        c.0.wait().unwrap();
        let mut m = s.lock();
        m.delete(10_000..290_000);
        m.expire_history();
        m.deliver(1);
        drop(m);
        c = k.worker("worker", &s, &d);
    } else {
        s.lock().delete(10_000..290_000);
        s.lock().deliver(1);
    }
    w.until(&format!("{name}: 280,000 deleted"), &st, &c.0, || {
        let x = st.status(1).unwrap();
        x.complete() && x.messages == 20_001
    });
    c.0.kill().unwrap();
    c.0.wait().unwrap();
    let ids: BTreeSet<String> =
        st.with_reader(|db| db.prepare("SELECT remote_id FROM message")?.query_map([], |r| r.get(0))?.collect()).unwrap();
    let m = s.lock();
    assert!(ids == m.live().map(|i| m.known_as(i)).collect());
    drop(m);
    w.show(name);
}

for_every_service! {
    #[ignore = "takes most of a minute"]
    sync_10_mass_delete_reported_as_changes,
    #[ignore = "takes most of a minute"]
    sync_10_mass_delete_found_by_comparing,
}
