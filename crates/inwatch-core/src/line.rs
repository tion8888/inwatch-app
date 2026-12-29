//! A connection for the older mail protocols, which exchange lines of text. IMAP and SMTP share it.
use crate::provider::{Error, Result};
use rustls::{ClientConfig, crypto::aws_lc_rs, pki_types::ServerName};
use rustls_platform_verifier::BuilderVerifierExt;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

/// How a connection is protected. Sign-in details never travel without protection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// Encrypted from the first byte.
    #[default]
    Tls,
    /// Begins in the open and has to switch to encryption before anything else happens.
    StartTls,
    /// Not encrypted. Works only with a server on this computer, for tests.
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub name: String,
    pub port: u16,
    #[serde(default)]
    pub security: Security,
    /// The name to sign in with. Some services want the whole address and some only a part.
    pub user: String,
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// The longest line and the largest piece of data this accepts from a server.
const LONGEST: usize = 32 << 20;
const LARGEST: usize = 200 << 20;

pub struct Lines {
    io: BufReader<Box<dyn Io>>,
    /// The longest silence before giving up. A slow download that keeps moving is fine.
    wait: Duration,
}

fn tls() -> Result<Arc<ClientConfig>> {
    static C: OnceLock<std::result::Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let make = || {
        let b = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()));
        let c = b.with_safe_default_protocol_versions()?.with_platform_verifier()?.with_no_client_auth();
        Ok::<_, rustls::Error>(Arc::new(c))
    };
    C.get_or_init(|| make().map_err(|e| e.to_string())).clone().map_err(Error::Offline)
}
async fn protect(io: Box<dyn Io>, host: &str) -> Result<Box<dyn Io>> {
    let name = ServerName::try_from(host.to_string()).map_err(|e| Error::Offline(e.to_string()))?;
    let s = TlsConnector::from(tls()?).connect(name, io).await;
    Ok(Box::new(s.map_err(|e| Error::Offline(format!("no secure connection to {host}: {e}")))?))
}

impl Lines {
    pub async fn connect(h: &Host, wait: Duration) -> Result<Self> {
        if h.security == Security::None && !["127.0.0.1", "localhost", "::1"].contains(&h.name.as_str()) {
            return Err(Error::Refused("InWatch does not sign in without encryption".into()));
        }
        let open = async {
            let s = TcpStream::connect((h.name.as_str(), h.port)).await.map_err(|e| Error::Offline(format!("{}: {e}", h.name)))?;
            let _ = s.set_nodelay(true);
            let s: Box<dyn Io> = Box::new(s);
            if h.security == Security::Tls { protect(s, &h.name).await } else { Ok(s) }
        };
        let io = tokio::time::timeout(wait, open).await.map_err(|_| Error::Offline(format!("{} did not answer", h.name)))??;
        Ok(Lines { io: BufReader::with_capacity(32 << 10, io), wait })
    }
    /// Switches to encryption. Anything the server sent early is not to be trusted.
    pub async fn protect(self, host: &str) -> Result<Self> {
        if !self.io.buffer().is_empty() {
            return Err(Error::BadAnswer("the server spoke before the connection was secure".into()));
        }
        let io = tokio::time::timeout(self.wait, protect(self.io.into_inner(), host)).await.map_err(|_| Error::NoAnswer)??;
        Ok(Lines { io: BufReader::with_capacity(32 << 10, io), wait: self.wait })
    }
    pub async fn write(&mut self, b: &[u8]) -> Result<()> {
        // In pieces, so that a slow upload that keeps moving is not mistaken for silence.
        for part in b.chunks(64 << 10) {
            tokio::time::timeout(self.wait, self.io.get_mut().write_all(part))
                .await
                .map_err(|_| Error::NoAnswer)?
                .map_err(|_| Error::NoAnswer)?;
        }
        tokio::time::timeout(self.wait, self.io.get_mut().flush()).await.map_err(|_| Error::NoAnswer)?.map_err(|_| Error::NoAnswer)
    }
    /// Adds one line to `to`, with its ending. An end of the connection counts as no answer.
    pub async fn line(&mut self, to: &mut Vec<u8>) -> Result<()> {
        let start = to.len();
        loop {
            let b = tokio::time::timeout(self.wait, self.io.fill_buf()).await.map_err(|_| Error::NoAnswer)?;
            let b = b.map_err(|_| Error::NoAnswer)?;
            if b.is_empty() {
                return Err(Error::NoAnswer);
            }
            let end = b.iter().position(|c| *c == b'\n').map(|n| n + 1);
            let n = end.unwrap_or(b.len());
            to.extend_from_slice(&b[..n]);
            self.io.consume(n);
            if end.is_some() {
                return Ok(());
            }
            if to.len() - start > LONGEST {
                return Err(Error::BadAnswer("a line without an end".into()));
            }
        }
    }
    /// Adds exactly `n` bytes to `to`.
    pub async fn exactly(&mut self, mut n: usize, to: &mut Vec<u8>) -> Result<()> {
        if n > LARGEST {
            return Err(Error::BadAnswer("a piece of data that is far too large".into()));
        }
        while n > 0 {
            let mut part = (&mut self.io).take(n as u64);
            let got = tokio::time::timeout(self.wait, part.read_buf(to)).await.map_err(|_| Error::NoAnswer)?;
            match got.map_err(|_| Error::NoAnswer)? {
                0 => return Err(Error::NoAnswer),
                k => n -= k,
            }
        }
        Ok(())
    }
}
