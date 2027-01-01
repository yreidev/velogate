mod decode;
mod handler;
mod return_resp;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use http::header::{CONNECTION, CONTENT_TYPE, TRANSFER_ENCODING};
use http::{HeaderMap, Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto as hyper_auto;
use tokio::net::TcpListener;
use tracing::{debug, info, warn};
use vg_cache::{OriginBaseCache, OriginBlobCache, OriginChunkCache};
use vg_codec::ZstdPool;
use vg_proto::headers::{X_VG_MISSING_BLOBS, X_VG_MISSING_CHUNKS, X_VG_RETRY};
use vg_proto::{Capabilities, OriginConfig, RetryReason, encode_missing_blobs};
use vg_sse::{BoxedBody, boxed_full};

use crate::http_client::{UpstreamHttpClient, build_upstream_client};
use crate::quic_link::QuicLinkListener;
use crate::router::OriginRouter;
use crate::tls::build_tls_acceptor;

use self::handler::handle_request;

pub(crate) use self::decode::{DecodeInput, DecodeRejection, decode_vg_payload};
pub(crate) use self::return_resp::build_return_response;

pub struct OriginState {
    pub config: OriginConfig,
    pub base_cache: Arc<OriginBaseCache>,
    pub blob_cache: Arc<OriginBlobCache>,
    pub chunk_cache: Arc<OriginChunkCache>,
    pub zstd_pool: Arc<ZstdPool>,
    pub router: OriginRouter,
    pub client: UpstreamHttpClient,
    pub capabilities: Capabilities,
    pub max_decompressed_bytes: usize,
}

impl OriginState {
    pub fn new(config: OriginConfig) -> anyhow::Result<Arc<Self>> {
        let max_decompressed_bytes = config.origin.max_decompressed_mb.max(1) * 1024 * 1024;
        let base_cache = OriginBaseCache::new(config.origin.base_cache_mb.max(1) * 1024 * 1024);
        let blob_cache = OriginBlobCache::new(config.origin.blob_cache_mb.max(1) * 1024 * 1024);
        let chunk_cache = OriginChunkCache::new(config.origin.chunk_cache_mb.max(1) * 1024 * 1024);
        let zstd_pool = ZstdPool::new(1, config.origin.decompress_concurrency.max(1), 24, 5000);
        let router = OriginRouter::from_config(&config)?;
        let client = build_upstream_client();
        let capabilities = Capabilities::default_origin(max_decompressed_bytes);

        Ok(Arc::new(Self {
            config,
            base_cache,
            blob_cache,
            chunk_cache,
            zstd_pool,
            router,
            client,
            capabilities,
            max_decompressed_bytes,
        }))
    }
}

pub struct OriginServer {
    pub local_addr: SocketAddr,
    pub quic_local_addr: Option<SocketAddr>,
    pub state: Arc<OriginState>,
    listener: TcpListener,
    quic_listener: Option<QuicLinkListener>,
}

impl OriginServer {
    pub async fn bind(config: OriginConfig) -> anyhow::Result<Self> {
        let state = OriginState::new(config)?;
        let listener = TcpListener::bind(&state.config.origin.listen_addr)
            .await
            .with_context(|| {
                format!(
                    "failed to bind origin on {}",
                    state.config.origin.listen_addr
                )
            })?;
        let local_addr = listener.local_addr()?;

        let quic_listener = match state.config.origin.quic_listen_addr.as_deref() {
            Some(qaddr) if !qaddr.trim().is_empty() => {
                Some(QuicLinkListener::bind(qaddr.trim(), Arc::clone(&state))?)
            }
            _ => None,
        };
        let quic_local_addr = quic_listener.as_ref().map(|q| q.local_addr);

        Ok(Self {
            local_addr,
            quic_local_addr,
            state,
            listener,
            quic_listener,
        })
    }

    pub async fn serve(self) -> anyhow::Result<()> {
        let (_tx, rx) = tokio::sync::oneshot::channel::<()>();
        self.serve_until(rx).await
    }

    pub async fn serve_until(
        self,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> anyhow::Result<()> {
        let tls_acceptor = match (
            &self.state.config.origin.tls_cert_path,
            &self.state.config.origin.tls_key_path,
        ) {
            (Some(cert), Some(key)) => Some(build_tls_acceptor(cert, key)?),
            _ => None,
        };

        let (mut quic_stop_tx, quic_handle) = match self.quic_listener {
            Some(quic) => {
                let (tx, rx) = tokio::sync::oneshot::channel::<()>();
                let h = tokio::spawn(async move {
                    quic.serve_until(rx).await;
                });
                (Some(tx), Some(h))
            }
            None => (None, None),
        };

        info!(
            addr = %self.local_addr,
            quic_addr = ?self.quic_local_addr,
            tls = tls_acceptor.is_some(),
            default_upstream = %self.state.config.origin.default_upstream,
            "VeloGate Origin listening (HTTP/1.1 + H2)"
        );

        let mut conn_tasks = tokio::task::JoinSet::new();

        loop {
            let accept_res = tokio::select! {
                _ = &mut shutdown => {
                    if let Some(tx) = quic_stop_tx.take() {
                        let _ = tx.send(());
                    }
                    if let Some(qh) = quic_handle {
                        let _ = tokio::time::timeout(Duration::from_millis(350), qh).await;
                    }
                    conn_tasks.abort_all();
                    return Ok(());
                }
                res = self.listener.accept() => res,
            };
            let (stream, peer) = accept_res?;
            let _ = stream.set_nodelay(true);
            let state = Arc::clone(&self.state);
            let tls = tls_acceptor.clone();

            while conn_tasks.try_join_next().is_some() {}
            conn_tasks.spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let st = Arc::clone(&state);
                    async move { Ok::<_, std::convert::Infallible>(handle_request(st, req).await) }
                });

                let mut builder = hyper_auto::Builder::new(TokioExecutor::new());
                builder
                    .http1()
                    .keep_alive(true)
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(30));
                builder
                    .http2()
                    .timer(TokioTimer::new())
                    .max_header_list_size(256 * 1024)
                    .keep_alive_interval(Some(Duration::from_secs(15)));

                let res = if let Some(acceptor) = tls {
                    match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream))
                        .await
                    {
                        Ok(Ok(tls_stream)) => {
                            builder
                                .serve_connection(TokioIo::new(tls_stream), svc)
                                .await
                        }
                        Ok(Err(e)) => {
                            warn!(%peer, error = %e, "Origin TLS handshake failed");
                            return;
                        }
                        Err(_) => {
                            warn!(%peer, "Origin TLS handshake timed out");
                            return;
                        }
                    }
                } else {
                    builder.serve_connection(TokioIo::new(stream), svc).await
                };

                if let Err(e) = res {
                    debug!(%peer, error = %e, "Origin connection closed");
                }
            });
        }
    }
}

pub async fn run_origin(config: OriginConfig) -> anyhow::Result<()> {
    let server = OriginServer::bind(config).await?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = sigterm.recv() => {},
                    _ = tokio::signal::ctrl_c() => {},
                }
                let _ = tx.send(());
                return;
            }
        }
        let _ = tokio::signal::ctrl_c().await;
        let _ = tx.send(());
    });
    server.serve_until(rx).await
}

pub(crate) fn strip_hop_by_hop(headers: &mut HeaderMap) {
    // RFC 9110 §7.6.1: strip any headers nominated by the `Connection` header before removing it.
    let nominated: Vec<http::HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .filter_map(|tok| http::HeaderName::from_bytes(tok.trim().as_bytes()).ok())
        .collect();
    for name in nominated {
        headers.remove(&name);
    }
    headers.remove(CONNECTION);
    headers.remove(TRANSFER_ENCODING);
    headers.remove(http::header::TRAILER);
    headers.remove("keep-alive");
    headers.remove("proxy-authenticate");
    headers.remove("proxy-authorization");
    headers.remove("te");
    headers.remove("trailers");
    headers.remove("upgrade");
}

pub(super) fn conflict_response(
    reason: RetryReason,
    missing_indices: Option<&[usize]>,
) -> Response<BoxedBody> {
    let mut resp = Response::new(boxed_full(Bytes::from_static(b"velogate cache miss")));
    *resp.status_mut() = StatusCode::CONFLICT;
    resp.headers_mut()
        .insert(X_VG_RETRY, http::HeaderValue::from_static(reason.as_str()));
    if let Some(indices) = missing_indices {
        let hdr = match reason {
            RetryReason::MissingChunk => X_VG_MISSING_CHUNKS,
            _ => X_VG_MISSING_BLOBS,
        };
        if let Ok(hv) = http::HeaderValue::from_str(&encode_missing_blobs(indices)) {
            resp.headers_mut().insert(hdr, hv);
        }
    }
    resp
}

pub(super) fn simple_response(status: StatusCode, msg: &str) -> Response<BoxedBody> {
    let mut resp = Response::new(boxed_full(Bytes::from(msg.to_string())));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

pub(super) fn json_response(status: StatusCode, json: &str) -> Response<BoxedBody> {
    let mut resp = Response::new(boxed_full(Bytes::from(json.to_string())));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    resp
}

pub(super) fn text_response(
    status: StatusCode,
    content_type: &'static str,
    body: String,
) -> Response<BoxedBody> {
    let mut resp = Response::new(boxed_full(Bytes::from(body)));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_TYPE, http::HeaderValue::from_static(content_type));
    resp
}
