//! TCP / TLS plumbing shared by the IMAP and SMTP clients of the email bridge.
//!
//! TLS uses `tokio-rustls` with the `ring` provider (the one `reqwest` already compiles in) and
//! the Mozilla root store from `webpki-roots`; certificates and host names are always
//! verified. Plain-text connections are only allowed for loopback hosts.

use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hespa_proto::MailSecurity;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};

use crate::ChannelError;

/// Timeout of the TCP connect and the TLS handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest protocol line accepted (literals are read separately).
const MAX_LINE_BYTES: usize = 64 * 1024;

/// Whether `host` is a loopback host (`localhost`, `127.0.0.0/8`, `::1`).
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let h = host.trim();
    let h = h
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(h);
    h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Refuses an empty host and `none` security for anything but loopback hosts.
pub(crate) fn check_security(
    service: &str,
    host: &str,
    security: MailSecurity,
) -> Result<(), ChannelError> {
    if host.trim().is_empty() {
        return Err(ChannelError::Config(format!(
            "email {service} host is empty"
        )));
    }
    if security == MailSecurity::None && !is_loopback_host(host) {
        return Err(ChannelError::Config(format!(
            "email {service} security \"none\" is only allowed for loopback hosts \
             (127.0.0.1, ::1, localhost); use \"tls\" or \"starttls\" for {}",
            host.trim()
        )));
    }
    Ok(())
}

// `ring` is the rustls provider the workspace already compiles in (via reqwest); rustls
// 0.23.48 deprecates its constructor only because ring lacks post-quantum key exchange.
#[allow(deprecated)]
fn tls_connector() -> Result<TlsConnector, ChannelError> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| ChannelError::Email(format!("TLS setup failed: {e}")))?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
    Closed,
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "connection closed")
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            Self::Closed => Poll::Ready(Err(closed())),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
            Self::Closed => Poll::Ready(Err(closed())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
            Self::Closed => Poll::Ready(Err(closed())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            Self::Closed => Poll::Ready(Ok(())),
        }
    }
}

/// A line-oriented connection (plain or TLS) with per-operation timeouts.
pub(crate) struct Conn {
    stream: Stream,
    buf: Vec<u8>,
    host: String,
    timeout: Duration,
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn")
            .field("host", &self.host)
            .field("tls", &self.is_tls())
            .finish_non_exhaustive()
    }
}

fn timed_out(what: &str) -> ChannelError {
    ChannelError::Email(format!("{what} timed out"))
}

impl Conn {
    /// Connects to `host:port`; `implicit_tls` performs the TLS handshake right away.
    pub(crate) async fn connect(
        host: &str,
        port: u16,
        implicit_tls: bool,
        timeout: Duration,
    ) -> Result<Self, ChannelError> {
        let host = host.trim().to_owned();
        let addr_host = host
            .strip_prefix('[')
            .and_then(|r| r.strip_suffix(']'))
            .unwrap_or(&host)
            .to_owned();
        let tcp = tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect((addr_host.as_str(), port)),
        )
        .await
        .map_err(|_| timed_out("connect"))?
        .map_err(|e| ChannelError::Email(format!("connect to {host}:{port} failed: {e}")))?;
        let _ = tcp.set_nodelay(true);
        let mut conn = Self {
            stream: Stream::Plain(tcp),
            buf: Vec::new(),
            host,
            timeout,
        };
        if implicit_tls {
            conn.start_tls().await?;
        }
        Ok(conn)
    }

    pub(crate) fn is_tls(&self) -> bool {
        matches!(self.stream, Stream::Tls(_))
    }

    /// Upgrades a plain connection to TLS (after `STARTTLS`). Data the server sent before the
    /// handshake is refused (STARTTLS command injection).
    pub(crate) async fn start_tls(&mut self) -> Result<(), ChannelError> {
        if !self.buf.is_empty() {
            return Err(ChannelError::Email(
                "server sent unexpected data before the TLS handshake".to_owned(),
            ));
        }
        let Stream::Plain(tcp) = std::mem::replace(&mut self.stream, Stream::Closed) else {
            return Err(ChannelError::Email(
                "TLS is already active on this connection".to_owned(),
            ));
        };
        let name_host = self
            .host
            .strip_prefix('[')
            .and_then(|r| r.strip_suffix(']'))
            .unwrap_or(&self.host)
            .to_owned();
        let server_name = ServerName::try_from(name_host)
            .map_err(|e| ChannelError::Config(format!("invalid mail host name: {e}")))?;
        let connector = tls_connector()?;
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| timed_out("TLS handshake"))?
            .map_err(|e| ChannelError::Email(format!("TLS handshake failed: {e}")))?;
        self.stream = Stream::Tls(Box::new(tls));
        Ok(())
    }

    /// Reads more bytes into the buffer; `false` at end of stream.
    async fn fill(&mut self) -> Result<bool, ChannelError> {
        let mut tmp = [0_u8; 16 * 1024];
        let n = self.stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(false);
        }
        self.buf.extend_from_slice(tmp.get(..n).unwrap_or_default());
        Ok(true)
    }

    fn take_line(&mut self) -> Result<Option<Vec<u8>>, ChannelError> {
        if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
        if self.buf.len() > MAX_LINE_BYTES {
            return Err(ChannelError::Email(
                "server sent an overlong line".to_owned(),
            ));
        }
        Ok(None)
    }

    async fn read_line_inner(&mut self) -> Result<Vec<u8>, ChannelError> {
        loop {
            if let Some(line) = self.take_line()? {
                return Ok(line);
            }
            if !self.fill().await? {
                return Err(ChannelError::Email(
                    "connection closed by the server".to_owned(),
                ));
            }
        }
    }

    /// Reads one line (without the line ending) within the default timeout.
    pub(crate) async fn read_line(&mut self) -> Result<Vec<u8>, ChannelError> {
        tokio::time::timeout(self.timeout, self.read_line_inner())
            .await
            .map_err(|_| timed_out("server response"))?
    }

    /// Reads one line, or `None` when nothing arrived within `wait` (IDLE).
    pub(crate) async fn read_line_within(
        &mut self,
        wait: Duration,
    ) -> Result<Option<Vec<u8>>, ChannelError> {
        match tokio::time::timeout(wait, self.read_line_inner()).await {
            Ok(line) => line.map(Some),
            Err(_) => Ok(None),
        }
    }

    /// Reads exactly `n` bytes (an IMAP literal).
    pub(crate) async fn read_exact(&mut self, n: usize) -> Result<Vec<u8>, ChannelError> {
        let limit = self.timeout.saturating_mul(4);
        let fut = async {
            while self.buf.len() < n {
                if !self.fill().await? {
                    return Err(ChannelError::Email(
                        "connection closed inside a literal".to_owned(),
                    ));
                }
            }
            Ok(self.buf.drain(..n).collect())
        };
        // Literals can be large: allow a generous multiple of the line timeout.
        tokio::time::timeout(limit, fut)
            .await
            .map_err(|_| timed_out("message download"))?
    }

    /// Writes and flushes `data`.
    pub(crate) async fn write_all(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        let limit = self.timeout.saturating_mul(4);
        let fut = async {
            self.stream.write_all(data).await?;
            self.stream.flush().await?;
            Ok::<(), ChannelError>(())
        };
        tokio::time::timeout(limit, fut)
            .await
            .map_err(|_| timed_out("write"))?
    }

    /// Best-effort shutdown.
    pub(crate) async fn shutdown(&mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(2), self.stream.shutdown()).await;
    }
}
