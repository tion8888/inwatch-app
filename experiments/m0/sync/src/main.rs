//! Worker for the crash tests: `m0-sync <url> <db> sync|direct|draft`.
//! It runs until killed, or exits by itself when everything is done.
use m0_sync::{Api, How, Store};
use std::{path::Path, time::Duration};

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let api = Api::new(&a[0], Duration::from_millis(400));
    let mut s = Store::open(Path::new(&a[1])).unwrap();
    match a[2].as_str() {
        "sync" => {
            s.sync(&api, 16, 100).await.unwrap();
        }
        how => {
            let how = if how == "direct" {
                How::Direct
            } else {
                How::Draft
            };
            while s.outbox("queued") + s.outbox("submitting") > 0 {
                let _ = s.flush(&api, how).await;
            }
        }
    }
}
