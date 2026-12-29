//! Measures encrypted search index size and speed.
//! Usage: m0-search <messages> <plain|enc> <words|trigram|both> <db path>
use rusqlite::Connection;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn main() -> rusqlite::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n: u64 = a[0].parse().unwrap();
    let (enc, kind, path) = (a[1] == "enc", a[2].as_str(), a[3].as_str());
    let words: Vec<String> = std::fs::read_to_string("/usr/share/dict/words")
        .expect("word list")
        .lines()
        .map(str::to_lowercase)
        .collect();
    let mut db = Connection::open(path)?;
    if enc {
        // Fixed test key: the data is generated.
        db.execute_batch(&format!("PRAGMA key = \"x'{}'\";", "2b".repeat(32)))?;
    }
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-65536;
         CREATE TABLE msg(id INTEGER PRIMARY KEY, subject TEXT, sender TEXT, body TEXT);",
    )?;
    let w = kind != "trigram";
    let t = kind != "words";
    if w {
        db.execute_batch("CREATE VIRTUAL TABLE fw USING fts5(subject,sender,body,content='msg',content_rowid='id',tokenize='unicode61');")?;
    }
    if t {
        db.execute_batch("CREATE VIRTUAL TABLE ft USING fts5(subject,sender,body,content='msg',content_rowid='id',tokenize='trigram',detail=none);")?;
    }
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    // Zipf-like word choice over a shuffled dictionary, roughly natural in shape.
    let pick = |r: &mut Rng| {
        let k = ((words.len() as f64).powf(r.unit()) - 1.0) as usize;
        &words[(k.wrapping_mul(7919)) % words.len()]
    };
    let (start, mut text) = (Instant::now(), 0u64);
    let mut i = 0;
    while i < n {
        let tx = db.transaction()?;
        {
            let mut m = tx.prepare_cached("INSERT INTO msg VALUES(?,?,?,?)")?;
            let mut iw = w
                .then(|| tx.prepare("INSERT INTO fw(rowid,subject,sender,body) VALUES(?,?,?,?)"))
                .transpose()?;
            let mut it = t
                .then(|| tx.prepare("INSERT INTO ft(rowid,subject,sender,body) VALUES(?,?,?,?)"))
                .transpose()?;
            for _ in 0..2000.min(n - i) {
                let subject = (0..6)
                    .map(|_| pick(&mut r).as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let sender = format!("{} <{}@example.com>", pick(&mut r), pick(&mut r));
                // Mostly short messages with a long tail, averaging about 200 words.
                let len = 40 + (320.0 * r.unit() * r.unit() * 2.0) as usize;
                let mut body = (0..len)
                    .map(|_| pick(&mut r).as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if i == n / 2 {
                    body.push_str(" zebrafinch quarterly invoice attached ");
                }
                text += (subject.len() + sender.len() + body.len()) as u64;
                let p = rusqlite::params![i as i64, subject, sender, body];
                m.execute(p)?;
                if let Some(s) = &mut iw {
                    s.execute(p)?;
                }
                if let Some(s) = &mut it {
                    s.execute(p)?;
                }
                i += 1;
            }
        }
        tx.commit()?;
    }
    let build = start.elapsed();
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    let size = std::fs::metadata(path).unwrap().len();
    println!(
        "{n} {} {kind}: text {} MB, db {} MB, ratio {:.2}, build {:.1}s",
        a[1],
        text / 1_000_000,
        size / 1_000_000,
        size as f64 / text as f64,
        build.as_secs_f64()
    );
    // Newest first, 50 results, as the app would ask.
    let time = |label: &str, sql: &str, arg: &str| -> rusqlite::Result<()> {
        let mut ms = vec![];
        let mut rows = 0;
        for _ in 0..15 {
            let s = Instant::now();
            let mut st = db.prepare_cached(sql)?;
            rows = st.query_map([arg], |r| r.get::<_, i64>(0))?.count();
            ms.push(s.elapsed().as_secs_f64() * 1000.0);
        }
        let first = ms[0];
        ms.sort_by(f64::total_cmp);
        println!(
            "  {label:<28} rows {rows:>3}  first {first:>8.2} ms  median {:>8.2} ms  max {:>8.2} ms",
            ms[7], ms[14]
        );
        Ok(())
    };
    let common = pick(&mut Rng(3)).clone();
    if w {
        let q = "SELECT rowid FROM fw WHERE fw MATCH ? ORDER BY rowid DESC LIMIT 50";
        time("word, rare", q, "zebrafinch")?;
        time("phrase", q, "\"quarterly invoice\"")?;
        time("word start", q, "zebraf*")?;
        time("word, common", q, &format!("\"{common}\""))?;
    }
    if t {
        // detail=none keeps the index small but cannot check order, so the text is checked too.
        let grams = |s: &str| {
            s.as_bytes()
                .windows(3)
                .map(|g| format!("\"{}\"", String::from_utf8_lossy(g)))
                .collect::<Vec<_>>()
                .join(" AND ")
        };
        for (label, s) in [
            ("partial, rare", "brafin"),
            ("partial, common", "tion"),
            ("partial, 3 letters", "ing"),
        ] {
            let sql = format!(
                "SELECT f.rowid FROM ft f JOIN msg m ON m.id=f.rowid WHERE ft MATCH ? AND (instr(m.subject,'{s}') OR instr(m.sender,'{s}') OR instr(m.body,'{s}')) ORDER BY f.rowid DESC LIMIT 50"
            );
            time(label, &sql, &grams(s))?;
        }
    }
    Ok(())
}
