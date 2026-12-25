use std::net::SocketAddr;
use std::sync::Arc;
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
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tracing::{debug, error, info, warn};
use vg_cache::{OriginBaseCache, OriginBlobCache};
use vg_codec::{CodecError, ZstdPool, reassemble_body, strip_blobs};
use vg_proto::auth::now_unix_secs;
use vg_proto::capabilities::CAPABILITIES_PATH;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_AUTH, X_VG_BASE_SHA256, X_VG_BLOBS, X_VG_BODY_SHA256,
    X_VG_MISSING_BLOBS, X_VG_NEW_BLOBS, X_VG_NODE_ID, X_VG_REQ_ID, X_VG_RESP_PREF, X_VG_RETRY,
    X_VG_SKEL_SHA256,
};
use vg_proto::{
    BlobSpan, Capabilities, OriginConfig, RespEncoding, RespPref, RetryReason, VgEncoding,
    compute_sha256, decode_blob_spans, decode_sha256_hex, encode_ack_blobs, encode_missing_blobs,
    encode_sha256_hex, strip_vg_headers, tenant_scope_from_headers, verify_auth,
};
use vg_sse::{BoxedBody, StreamTransform, TransformBody, boxed_full, boxed_incoming};

use crate::http_client::{UpstreamHttpClient, build_upstream_client};
use crate::router::OriginRouter;
use crate::tls::build_tls_acceptor;

const OFFLOAD_THRESHOLD_BYTES: usize = 64 * 1024;

pub struct OriginState {
    pub config: OriginConfig,
    pub base_cache: Arc<OriginBaseCache>,
    pub blob_cache: Arc<OriginBlobCache>,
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
        let zstd_pool = ZstdPool::new(1, config.origin.decompress_concurrency.max(1), 24, 5000);
        let router = OriginRouter::from_config(&config)?;
        let client = build_upstream_client();
        let capabilities = Capabilities::default_m1_origin(max_decompressed_bytes);

        Ok(Arc::new(Self {
            config,
            base_cache,
            blob_cache,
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
    pub state: Arc<OriginState>,
    listener: TcpListener,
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
        Ok(Self {
            local_addr,
            state,
            listener,
        })
    }

    pub async fn serve(self) -> anyhow::Result<()> {
        let tls_acceptor = match (
            &self.state.config.origin.tls_cert_path,
            &self.state.config.origin.tls_key_path,
        ) {
            (Some(cert), Some(key)) => Some(build_tls_acceptor(cert, key)?),
            _ => None,
        };

        info!(
            addr = %self.local_addr,
            tls = tls_acceptor.is_some(),
            default_upstream = %self.state.config.origin.default_upstream,
            "VeloGate Origin listening"
        );

        loop {
            let (stream, peer) = self.listener.accept().await?;
            let _ = stream.set_nodelay(true);
            let state = Arc::clone(&self.state);
            let tls = tls_acceptor.clone();

            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let st = Arc::clone(&state);
                    async move { Ok::<_, std::convert::Infallible>(handle_request(st, req).await) }
                });

                let res = if let Some(acceptor) = tls {
                    match acceptor.accept(stream).await {
                        Ok(tls_stream) => {
                            http1::Builder::new()
                                .keep_alive(true)
                                .serve_connection(TokioIo::new(tls_stream), svc)
                                .await
                        }
                        Err(e) => {
                            warn!(%peer, error = %e, "Origin TLS handshake failed");
                            return;
                        }
                    }
                } else {
                    http1::Builder::new()
                        .keep_alive(true)
                        .serve_connection(TokioIo::new(stream), svc)
                        .await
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
    server.serve().await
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

    let upstream_body: BoxedBody = match vg_encoding {
        None => {
            // Passthrough path (small requests, GETs, or client already-compressed payloads).
            strip_vg_headers(&mut parts.headers);
            boxed_incoming(incoming_body)
        }
        Some(enc) => {
            match decode_and_verify(&state, tenant_scope, enc, &parts.headers, incoming_body).await
            {
                Ok(decoded) => {
                    acked_base = decoded.acked_base;
                    acked_blobs = decoded.acked_blobs;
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

    build_return_response(upstream_resp, &resp_pref, acked_base, &acked_blobs)
}

struct DecodedRequest {
    full_body: Bytes,
    acked_base: Option<[u8; 32]>,
    acked_blobs: Vec<[u8; 32]>,
}

async fn decode_and_verify(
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

    let base_bytes = if enc.has_delta() {
        let base_hex = headers
            .get(X_VG_BASE_SHA256)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| simple_response(StatusCode::BAD_REQUEST, "missing X-VG-Base-SHA256"))?;
        let base_sha = decode_sha256_hex(base_hex)
            .map_err(|e| simple_response(StatusCode::BAD_REQUEST, &e.to_string()))?;
        match state.base_cache.get(tenant_scope, base_sha) {
            Some(b) => Some(b),
            None => return Err(conflict_response(RetryReason::MissingBase, None)),
        }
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
        return Err(conflict_response(
            RetryReason::MissingBlob,
            Some(&missing_indices),
        ));
    }

    let new_blob_hints: Vec<BlobSpan> = headers
        .get(X_VG_NEW_BLOBS)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| decode_blob_spans(s).ok())
        .unwrap_or_default();

    // Collect wire body with strict upper bound.
    let wire_bytes = collect_bounded(body, state.max_decompressed_bytes + 1024 * 1024).await?;

    let pool = Arc::clone(&state.zstd_pool);
    let max_out = state.max_decompressed_bytes;
    let decode_task = move || -> Result<(Bytes, Bytes), Response<BoxedBody>> {
        let wire_plain = if enc.has_zstd() {
            pool.decompress_sync(&wire_bytes, base_bytes.as_deref(), max_out)
                .map_err(|e| match e {
                    CodecError::DecompressionBomb(_) | CodecError::PayloadTooLarge { .. } => {
                        simple_response(StatusCode::PAYLOAD_TOO_LARGE, &msg_of(e))
                    }
                    other => {
                        warn!(error = %other, "Origin zstd decode failed, requesting retry");
                        conflict_response(RetryReason::HashMismatch, None)
                    }
                })?
        } else {
            if wire_bytes.len() > max_out {
                return Err(simple_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "skeleton exceeds max_decompressed_bytes",
                ));
            }
            wire_bytes
        };

        if let Some(skel_sha) = expected_skel_sha
            && compute_sha256(&wire_plain) != skel_sha
        {
            return Err(conflict_response(RetryReason::HashMismatch, None));
        }

        let full_body = if enc.has_skeleton() {
            reassemble_body(&wire_plain, &fetched_blobs, max_out).map_err(|e| match e {
                CodecError::PayloadTooLarge { .. } => {
                    simple_response(StatusCode::PAYLOAD_TOO_LARGE, &e.to_string())
                }
                other => {
                    warn!(error = %other, "Origin blob reassembly failed");
                    conflict_response(RetryReason::HashMismatch, None)
                }
            })?
        } else {
            wire_plain.clone()
        };

        // Mandatory L3 end-to-end byte-exact SHA-256 verification.
        if compute_sha256(&full_body) != expected_body_sha {
            warn!("Origin full-body SHA-256 mismatch — blocking upstream forward");
            return Err(conflict_response(RetryReason::HashMismatch, None));
        }

        Ok((wire_plain, full_body))
    };

    let (wire_plain, full_body) = if enc.has_zstd() {
        let _permit = state
            .zstd_pool
            .acquire_decompress_slot()
            .await
            .map_err(|e| simple_response(StatusCode::SERVICE_UNAVAILABLE, &e.to_string()))?;
        tokio::task::spawn_blocking(decode_task)
            .await
            .map_err(|e| simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))??
    } else {
        decode_task()?
    };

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

fn build_return_response(
    upstream_resp: Response<Incoming>,
    resp_pref: &RespPref,
    acked_base: Option<[u8; 32]>,
    acked_blobs: &[[u8; 32]],
) -> Response<BoxedBody> {
    let (mut parts, incoming) = upstream_resp.into_parts();
    // Always speak HTTP/1.1 on the Edge<->Origin link so an upstream HTTP/1.0 response
    // cannot force EOF-close teardown of persistent cross-ocean Keep-Alive sockets.
    parts.version = http::Version::HTTP_11;
    strip_hop_by_hop(&mut parts.headers);
    strip_vg_headers(&mut parts.headers);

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

    let already_encoded = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"));

    let status_allows_body = !parts.status.is_informational()
        && parts.status != StatusCode::NO_CONTENT
        && parts.status != StatusCode::NOT_MODIFIED;

    let boxed = boxed_incoming(incoming);
    if already_encoded || !status_allows_body {
        return Response::from_parts(parts, boxed);
    }

    match resp_pref.encoding {
        RespEncoding::Raw => Response::from_parts(parts, boxed),
        RespEncoding::Gzip(level) | RespEncoding::Br(level) => {
            // M1 safe baseline: Gzip level 1 + Z_SYNC_FLUSH (Br whitelist lands in M3).
            parts.headers.remove(CONTENT_LENGTH);
            parts
                .headers
                .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            Response::from_parts(
                parts,
                TransformBody::wrap(boxed, StreamTransform::gzip_encode(level)),
            )
        }
        RespEncoding::Zstd(level) => match StreamTransform::zstd_encode(level as i32) {
            Ok(transform) => {
                parts.headers.remove(CONTENT_LENGTH);
                parts
                    .headers
                    .insert(CONTENT_ENCODING, HeaderValue::from_static("zstd"));
                Response::from_parts(parts, TransformBody::wrap(boxed, transform))
            }
            Err(e) => {
                warn!(error = %e, "Failed to init streaming zstd encoder, falling back to raw");
                Response::from_parts(parts, boxed)
            }
        },
    }
}

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    headers.remove(CONNECTION);
    headers.remove(TRANSFER_ENCODING);
    headers.remove("keep-alive");
    headers.remove("proxy-authenticate");
    headers.remove("proxy-authorization");
    headers.remove("te");
    headers.remove("trailers");
    headers.remove("upgrade");
}

fn conflict_response(reason: RetryReason, missing_blobs: Option<&[usize]>) -> Response<BoxedBody> {
    let mut builder = Response::builder()
        .status(StatusCode::CONFLICT)
        .header(X_VG_RETRY, reason.as_str());
    if let Some(indices) = missing_blobs {
        builder = builder.header(X_VG_MISSING_BLOBS, encode_missing_blobs(indices));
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

#[allow(dead_code)]
const _OFFLOAD_GUARD: usize = OFFLOAD_THRESHOLD_BYTES;
