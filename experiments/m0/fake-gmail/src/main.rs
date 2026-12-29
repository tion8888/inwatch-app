//! Usage: fake-gmail [messages] [port]
#[tokio::main]
async fn main() {
    let mut a = std::env::args().skip(1);
    let n = a.next().and_then(|s| s.parse().ok()).unwrap_or(300_000);
    let port = a.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let s = fake_gmail::start(n, port).await;
    println!("{}", s.url);
    std::future::pending::<()>().await
}
