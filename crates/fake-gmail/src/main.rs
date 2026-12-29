//! Serves invented mail for looking at the app: `fake-gmail <port> <address> <messages> [seconds between new messages] [microsoft|imap]`
//! With `PER_MINUTE=12000` in front, it refuses more units than that, as Google does.
use std::time::Duration;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (Some(port), Some(address)) = (a.first().and_then(|p| p.parse().ok()), a.get(1)) else {
        eprintln!("fake-gmail <port> <address> <messages> [seconds between new messages] [microsoft|imap]");
        std::process::exit(2);
    };
    let number = |i: usize, or: u64| a.get(i).and_then(|n| n.parse().ok()).unwrap_or(or);
    let s = match a.get(4).map(String::as_str) {
        Some("microsoft") => fake_gmail::start_graph_at(number(2, 600), port).await,
        // Sending is at the next port.
        Some("imap") => fake_gmail::imap::start_at(number(2, 600), fake_gmail::imap::Offers::ICLOUD, port, port + 1).await,
        _ => fake_gmail::start_at(number(2, 600), port).await,
    };
    {
        let mut m = s.lock();
        m.may_send = true;
        m.may_change = true;
        m.faults.units_per_window = std::env::var("PER_MINUTE").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
        m.show_demo(address);
        m.show_proposals();
        // The demo has other labels, and a service with folders keeps each message in the folder they name.
        if m.imap.is_some() {
            m.sort_into_folders();
        }
    }
    println!("{address} is at {}", s.url);
    let every = number(3, 0);
    loop {
        tokio::time::sleep(Duration::from_secs(every.max(1))).await;
        if every > 0 {
            s.lock().deliver(1);
        }
    }
}
