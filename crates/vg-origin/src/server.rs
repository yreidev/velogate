use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use http::header::{
    ACCEPT_ENCODING, CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HOST,
    TRANSFER_ENCODING,
};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto as hyper_auto;
use tokio::net::TcpListener;
use tracing::{debug, error, info, warn};
use vg_cache::{OriginBaseCache, OriginBlobCache, OriginChunkCache};
use vg_codec::{
    CdcDecodeOutcome, CodecError, ZstdPool, decode_cdc_packet, reassemble_body, strip_blobs,
};
use vg_proto::auth::now_unix_secs;
use vg_proto::capabilities::CAPABILITIES_PATH;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_ACK_CHUNKS, X_VG_AUTH, X_VG_BASE_SHA256, X_VG_BLOBS,
    X_VG_BODY_SHA256, X_VG_MISSING_BLOBS, X_VG_MISSING_CHUNKS, X_VG_NEW_BLOBS, X_VG_NODE_ID,
    X_VG_RAW_DOWN_BYTES, X_VG_REQ_ID, X_VG_RESP_DICT, X_VG_RESP_PREF, X_VG_RETRY, X_VG_SKEL_SHA256,
};
use vg_proto::{
    BlobSpan, Capabilities, HasBlobsHttpReq, HasBlobsHttpResp, ORIGIN_LINK_HAS_BLOBS_PATH,
    OriginConfig, RespEncoding, RespPref, RetryReason, VgEncoding, compute_sha256,
    decode_blob_spans, decode_sha256_hex, encode_ack_blobs, encode_missing_blobs,
    encode_sha256_hex, strip_vg_headers, tenant_scope_from_headers, verify_auth,
};
use vg_sse::{
    BoxedBody, CountingBody, SseCoalesceConfig, SseCoalescerBody, StreamTransform,
    TrailerCounterBody, TransformBody, boxed_full, boxed_incoming, resolve_resp_dict,
};

use crate::http_client::{UpstreamHttpClient, build_upstream_client};
use crate::quic_link::QuicLinkListener;
use crate::router::OriginRouter;
use crate::tls::build_tls_acceptor;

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
                builder.http1().keep_alive(true);
                builder
                    .http2()
                    .timer(TokioTimer::new())
                    .keep_alive_interval(Some(Duration::from_secs(15)));

                let res = if let Some(acceptor) = tls {
                    match acceptor.accept(stream).await {
                        Ok(tls_stream) => {
                            builder
                                .serve_connection(TokioIo::new(tls_stream), svc)
                                .await
                        }
                        Err(e) => {
                            warn!(%peer, error = %e, "Origin TLS handshake failed");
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

fn verify_request_auth(
    state: &OriginState,
    headers: &HeaderMap,
) -> Result<(), Response<BoxedBody>> {
    if state.config.origin.shared_secret.is_empty() {
        return Ok(());
    }
    let Some(auth) = headers.get(X_VG_AUTH).and_then(|v| v.to_str().ok()) else {
        return Err(simple_response(
            StatusCode::UNAUTHORIZED,
            "missing X-VG-Auth",
        ));
    };
    let Some(node_id) = headers.get(X_VG_NODE_ID).and_then(|v| v.to_str().ok()) else {
        return Err(simple_response(
            StatusCode::UNAUTHORIZED,
            "missing X-VG-Node-Id",
        ));
    };
    let Some(req_id) = headers.get(X_VG_REQ_ID).and_then(|v| v.to_str().ok()) else {
        return Err(simple_response(
            StatusCode::UNAUTHORIZED,
            "missing X-VG-Req-Id",
        ));
    };

    verify_auth(
        &state.config.origin.shared_secret,
        node_id,
        req_id,
        auth,
        now_unix_secs(),
        state.config.origin.auth_max_skew_secs,
    )
    .map_err(|e| simple_response(StatusCode::UNAUTHORIZED, &e.to_string()))
}

async fn handle_request(state: Arc<OriginState>, req: Request<Incoming>) -> Response<BoxedBody> {
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        return json_response(StatusCode::OK, r#"{"status":"ok","role":"origin"}"#);
    }

    if req.method() == Method::GET && req.uri().path() == CAPABILITIES_PATH {
        if let Err(resp) = verify_request_auth(&state, req.headers()) {
            return resp;
        }
        let body = serde_json::to_string(&state.capabilities).unwrap_or_else(|_| "{}".into());
        return json_response(StatusCode::OK, &body);
    }

    if req.method() == Method::POST && req.uri().path() == ORIGIN_LINK_HAS_BLOBS_PATH {
        if let Err(resp) = verify_request_auth(&state, req.headers()) {
            return resp;
        }
        return handle_has_blobs_http(state, req.into_body()).await;
    }

    if let Err(resp) = verify_request_auth(&state, req.headers()) {
        return resp;
    }

    let resp_pref = req
        .headers()
        .get(X_VG_RESP_PREF)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| RespPref::parse(s).ok())
        .unwrap_or_else(RespPref::raw);

    let content_encoding_raw = req
        .headers()
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let vg_encoding = match content_encoding_raw.as_deref() {
        Some(raw) => match VgEncoding::parse_header_value(raw) {
            Ok(enc) => enc,
            Err(e) => {
                warn!(encoding = %raw, "Fail-Closed 415 on unknown x-vg-* encoding");
                return simple_response(StatusCode::UNSUPPORTED_MEDIA_TYPE, &e.to_string());
            }
        },
        None => None,
    };

    let (mut parts, incoming_body) = req.into_parts();
    let tenant_scope = tenant_scope_from_headers(&parts.headers);
    let mut acked_base: Option<[u8; 32]> = None;
    let mut acked_blobs: Vec<[u8; 32]> = Vec::new();
    let mut acked_chunks: Vec<[u8; 32]> = Vec::new();

    let upstream_body: BoxedBody = match vg_encoding {
        None => {
            strip_vg_headers(&mut parts.headers);
            boxed_incoming(incoming_body)
        }
        Some(enc) => {
            match decode_and_verify_http(&state, tenant_scope, enc, &parts.headers, incoming_body)
                .await
            {
                Ok(decoded) => {
                    acked_base = decoded.acked_base;
                    acked_blobs = decoded.acked_blobs;
                    acked_chunks = decoded.acked_chunks;
                    strip_vg_headers(&mut parts.headers);
                    parts.headers.remove(CONTENT_ENCODING);
                    parts.headers.remove(TRANSFER_ENCODING);
                    if let Ok(len_val) = HeaderValue::from_str(&decoded.full_body.len().to_string())
                    {
                        parts.headers.insert(CONTENT_LENGTH, len_val);
                    }
                    boxed_full(decoded.full_body)
                }
                Err(resp) => return resp,
            }
        }
    };

    // Route to matching local AI gateway and rewrite Host if configured.
    let incoming_host = parts
        .headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let resolved = state.router.resolve(incoming_host.as_deref());
    let target_uri = match OriginRouter::build_target_uri(&resolved.base_url, &parts.uri) {
        Ok(u) => u,
        Err(e) => return simple_response(StatusCode::BAD_GATEWAY, &e.to_string()),
    };

    parts.uri = target_uri;
    // Local loopback upstream AI gateway speaks HTTP/1.1 even when Edge->Origin uses HTTP/2.
    parts.version = http::Version::HTTP_11;
    strip_hop_by_hop(&mut parts.headers);
    if let Some(rewrite_host) = resolved.rewrite_host {
        if let Ok(hv) = HeaderValue::from_str(&rewrite_host) {
            parts.headers.insert(HOST, hv);
        }
    } else if !parts.headers.contains_key(HOST)
        && let Some(auth) = resolved.base_url.authority()
        && let Ok(hv) = HeaderValue::from_str(auth.as_str())
    {
        parts.headers.insert(HOST, hv);
    }

    // Request plaintext over loopback from local AI gateway so Origin controls return encoding cleanly.
    parts
        .headers
        .insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

    let upstream_req = Request::from_parts(parts, upstream_body);
    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));
    let upstream_resp =
        match tokio::time::timeout(timeout, state.client.request(upstream_req)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                error!(error = %e, "Origin upstream request failed");
                return simple_response(StatusCode::BAD_GATEWAY, &format!("upstream error: {e}"));
            }
            Err(_) => return simple_response(StatusCode::GATEWAY_TIMEOUT, "upstream timeout"),
        };

    build_return_response(
        upstream_resp,
        &resp_pref,
        acked_base,
        &acked_blobs,
        &acked_chunks,
        true,
    )
    .response
}

async fn handle_has_blobs_http(state: Arc<OriginState>, body: Incoming) -> Response<BoxedBody> {
    let raw = match collect_bounded(body, 256 * 1024).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Ok(req) = serde_json::from_slice::<HasBlobsHttpReq>(&raw) else {
        return simple_response(StatusCode::BAD_REQUEST, "invalid has-blobs request");
    };
    let Ok(scope_bytes) = hex::decode(req.tenant_scope_hex.trim()) else {
        return simple_response(StatusCode::BAD_REQUEST, "invalid tenant_scope_hex");
    };
    if scope_bytes.len() != 8 {
        return simple_response(StatusCode::BAD_REQUEST, "tenant_scope must be 8 bytes");
    }
    let mut tenant_scope = [0u8; 8];
    tenant_scope.copy_from_slice(&scope_bytes);

    let present: Vec<bool> = req
        .hashes_hex
        .iter()
        .map(|h| {
            decode_sha256_hex(h)
                .map(|sha| state.blob_cache.get(tenant_scope, sha).is_some())
                .unwrap_or(false)
        })
        .collect();
    let json = serde_json::to_string(&HasBlobsHttpResp { present }).unwrap_or_else(|_| "{}".into());
    json_response(StatusCode::OK, &json)
}

pub(crate) struct DecodeInput {
    pub enc: VgEncoding,
    pub tenant_scope: [u8; 8],
    pub expected_body_sha: [u8; 32],
    pub expected_skel_sha: Option<[u8; 32]>,
    pub base_sha: Option<[u8; 32]>,
    pub stripped_spans: Vec<BlobSpan>,
    pub new_blob_hints: Vec<BlobSpan>,
    pub wire_bytes: Bytes,
}

pub(crate) struct DecodedRequest {
    pub full_body: Bytes,
    pub acked_base: Option<[u8; 32]>,
    pub acked_blobs: Vec<[u8; 32]>,
    pub acked_chunks: Vec<[u8; 32]>,
}

pub(crate) enum DecodeRejection {
    Conflict {
        reason: RetryReason,
        missing_indices: Vec<usize>,
    },
    Http {
        status: StatusCode,
        message: String,
    },
}

async fn decode_and_verify_http(
    state: &Arc<OriginState>,
    tenant_scope: [u8; 8],
    enc: VgEncoding,
    headers: &HeaderMap,
    body: Incoming,
) -> Result<DecodedRequest, Response<BoxedBody>> {
    let expected_body_sha = headers
        .get(X_VG_BODY_SHA256)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| simple_response(StatusCode::BAD_REQUEST, "missing X-VG-Body-SHA256"))
        .and_then(|s| {
            decode_sha256_hex(s)
                .map_err(|e| simple_response(StatusCode::BAD_REQUEST, &e.to_string()))
        })?;

    let expected_skel_sha = if enc.has_skeleton() {
        let s = headers
            .get(X_VG_SKEL_SHA256)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| simple_response(StatusCode::BAD_REQUEST, "missing X-VG-Skel-SHA256"))?;
        Some(
            decode_sha256_hex(s)
                .map_err(|e| simple_response(StatusCode::BAD_REQUEST, &e.to_string()))?,
        )
    } else {
        None
    };

    let base_sha = if enc.has_delta() {
        let base_hex = headers
            .get(X_VG_BASE_SHA256)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| simple_response(StatusCode::BAD_REQUEST, "missing X-VG-Base-SHA256"))?;
        Some(
            decode_sha256_hex(base_hex)
                .map_err(|e| simple_response(StatusCode::BAD_REQUEST, &e.to_string()))?,
        )
    } else {
        None
    };

    let stripped_spans: Vec<BlobSpan> = if enc.has_skeleton() {
        let raw = headers
            .get(X_VG_BLOBS)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| simple_response(StatusCode::BAD_REQUEST, "missing X-VG-Blobs"))?;
        decode_blob_spans(raw)
            .map_err(|e| simple_response(StatusCode::BAD_REQUEST, &e.to_string()))?
    } else {
        Vec::new()
    };

    let new_blob_hints: Vec<BlobSpan> = headers
        .get(X_VG_NEW_BLOBS)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| decode_blob_spans(s).ok())
        .unwrap_or_default();

    let wire_bytes = collect_bounded(body, state.max_decompressed_bytes + 2 * 1024 * 1024).await?;

    let input = DecodeInput {
        enc,
        tenant_scope,
        expected_body_sha,
        expected_skel_sha,
        base_sha,
        stripped_spans,
        new_blob_hints,
        wire_bytes,
    };

    decode_vg_payload(state, input)
        .await
        .map_err(|rej| match rej {
            DecodeRejection::Conflict {
                reason,
                missing_indices,
            } => {
                let opt = if missing_indices.is_empty() {
                    None
                } else {
                    Some(missing_indices.as_slice())
                };
                conflict_response(reason, opt)
            }
            DecodeRejection::Http { status, message } => simple_response(status, &message),
        })
}

pub(crate) async fn decode_vg_payload(
    state: &Arc<OriginState>,
    input: DecodeInput,
) -> Result<DecodedRequest, DecodeRejection> {
    let DecodeInput {
        enc,
        tenant_scope,
        expected_body_sha,
        expected_skel_sha,
        base_sha,
        stripped_spans,
        new_blob_hints,
        wire_bytes,
    } = input;

    let base_bytes = if enc.has_delta() {
        let Some(sha) = base_sha else {
            return Err(DecodeRejection::Http {
                status: StatusCode::BAD_REQUEST,
                message: "missing base_sha256".into(),
            });
        };
        match state.base_cache.get(tenant_scope, sha) {
            Some(b) => Some(b),
            None => {
                return Err(DecodeRejection::Conflict {
                    reason: RetryReason::MissingBase,
                    missing_indices: Vec::new(),
                });
            }
        }
    } else {
        None
    };

    let mut fetched_blobs: Vec<(BlobSpan, Bytes)> = Vec::with_capacity(stripped_spans.len());
    let mut missing_indices: Vec<usize> = Vec::new();
    for (idx, span) in stripped_spans.iter().enumerate() {
        if let Some(blob_data) = state.blob_cache.get(tenant_scope, span.sha256) {
            fetched_blobs.push((*span, blob_data));
        } else {
            missing_indices.push(idx);
        }
    }
    if !missing_indices.is_empty() {
        return Err(DecodeRejection::Conflict {
            reason: RetryReason::MissingBlob,
            missing_indices,
        });
    }

    let pool = Arc::clone(&state.zstd_pool);
    let chunk_cache = Arc::clone(&state.chunk_cache);
    let max_out = state.max_decompressed_bytes;

    type DecodeTaskOutput = (Bytes, Bytes, Vec<([u8; 32], Bytes)>);
    let decode_task = move || -> Result<DecodeTaskOutput, DecodeRejection> {
        let zstd_decoded = if enc.has_zstd() {
            // For CDC packets, the postcard manifest + inline data can slightly exceed raw body
            // only by small header overhead (~0.5%). Allow +2 MiB headroom on the packet buffer.
            let zstd_limit = if enc.has_cdc() {
                max_out.saturating_add(2 * 1024 * 1024)
            } else {
                max_out
            };
            pool.decompress_sync(&wire_bytes, base_bytes.as_deref(), zstd_limit)
                .map_err(|e| match e {
                    CodecError::DecompressionBomb(_) | CodecError::PayloadTooLarge { .. } => {
                        DecodeRejection::Http {
                            status: StatusCode::PAYLOAD_TOO_LARGE,
                            message: msg_of(e),
                        }
                    }
                    other => {
                        warn!(error = %other, "Origin zstd decode failed, requesting retry");
                        DecodeRejection::Conflict {
                            reason: RetryReason::HashMismatch,
                            missing_indices: Vec::new(),
                        }
                    }
                })?
        } else {
            if wire_bytes.len() > max_out {
                return Err(DecodeRejection::Http {
                    status: StatusCode::PAYLOAD_TOO_LARGE,
                    message: "skeleton exceeds max_decompressed_bytes".into(),
                });
            }
            wire_bytes
        };

        let (wire_plain, new_chunks) = if enc.has_cdc() {
            match decode_cdc_packet(&zstd_decoded, max_out, |sha| {
                chunk_cache.get(tenant_scope, *sha)
            }) {
                Ok(CdcDecodeOutcome::Reassembled { body, new_chunks }) => (body, new_chunks),
                Ok(CdcDecodeOutcome::MissingChunks(missing)) => {
                    return Err(DecodeRejection::Conflict {
                        reason: RetryReason::MissingChunk,
                        missing_indices: missing,
                    });
                }
                Err(CodecError::PayloadTooLarge { .. }) => {
                    return Err(DecodeRejection::Http {
                        status: StatusCode::PAYLOAD_TOO_LARGE,
                        message: "cdc body exceeds max_decompressed_bytes".into(),
                    });
                }
                Err(other) => {
                    warn!(error = %other, "Origin CDC decode failed");
                    return Err(DecodeRejection::Conflict {
                        reason: RetryReason::HashMismatch,
                        missing_indices: Vec::new(),
                    });
                }
            }
        } else {
            (zstd_decoded, Vec::new())
        };

        if let Some(skel_sha) = expected_skel_sha
            && compute_sha256(&wire_plain) != skel_sha
        {
            return Err(DecodeRejection::Conflict {
                reason: RetryReason::HashMismatch,
                missing_indices: Vec::new(),
            });
        }

        let full_body = if enc.has_skeleton() {
            reassemble_body(&wire_plain, &fetched_blobs, max_out).map_err(|e| match e {
                CodecError::PayloadTooLarge { .. } => DecodeRejection::Http {
                    status: StatusCode::PAYLOAD_TOO_LARGE,
                    message: e.to_string(),
                },
                other => {
                    warn!(error = %other, "Origin blob reassembly failed");
                    DecodeRejection::Conflict {
                        reason: RetryReason::HashMismatch,
                        missing_indices: Vec::new(),
                    }
                }
            })?
        } else {
            wire_plain.clone()
        };

        // Mandatory L3 end-to-end byte-exact SHA-256 verification.
        if compute_sha256(&full_body) != expected_body_sha {
            warn!("Origin full-body SHA-256 mismatch — blocking upstream forward");
            return Err(DecodeRejection::Conflict {
                reason: RetryReason::HashMismatch,
                missing_indices: Vec::new(),
            });
        }

        Ok((wire_plain, full_body, new_chunks))
    };

    let (wire_plain, full_body, new_chunks) = if enc.has_zstd() {
        let _permit = state
            .zstd_pool
            .acquire_decompress_slot()
            .await
            .map_err(|e| DecodeRejection::Http {
                status: StatusCode::SERVICE_UNAVAILABLE,
                message: e.to_string(),
            })?;
        tokio::task::spawn_blocking(decode_task)
            .await
            .map_err(|e| DecodeRejection::Http {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })??
    } else {
        decode_task()?
    };

    // Persist newly received FastCDC chunks into OriginChunkCache.
    let mut acked_chunks = Vec::with_capacity(new_chunks.len());
    for (sha, bytes) in new_chunks {
        state.chunk_cache.insert(tenant_scope, sha, bytes);
        acked_chunks.push(sha);
    }

    // Verify and cache inline new blobs (`X-VG-New-Blobs`), then align canonical skeleton in BaseCache.
    let mut acked_blobs = Vec::new();
    let mut valid_new_spans = Vec::new();
    for span in new_blob_hints {
        if let Some(end) = span.offset.checked_add(span.len)
            && end <= full_body.len()
        {
            let slice = full_body.slice(span.offset..end);
            if compute_sha256(&slice) == span.sha256 {
                state.blob_cache.insert(tenant_scope, span.sha256, slice);
                acked_blobs.push(span.sha256);
                valid_new_spans.push(span);
            }
        }
    }

    let (canonical_skel, canonical_sha) = if valid_new_spans.is_empty() {
        let h = compute_sha256(&wire_plain);
        (wire_plain, h)
    } else {
        let mut all_spans = stripped_spans;
        all_spans.extend(valid_new_spans);
        all_spans.sort_by_key(|s| s.offset);
        match strip_blobs(&full_body, &all_spans) {
            Ok(skel) => {
                let h = compute_sha256(&skel);
                (skel, h)
            }
            Err(_) => {
                let h = compute_sha256(&wire_plain);
                (wire_plain, h)
            }
        }
    };

    state
        .base_cache
        .insert(tenant_scope, canonical_sha, canonical_skel);

    Ok(DecodedRequest {
        full_body,
        acked_base: Some(canonical_sha),
        acked_blobs,
        acked_chunks,
    })
}

fn msg_of(err: CodecError) -> String {
    err.to_string()
}

async fn collect_bounded(mut body: Incoming, limit: usize) -> Result<Bytes, Response<BoxedBody>> {
    let mut buf = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| {
            simple_response(StatusCode::BAD_REQUEST, &format!("body read error: {e}"))
        })?;
        if let Ok(data) = frame.into_data() {
            if buf.len().saturating_add(data.len()) > limit {
                return Err(simple_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request body exceeds max_decompressed_bytes",
                ));
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(Bytes::from(buf))
}

pub(crate) struct BuiltReturnResponse {
    pub response: Response<BoxedBody>,
    pub raw_down_counter: Arc<AtomicU64>,
    pub compressed_by_origin: bool,
    pub raw_down_in_header: bool,
}

pub(crate) fn build_return_response(
    upstream_resp: Response<Incoming>,
    resp_pref: &RespPref,
    acked_base: Option<[u8; 32]>,
    acked_blobs: &[[u8; 32]],
    acked_chunks: &[[u8; 32]],
    emit_http_trailer: bool,
) -> BuiltReturnResponse {
    let (mut parts, incoming) = upstream_resp.into_parts();
    // Upgrade any upstream HTTP/1.0 response to HTTP/1.1 so it cannot force EOF-close teardown
    // of persistent cross-ocean Keep-Alive sockets, while preserving HTTP/2 when active.
    if parts.version == http::Version::HTTP_10 {
        parts.version = http::Version::HTTP_11;
    }
    strip_hop_by_hop(&mut parts.headers);
    strip_vg_headers(&mut parts.headers);

    let orig_content_length = parts
        .headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    if let Some(base_sha) = acked_base
        && let Ok(hv) = HeaderValue::from_str(&encode_sha256_hex(&base_sha))
    {
        parts.headers.insert(X_VG_ACK_BASE, hv);
    }
    if !acked_blobs.is_empty()
        && let Ok(hv) = HeaderValue::from_str(&encode_ack_blobs(acked_blobs))
    {
        parts.headers.insert(X_VG_ACK_BLOBS, hv);
    }
    if !acked_chunks.is_empty()
        && let Ok(hv) = HeaderValue::from_str(&encode_ack_blobs(acked_chunks))
    {
        parts.headers.insert(X_VG_ACK_CHUNKS, hv);
    }

    let already_encoded = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"));

    let status_allows_body = !parts.status.is_informational()
        && parts.status != StatusCode::NO_CONTENT
        && parts.status != StatusCode::NOT_MODIFIED;

    let is_sse = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));

    let mut boxed = boxed_incoming(incoming);
    let raw_down_counter = Arc::new(AtomicU64::new(0));

    // M3 SSE micro-batching coalescer + heartbeat throttling BEFORE streaming compression.
    if is_sse
        && !already_encoded
        && status_allows_body
        && let Some((delay_ms, max_bytes)) = resp_pref.batch
        && delay_ms > 0
    {
        boxed = SseCoalescerBody::wrap(
            boxed,
            SseCoalesceConfig {
                max_delay_ms: delay_ms,
                max_bytes,
                keepalive_min_interval_secs: 15,
            },
        );
    }

    if already_encoded || !status_allows_body || matches!(resp_pref.encoding, RespEncoding::Raw) {
        return BuiltReturnResponse {
            response: Response::from_parts(parts, boxed),
            raw_down_counter,
            compressed_by_origin: false,
            raw_down_in_header: false,
        };
    }

    let wrap_encoded = |parts: &mut http::response::Parts,
                        plain: BoxedBody,
                        transform: StreamTransform,
                        raw_counter: &Arc<AtomicU64>|
     -> (BoxedBody, bool) {
        let mut raw_in_header = false;
        if let Some(cl) = orig_content_length
            && cl > 0
            && let Ok(hv) = HeaderValue::from_str(&cl.to_string())
        {
            parts.headers.insert(X_VG_RAW_DOWN_BYTES, hv);
            raw_in_header = true;
        }
        let counted_plain = CountingBody::wrap(plain, Arc::clone(raw_counter));
        let encoded = TransformBody::wrap(counted_plain, transform);
        let out = if emit_http_trailer && !raw_in_header {
            parts.headers.insert(
                http::header::TRAILER,
                HeaderValue::from_static(X_VG_RAW_DOWN_BYTES),
            );
            TrailerCounterBody::wrap(encoded, Arc::clone(raw_counter), X_VG_RAW_DOWN_BYTES)
        } else {
            encoded
        };
        (out, raw_in_header)
    };

    match resp_pref.encoding {
        RespEncoding::Raw => unreachable!(),
        RespEncoding::Gzip(level) => {
            parts.headers.remove(CONTENT_LENGTH);
            parts
                .headers
                .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            let (body, raw_in_header) = wrap_encoded(
                &mut parts,
                boxed,
                StreamTransform::gzip_encode(level),
                &raw_down_counter,
            );
            BuiltReturnResponse {
                response: Response::from_parts(parts, body),
                raw_down_counter,
                compressed_by_origin: true,
                raw_down_in_header: raw_in_header,
            }
        }
        RespEncoding::Br(level) => {
            parts.headers.remove(CONTENT_LENGTH);
            parts
                .headers
                .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
            let (body, raw_in_header) = wrap_encoded(
                &mut parts,
                boxed,
                StreamTransform::brotli_encode(level),
                &raw_down_counter,
            );
            BuiltReturnResponse {
                response: Response::from_parts(parts, body),
                raw_down_counter,
                compressed_by_origin: true,
                raw_down_in_header: raw_in_header,
            }
        }
        RespEncoding::Zstd(level) => {
            let resolved_dict = resp_pref
                .dict
                .as_deref()
                .and_then(|id| resolve_resp_dict(id).map(|bytes| (id, bytes)));
            let transform_res = match resolved_dict {
                Some((_, dict_bytes)) => {
                    StreamTransform::zstd_encode_with_dict(level as i32, Some(dict_bytes))
                }
                None => StreamTransform::zstd_encode(level as i32),
            };
            match transform_res {
                Ok(transform) => {
                    parts.headers.remove(CONTENT_LENGTH);
                    parts
                        .headers
                        .insert(CONTENT_ENCODING, HeaderValue::from_static("zstd"));
                    if let Some((dict_id, _)) = resolved_dict
                        && let Ok(hv) = HeaderValue::from_str(dict_id)
                    {
                        parts.headers.insert(X_VG_RESP_DICT, hv);
                    }
                    let (body, raw_in_header) =
                        wrap_encoded(&mut parts, boxed, transform, &raw_down_counter);
                    BuiltReturnResponse {
                        response: Response::from_parts(parts, body),
                        raw_down_counter,
                        compressed_by_origin: true,
                        raw_down_in_header: raw_in_header,
                    }
                }
                Err(e) => {
                    warn!(error = %e, "Failed to init streaming zstd encoder, falling back to raw");
                    BuiltReturnResponse {
                        response: Response::from_parts(parts, boxed),
                        raw_down_counter,
                        compressed_by_origin: false,
                        raw_down_in_header: false,
                    }
                }
            }
        }
    }
}

pub(crate) fn strip_hop_by_hop(headers: &mut HeaderMap) {
    headers.remove(CONNECTION);
    headers.remove(TRANSFER_ENCODING);
    headers.remove("keep-alive");
    headers.remove("proxy-authenticate");
    headers.remove("proxy-authorization");
    headers.remove("te");
    headers.remove("trailers");
    headers.remove("upgrade");
}

fn conflict_response(
    reason: RetryReason,
    missing_indices: Option<&[usize]>,
) -> Response<BoxedBody> {
    let mut builder = Response::builder()
        .status(StatusCode::CONFLICT)
        .header(X_VG_RETRY, reason.as_str());
    if let Some(indices) = missing_indices {
        let hdr = match reason {
            RetryReason::MissingChunk => X_VG_MISSING_CHUNKS,
            _ => X_VG_MISSING_BLOBS,
        };
        builder = builder.header(hdr, encode_missing_blobs(indices));
    }
    builder
        .body(boxed_full(Bytes::from_static(b"velogate cache miss")))
        .unwrap()
}

fn simple_response(status: StatusCode, msg: &str) -> Response<BoxedBody> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(boxed_full(Bytes::from(msg.to_string())))
        .unwrap()
}

fn json_response(status: StatusCode, json: &str) -> Response<BoxedBody> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json")
        .body(boxed_full(Bytes::from(json.to_string())))
        .unwrap()
}
