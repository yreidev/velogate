use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use http::Uri;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use vg_sse::BoxedBody;

use crate::telemetry::{OriginSocketObserver, RawTcpInfo, sample_tcp_info};

/// Safe fd holder that clears its fd under lock BEFORE the underlying TcpStream drops,
/// guaranteeing `getsockopt(TCP_INFO)` never touches a closed or recycled file descriptor.
#[derive(Debug)]
pub struct TrackedFd {
    socket_id: u64,
    inner: Mutex<Option<(i32, bool)>>,
}

impl TrackedFd {
    fn new(socket_id: u64, fd: i32, is_ipv6: bool) -> Arc<Self> {
        Arc::new(Self {
            socket_id,
            inner: Mutex::new(Some((fd, is_ipv6))),
        })
    }

    pub fn sample(&self) -> Option<RawTcpInfo> {
        let guard = self.inner.lock();
        let (fd, is_ipv6) = (*guard)?;
        let mut info = sample_tcp_info(fd, is_ipv6)?;
        info.socket_id = self.socket_id;
        Some(info)
    }

    fn invalidate(&self) {
        *self.inner.lock() = None;
    }
}

#[derive(Debug, Default)]
pub struct SocketMonitor {
    observer: Arc<OriginSocketObserver>,
    latest_fd: Mutex<Option<Arc<TrackedFd>>>,
}

impl SocketMonitor {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            observer: OriginSocketObserver::new(),
            latest_fd: Mutex::new(None),
        })
    }

    pub fn observer(&self) -> &Arc<OriginSocketObserver> {
        &self.observer
    }

    pub fn connect_count(&self) -> u64 {
        self.observer.connect_count()
    }

    fn register_socket(&self, fd: i32, is_ipv6: bool) -> Arc<TrackedFd> {
        let initial = sample_tcp_info(fd, is_ipv6);
        let socket_id = self.observer.record_connect(initial);
        let tracked = TrackedFd::new(socket_id, fd, is_ipv6);
        *self.latest_fd.lock() = Some(Arc::clone(&tracked));
        tracked
    }

    pub fn sample_latest(&self) -> Option<RawTcpInfo> {
        let tracked = self.latest_fd.lock().clone()?;
        tracked.sample()
    }
}

pub enum MaybeTlsStream {
    Plain {
        io: TokioIo<TcpStream>,
        tracked: Option<Arc<TrackedFd>>,
    },
    Tls {
        io: Box<TokioIo<TlsStream<TcpStream>>>,
        tracked: Option<Arc<TrackedFd>>,
    },
}

impl Drop for MaybeTlsStream {
    fn drop(&mut self) {
        match self {
            MaybeTlsStream::Plain { tracked, .. } | MaybeTlsStream::Tls { tracked, .. } => {
                if let Some(t) = tracked.take() {
                    t.invalidate();
                }
            }
        }
    }
}

impl AsyncRead for MaybeTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io.inner_mut()).poll_read(cx, buf),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.inner_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io.inner_mut()).poll_write(cx, buf),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.inner_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io.inner_mut()).poll_flush(cx),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.inner_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io.inner_mut()).poll_shutdown(cx),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.inner_mut()).poll_shutdown(cx),
        }
    }
}

impl hyper::rt::Read for MaybeTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io).poll_read(cx, buf),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.as_mut()).poll_read(cx, buf),
        }
    }
}

impl hyper::rt::Write for MaybeTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io).poll_write(cx, buf),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io).poll_flush(cx),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTlsStream::Plain { io, .. } => Pin::new(io).poll_shutdown(cx),
            MaybeTlsStream::Tls { io, .. } => Pin::new(io.as_mut()).poll_shutdown(cx),
        }
    }
}

impl Connection for MaybeTlsStream {
    fn connected(&self) -> Connected {
        match self {
            MaybeTlsStream::Tls { io, .. } => {
                let (_, conn) = io.inner().get_ref();
                if conn.alpn_protocol() == Some(b"h2") {
                    Connected::new().negotiated_h2()
                } else {
                    Connected::new()
                }
            }
            MaybeTlsStream::Plain { .. } => Connected::new(),
        }
    }
}

#[derive(Clone)]
pub struct PlainOrTlsConnector {
    tls: TlsConnector,
    monitor: Option<Arc<SocketMonitor>>,
}

impl PlainOrTlsConnector {
    pub fn new(monitor: Option<Arc<SocketMonitor>>) -> Self {
        Self::new_with_alpn(monitor, vec![b"http/1.1".to_vec()])
    }

    pub fn new_h2(monitor: Option<Arc<SocketMonitor>>) -> Self {
        Self::new_with_alpn(monitor, vec![b"h2".to_vec()])
    }

    fn new_with_alpn(monitor: Option<Arc<SocketMonitor>>, alpn: Vec<Vec<u8>>) -> Self {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut cfg = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("valid default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
        cfg.alpn_protocols = alpn;
        Self {
            tls: TlsConnector::from(Arc::new(cfg)),
            monitor,
        }
    }
}

impl Default for PlainOrTlsConnector {
    fn default() -> Self {
        Self::new(None)
    }
}

struct TrackedFdGuard(Option<Arc<TrackedFd>>);

impl TrackedFdGuard {
    fn take(&mut self) -> Option<Arc<TrackedFd>> {
        self.0.take()
    }
}

impl Drop for TrackedFdGuard {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            t.invalidate();
        }
    }
}

impl tower_service::Service<Uri> for PlainOrTlsConnector {
    type Response = MaybeTlsStream;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let tls = self.tls.clone();
        let monitor = self.monitor.clone();
        Box::pin(async move {
            let is_https = dst.scheme_str() == Some("https");
            let host = dst
                .host()
                .ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing host")
                })?
                .to_string();
            let port = dst.port_u16().unwrap_or(if is_https { 443 } else { 80 });
            let tcp = tokio::time::timeout(
                Duration::from_secs(10),
                TcpStream::connect((host.as_str(), port)),
            )
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "origin tcp connect timeout")
            })??;
            let _ = tcp.set_nodelay(true);

            // Guard ensures `TrackedFd::invalidate()` ALWAYS runs before `tcp` drops if
            // `ServerName::try_from`, `tls.connect`, or task cancellation aborts handshake.
            let mut tracked_guard = TrackedFdGuard(monitor.as_ref().map(|mon| {
                let is_ipv6 = tcp.peer_addr().map(|a| a.is_ipv6()).unwrap_or(false);
                #[cfg(unix)]
                let fd = {
                    use std::os::unix::io::AsRawFd;
                    tcp.as_raw_fd()
                };
                #[cfg(not(unix))]
                let fd = -1;
                mon.register_socket(fd, is_ipv6)
            }));

            if is_https {
                let server_name = ServerName::try_from(host)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
                let tls_stream =
                    tokio::time::timeout(Duration::from_secs(10), tls.connect(server_name, tcp))
                        .await
                        .map_err(|_| {
                            std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "origin tls handshake timeout",
                            )
                        })??;
                Ok(MaybeTlsStream::Tls {
                    io: Box::new(TokioIo::new(tls_stream)),
                    tracked: tracked_guard.take(),
                })
            } else {
                Ok(MaybeTlsStream::Plain {
                    io: TokioIo::new(tcp),
                    tracked: tracked_guard.take(),
                })
            }
        })
    }
}

pub type OriginHttpClient = Client<PlainOrTlsConnector, BoxedBody>;

pub fn build_origin_client() -> OriginHttpClient {
    build_monitored_origin_client(None)
}

pub fn build_monitored_origin_client(monitor: Option<Arc<SocketMonitor>>) -> OriginHttpClient {
    Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(128)
        .http1_title_case_headers(false)
        .build(PlainOrTlsConnector::new(monitor))
}

/// Persistent HTTP/2 (`origin-link` H2) multiplexed client with HPACK header compression,
/// 256 KiB header-list budget, strict `h2` ALPN, and periodic HTTP/2 PING keepalive frames.
pub fn build_h2_origin_client(monitor: Option<Arc<SocketMonitor>>) -> OriginHttpClient {
    Client::builder(TokioExecutor::new())
        .timer(TokioTimer::new())
        .pool_timer(TokioTimer::new())
        .pool_idle_timeout(Duration::from_secs(120))
        .http2_only(true)
        .http2_max_header_list_size(256 * 1024)
        .http2_keep_alive_interval(Some(Duration::from_secs(15)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .build(PlainOrTlsConnector::new_h2(monitor))
}
