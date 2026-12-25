use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use http::header::{
    CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HOST, TRANSFER_ENCODING,
};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tracing::{debug, error, info, warn};
use ulid::Ulid;
use vg_cache::{EdgeBaseCache, EdgeBlobIndex, SessionKey, extract_session_key};
use vg_codec::{
    BlobScanConfig, BodyStore, BodyWriter, CodecError, CompressOutcome, InflightBudget,
    SkeletonPlan, ZstdPool, partition_and_build_skeletons, scan_blobs,
};
use vg_proto::auth::now_unix_secs;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_AUTH, X_VG_BASE_SHA256, X_VG_BLOBS, X_VG_BODY_SHA256,
    X_VG_MISSING_BLOBS, X_VG_NEW_BLOBS, X_VG_NODE_ID, X_VG_REQ_ID, X_VG_RESP_PREF, X_VG_RETRY,
    X_VG_SKEL_SHA256,
};
use vg_proto::{
    BlobSpan, EdgeConfig, NegotiatedCaps, RetryReason, VgEncoding, compute_sha256,
    decode_ack_blobs, decode_missing_blobs, decode_sha256_hex, encode_blob_spans,
    encode_sha256_hex, sign_auth, strip_vg_headers, tenant_scope_from_headers,
};
use vg_sse::{
    BoxedBody, EdgeReturnAction, ReturnDecision, ReturnPolicyEngine, StreamTransform,
    TransformBody, boxed_full, boxed_incoming,
};

use crate::caps::CapabilityTracker;
use crate::http_client::{OriginHttpClient, build_origin_client};

const OFFLOAD_THRESHOLD_BYTES: usize = 64 * 1024;

#[derive(Debug, Default)]
pub struct EdgeMetrics {
    pub requests_total: AtomicU64,
    pub passthrough_total: AtomicU64,
    pub compressed_total: AtomicU64,
    pub delta_hits: AtomicU64,
    pub blob_strip_hits: AtomicU64,
    pub retry_409_total: AtomicU64,
    pub fallback_415_total: AtomicU64,
    pub queue_bypass_total: AtomicU64,
    pub raw_up_bytes: AtomicU64,
    pub wire_up_bytes: AtomicU64,
}

pub struct EdgeState {
    pub config: EdgeConfig,
    pub origin_uri: Uri,
    pub origin_id: Arc<str>,
    pub base_cache: Arc<EdgeBaseCache>,
    pub blob_index: Arc<EdgeBlobIndex>,
    pub zstd_pool: Arc<ZstdPool>,
    pub inflight_budget: Arc<InflightBudget>,
    pub return_policy: ReturnPolicyEngine,
    pub client: OriginHttpClient,
    pub caps: Arc<CapabilityTracker>,
    pub metrics: Arc<EdgeMetrics>,
}

impl EdgeState {
    pub fn new(config: EdgeConfig) -> anyhow::Result<Arc<Self>> {
        let origin_uri: Uri = config
            .origin
            .url
            .parse()
            .with_context(|| format!("invalid origin.url '{}'", config.origin.url))?;
        let origin_id: Arc<str> = Arc::from(
            config
                .origin
                .id
                .clone()
                .unwrap_or_else(|| config.origin.url.clone()),
        );
        let base_cache = EdgeBaseCache::new(
            config.limits.base_cache_mb.max(1) * 1024 * 1024,
            config.limits.max_bases_per_session,
        );
        let blob_index = EdgeBlobIndex::new(config.limits.blob_index_entries);
        let zstd_pool = ZstdPool::new(
            config.limits.compress_concurrency.max(1),
            1,
            config.limits.max_window_log,
            config.limits.compress_queue_timeout_ms,
        );
        let inflight_budget =
            InflightBudget::new(config.limits.max_inflight_body_mb.max(1) * 1024 * 1024);
        let return_policy = ReturnPolicyEngine::from_config(&config.return_policy)?;
        let client = build_origin_client();
        let caps = CapabilityTracker::new(
            origin_uri.clone(),
            config.node.name.clone(),
            config.origin.shared_secret.clone(),
            client.clone(),
        );

        Ok(Arc::new(Self {
            config,
            origin_uri,
            origin_id,
            base_cache,
            blob_index,
            zstd_pool,
            inflight_budget,
            return_policy,
            client,
            caps,
            metrics: Arc::new(EdgeMetrics::default()),
        }))
    }
}

pub struct EdgeServer {
    pub local_addr: SocketAddr,
    pub state: Arc<EdgeState>,
    listener: TcpListener,
}

impl EdgeServer {
    pub async fn bind(config: EdgeConfig) -> anyhow::Result<Self> {
        let state = EdgeState::new(config)?;
        // Run initial capability probe before accepting traffic so M1/local_agent starts accurately.
        let _ = state.caps.probe_once().await;
        state
            .caps
            .spawn_background_refresh(state.config.origin.capability_refresh_secs);

        let listener = TcpListener::bind(&state.config.listen.addr)
            .await
            .with_context(|| format!("failed to bind edge on {}", state.config.listen.addr))?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            local_addr,
            state,
            listener,
        })
    }

    pub async fn serve(self) -> anyhow::Result<()> {
        info!(
            addr = %self.local_addr,
            origin = %self.state.origin_uri,
            billing_mode = ?self.state.config.node.billing_mode,
            role = ?self.state.config.mode.role,
            "VeloGate Edge listening"
        );

        loop {
            let (stream, peer) = self.listener.accept().await?;
            let _ = stream.set_nodelay(true);
            let state = Arc::clone(&self.state);

            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let st = Arc::clone(&state);
                    async move { Ok::<_, std::convert::Infallible>(handle_request(st, req).await) }
                });
                if let Err(e) = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(stream), svc)
                    .await
                {
                    debug!(%peer, error = %e, "Edge connection closed");
                }
            });
        }
    }
}

pub async fn run_edge(config: EdgeConfig) -> anyhow::Result<()> {
    let server = EdgeServer::bind(config).await?;
    server.serve().await
}

async fn handle_request(state: Arc<EdgeState>, req: Request<Incoming>) -> Response<BoxedBody> {
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        let compat = state.caps.current().protocol_compatible;
        let body = format!(
            r#"{{"status":"ok","role":"edge","billing_mode":"{:?}","protocol_compatible":{compat}}}"#,
            state.config.node.billing_mode
        );
        return json_response(StatusCode::OK, &body);
    }

    state.metrics.requests_total.fetch_add(1, Ordering::Relaxed);

    let (mut parts, incoming) = req.into_parts();

    // L0 mandatory defense-in-depth: strip ALL external `X-VG-*` headers unconditionally.
    strip_vg_headers(&mut parts.headers);
    strip_hop_by_hop(&mut parts.headers);

    let caps = state.caps.current();
    let return_decision = state
        .return_policy
        .decide(state.config.node.billing_mode, &parts.headers);
    let req_id = Ulid::generate().to_string();

    // Fast-path eligibility check (L0).
    let is_write_method = matches!(parts.method, Method::POST | Method::PUT | Method::PATCH);
    let client_has_encoding = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"));

    let min_compress = state.config.limits.min_compress_bytes;
    let known_content_len = parts
        .headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok());

    let skip_compression = !caps.protocol_compatible
        || !is_write_method
        || (client_has_encoding && !state.config.limits.decode_client_encoding)
        || known_content_len.is_some_and(|len| len < min_compress);

    if skip_compression {
        state
            .metrics
            .passthrough_total
            .fetch_add(1, Ordering::Relaxed);
        return forward_passthrough(
            &state,
            parts,
            boxed_incoming(incoming),
            &caps,
            &return_decision,
            &req_id,
        )
        .await;
    }

    // Drain request body into spill-capable `BodyWriter` (handles both known Content-Length and chunked probe).
    let max_body_bytes = if caps.max_decompressed_bytes > 0 {
        caps.max_decompressed_bytes
    } else {
        64 * 1024 * 1024
    };
    let spill_threshold = state.config.limits.spill_threshold_mb.max(1) * 1024 * 1024;
    let spill_dir = state.config.node.state_dir.join("spill");

    let body_store = match read_into_store(
        incoming,
        Arc::clone(&state.inflight_budget),
        spill_dir,
        spill_threshold,
        max_body_bytes,
    )
    .await
    {
        Ok(store) => store,
        Err(CodecError::PayloadTooLarge { .. }) => {
            return simple_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
        }
        Err(e) => {
            return simple_response(
                StatusCode::BAD_REQUEST,
                &format!("failed reading body: {e}"),
            );
        }
    };

    // Chunked streaming probe result: if final body is smaller than `min_compress_bytes`, pass through cleanly.
    if body_store.len() < min_compress {
        state
            .metrics
            .passthrough_total
            .fetch_add(1, Ordering::Relaxed);
        let raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        if let Ok(hv) = HeaderValue::from_str(&raw.len().to_string()) {
            parts.headers.insert(CONTENT_LENGTH, hv);
        }
        return forward_passthrough(
            &state,
            parts,
            boxed_full(raw),
            &caps,
            &return_decision,
            &req_id,
        )
        .await;
    }

    let tenant_scope = tenant_scope_from_headers(&parts.headers);
    let session_key = extract_session_key(
        &parts.headers,
        parts.uri.path(),
        &state.config.limits.session_headers,
    );
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // L1 + L2: Acquire compression slot (backpressure degrades to passthrough on timeout).
    let permit = match state.zstd_pool.acquire_compress_slot().await {
        Ok(p) => p,
        Err(CodecError::QueueTimeout { timeout_ms }) => {
            warn!(
                timeout_ms,
                "Edge compression queue timed out; degrading to passthrough"
            );
            state
                .metrics
                .queue_bypass_total
                .fetch_add(1, Ordering::Relaxed);
            state
                .metrics
                .passthrough_total
                .fetch_add(1, Ordering::Relaxed);
            let raw = match body_store.to_bytes() {
                Ok(b) => b,
                Err(e) => {
                    return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
                }
            };
            if let Ok(hv) = HeaderValue::from_str(&raw.len().to_string()) {
                parts.headers.insert(CONTENT_LENGTH, hv);
            }
            return forward_passthrough(
                &state,
                parts,
                boxed_full(raw),
                &caps,
                &return_decision,
                &req_id,
            )
            .await;
        }
        Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    let raw_bytes = match body_store.to_bytes() {
        Ok(b) => b,
        Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let raw_len = raw_bytes.len();

    let prepared = match prepare_compressed_attempt(
        &state,
        raw_bytes,
        content_type,
        tenant_scope,
        session_key.clone(),
        &caps,
    )
    .await
    {
        Ok(p) => p,
        Err(e) => {
            drop(permit);
            return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
        }
    };
    // Release compression slot immediately BEFORE network I/O to Origin!
    drop(permit);

    state
        .metrics
        .raw_up_bytes
        .fetch_add(raw_len as u64, Ordering::Relaxed);

    let Some(attempt) = prepared.attempt else {
        // Negative compression ratio with no stripped blobs -> pass through raw body cleanly.
        state
            .metrics
            .passthrough_total
            .fetch_add(1, Ordering::Relaxed);
        state
            .metrics
            .wire_up_bytes
            .fetch_add(raw_len as u64, Ordering::Relaxed);
        let raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        if let Ok(hv) = HeaderValue::from_str(&raw.len().to_string()) {
            parts.headers.insert(CONTENT_LENGTH, hv);
        }
        return forward_passthrough(
            &state,
            parts,
            boxed_full(raw),
            &caps,
            &return_decision,
            &req_id,
        )
        .await;
    };

    // First attempt to Origin.
    state
        .metrics
        .compressed_total
        .fetch_add(1, Ordering::Relaxed);
    if attempt.base_sha256.is_some() {
        state.metrics.delta_hits.fetch_add(1, Ordering::Relaxed);
    }
    if !attempt.plan.stripped_spans.is_empty() {
        state
            .metrics
            .blob_strip_hits
            .fetch_add(1, Ordering::Relaxed);
    }
    state
        .metrics
        .wire_up_bytes
        .fetch_add(attempt.wire_payload.len() as u64, Ordering::Relaxed);

    let first_resp = send_vg_request(
        &state,
        &parts,
        &attempt,
        prepared.body_sha256,
        &caps,
        &return_decision,
        &req_id,
    )
    .await;

    let resp = match first_resp {
        Ok(r) => r,
        Err(err_resp) => return err_resp,
    };

    // L3 self-healing on 409 Conflict (max 1 silent retry) or Fail-Closed 415 downgrade (max 1 retry).
    if resp.status() == StatusCode::CONFLICT
        && let Some(retry_reason) = resp
            .headers()
            .get(X_VG_RETRY)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| RetryReason::parse(s).ok())
    {
        state
            .metrics
            .retry_409_total
            .fetch_add(1, Ordering::Relaxed);
        warn!(reason = %retry_reason, req_id = %req_id, "Received 409 Conflict from Origin; self-healing with plain x-vg-zstd retry");

        match retry_reason {
            RetryReason::MissingBase => {
                if let Some(base_sha) = attempt.base_sha256 {
                    state.base_cache.evict(tenant_scope, base_sha);
                }
            }
            RetryReason::MissingBlob => {
                let missing_indices = resp
                    .headers()
                    .get(X_VG_MISSING_BLOBS)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| decode_missing_blobs(s).ok())
                    .unwrap_or_default();
                if missing_indices.is_empty() {
                    for span in &attempt.plan.stripped_spans {
                        state
                            .blob_index
                            .invalidate(&state.origin_id, tenant_scope, span.sha256);
                    }
                } else {
                    for idx in missing_indices {
                        if let Some(span) = attempt.plan.stripped_spans.get(idx) {
                            state.blob_index.invalidate(
                                &state.origin_id,
                                tenant_scope,
                                span.sha256,
                            );
                        }
                    }
                }
            }
            RetryReason::HashMismatch => {
                if let Some(base_sha) = attempt.base_sha256 {
                    state.base_cache.evict(tenant_scope, base_sha);
                }
                for span in &attempt.plan.stripped_spans {
                    state
                        .blob_index
                        .invalidate(&state.origin_id, tenant_scope, span.sha256);
                }
            }
        }

        // Build M1 fallback attempt: whole body plain `x-vg-zstd` + all scanned spans in `X-VG-New-Blobs`.
        let fallback_raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        let pool = Arc::clone(&state.zstd_pool);
        let compressed = match tokio::task::spawn_blocking(move || {
            pool.compress_sync(&fallback_raw, None, false)
        })
        .await
        {
            Ok(Ok(CompressOutcome::Compressed(z))) => z,
            _ => {
                return simple_response(
                    StatusCode::BAD_GATEWAY,
                    "failed to build 409 fallback payload",
                );
            }
        };

        state
            .metrics
            .wire_up_bytes
            .fetch_add(compressed.len() as u64, Ordering::Relaxed);

        let fallback_attempt = EncodedAttempt {
            encoding: VgEncoding::XvgZstd,
            wire_payload: compressed,
            base_sha256: None,
            plan: SkeletonPlan {
                stripped_spans: Vec::new(),
                new_spans: prepared.all_scanned_spans,
                wire_body: Bytes::new(),
                wire_sha256: prepared.body_sha256,
                canonical_skeleton: Bytes::new(),
                canonical_skel_sha256: attempt.plan.canonical_skel_sha256,
            },
        };
        let retry_req_id = Ulid::generate().to_string();
        let retry_resp = match send_vg_request(
            &state,
            &parts,
            &fallback_attempt,
            prepared.body_sha256,
            &caps,
            &return_decision,
            &retry_req_id,
        )
        .await
        {
            Ok(r) => r,
            Err(err_resp) => return err_resp,
        };
        return finalize_edge_response(&state, retry_resp, tenant_scope, &return_decision);
    }

    if resp.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        state
            .metrics
            .fallback_415_total
            .fetch_add(1, Ordering::Relaxed);
        state.caps.mark_incompatible();
        let raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        if let Ok(hv) = HeaderValue::from_str(&raw.len().to_string()) {
            parts.headers.insert(CONTENT_LENGTH, hv);
        }
        let passthrough_caps = NegotiatedCaps::passthrough_only();
        return forward_passthrough(
            &state,
            parts,
            boxed_full(raw),
            &passthrough_caps,
            &return_decision,
            &req_id,
        )
        .await;
    }

    finalize_edge_response(&state, resp, tenant_scope, &return_decision)
}

struct PreparedRequest {
    body_sha256: [u8; 32],
    all_scanned_spans: Vec<BlobSpan>,
    attempt: Option<EncodedAttempt>,
}

struct EncodedAttempt {
    encoding: VgEncoding,
    wire_payload: Bytes,
    base_sha256: Option<[u8; 32]>,
    plan: SkeletonPlan,
}

async fn prepare_compressed_attempt(
    state: &Arc<EdgeState>,
    raw_bytes: Bytes,
    content_type: Option<String>,
    tenant_scope: [u8; 8],
    session_key: SessionKey,
    caps: &NegotiatedCaps,
) -> Result<PreparedRequest, CodecError> {
    let base_cache = Arc::clone(&state.base_cache);
    let blob_index = Arc::clone(&state.blob_index);
    let origin_id = Arc::clone(&state.origin_id);
    let pool = Arc::clone(&state.zstd_pool);
    let enable_blobs = caps.blob_dedup;
    let allow_delta = caps.encodings.contains(&VgEncoding::XvgDeltaZstd)
        || caps.encodings.contains(&VgEncoding::XvgSkelDeltaZstd);
    let allow_skel_raw = caps.encodings.contains(&VgEncoding::XvgSkel);
    let should_offload = raw_bytes.len() >= OFFLOAD_THRESHOLD_BYTES;

    let work = move || -> Result<PreparedRequest, CodecError> {
        let body_sha256 = compute_sha256(&raw_bytes);
        let scanned = if enable_blobs {
            scan_blobs(
                &raw_bytes,
                content_type.as_deref(),
                BlobScanConfig::default(),
            )
        } else {
            Vec::new()
        };

        let plan = partition_and_build_skeletons(&raw_bytes, &scanned, |sha| {
            blob_index.is_acked(&origin_id, tenant_scope, *sha)
        })?;

        // Select best ACK'd base BEFORE inserting current turn's unacked canonical skeleton.
        let selected_base = if allow_delta {
            base_cache.select_best_base(&session_key, &plan.wire_body)
        } else {
            None
        };

        // Always cache the fully-stripped canonical skeleton (unacked until Origin returns X-VG-Ack-Base).
        base_cache.insert_unacked(
            &session_key,
            plan.canonical_skel_sha256,
            &plan.canonical_skeleton,
        );

        let base_ref = selected_base.as_ref().map(|(_, b)| b.as_ref());
        let has_stripped = !plan.stripped_spans.is_empty();
        let has_base = selected_base.is_some();

        let outcome = pool.compress_sync(&plan.wire_body, base_ref, true)?;
        let attempt = match outcome {
            CompressOutcome::Compressed(zbytes) => {
                let encoding = match (has_stripped, has_base) {
                    (true, true) => VgEncoding::XvgSkelDeltaZstd,
                    (true, false) => VgEncoding::XvgSkelZstd,
                    (false, true) => VgEncoding::XvgDeltaZstd,
                    (false, false) => VgEncoding::XvgZstd,
                };
                Some(EncodedAttempt {
                    encoding,
                    wire_payload: zbytes,
                    base_sha256: selected_base.map(|(h, _)| h),
                    plan,
                })
            }
            CompressOutcome::NegativeRatio => {
                if has_stripped && allow_skel_raw {
                    Some(EncodedAttempt {
                        encoding: VgEncoding::XvgSkel,
                        wire_payload: plan.wire_body.clone(),
                        base_sha256: None,
                        plan,
                    })
                } else {
                    None
                }
            }
        };

        Ok(PreparedRequest {
            body_sha256,
            all_scanned_spans: scanned,
            attempt,
        })
    };

    if should_offload {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|e| CodecError::Zstd(format!("blocking task panicked: {e}")))?
    } else {
        work()
    }
}

async fn send_vg_request(
    state: &EdgeState,
    orig_parts: &http::request::Parts,
    attempt: &EncodedAttempt,
    body_sha256: [u8; 32],
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    req_id: &str,
) -> Result<Response<Incoming>, Response<BoxedBody>> {
    let target_uri = build_origin_target_uri(&state.origin_uri, &orig_parts.uri)
        .map_err(|e| simple_response(StatusCode::BAD_GATEWAY, &e.to_string()))?;

    let mut headers = orig_parts.headers.clone();
    strip_vg_headers(&mut headers);
    headers.remove(TRANSFER_ENCODING);
    headers.insert(
        CONTENT_ENCODING,
        HeaderValue::from_static(attempt.encoding.as_str()),
    );
    if let Ok(hv) = HeaderValue::from_str(&attempt.wire_payload.len().to_string()) {
        headers.insert(CONTENT_LENGTH, hv);
    }

    inject_vg_common_headers(state, &mut headers, req_id, return_decision);

    if let Ok(hv) = HeaderValue::from_str(&encode_sha256_hex(&body_sha256)) {
        headers.insert(X_VG_BODY_SHA256, hv);
    }
    if attempt.encoding.has_skeleton() {
        if let Ok(hv) = HeaderValue::from_str(&encode_sha256_hex(&attempt.plan.wire_sha256)) {
            headers.insert(X_VG_SKEL_SHA256, hv);
        }
        if let Ok(blobs_str) = encode_blob_spans(&attempt.plan.stripped_spans)
            && !blobs_str.is_empty()
            && let Ok(hv) = HeaderValue::from_str(&blobs_str)
        {
            headers.insert(X_VG_BLOBS, hv);
        }
    }
    if let Some(base_sha) = attempt.base_sha256
        && let Ok(hv) = HeaderValue::from_str(&encode_sha256_hex(&base_sha))
    {
        headers.insert(X_VG_BASE_SHA256, hv);
    }
    if caps.new_blobs_align
        && !attempt.plan.new_spans.is_empty()
        && let Ok(new_str) = encode_blob_spans(&attempt.plan.new_spans)
        && !new_str.is_empty()
        && let Ok(hv) = HeaderValue::from_str(&new_str)
    {
        headers.insert(X_VG_NEW_BLOBS, hv);
    }

    ensure_host_header(&mut headers, &state.origin_uri);

    let mut builder = Request::builder()
        .method(orig_parts.method.clone())
        .uri(target_uri);
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let req = builder
        .body(boxed_full(attempt.wire_payload.clone()))
        .map_err(|e| simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;

    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));
    match tokio::time::timeout(timeout, state.client.request(req)).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(e)) => {
            error!(error = %e, "Edge -> Origin request failed");
            Err(simple_response(
                StatusCode::BAD_GATEWAY,
                &format!("origin error: {e}"),
            ))
        }
        Err(_) => Err(simple_response(
            StatusCode::GATEWAY_TIMEOUT,
            "origin request timeout",
        )),
    }
}

async fn forward_passthrough(
    state: &EdgeState,
    mut parts: http::request::Parts,
    body: BoxedBody,
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    req_id: &str,
) -> Response<BoxedBody> {
    let tenant_scope = tenant_scope_from_headers(&parts.headers);
    let target_uri = match build_origin_target_uri(&state.origin_uri, &parts.uri) {
        Ok(u) => u,
        Err(e) => return simple_response(StatusCode::BAD_GATEWAY, &e.to_string()),
    };
    parts.uri = target_uri;
    if caps.protocol_compatible {
        inject_vg_common_headers(state, &mut parts.headers, req_id, return_decision);
    }
    ensure_host_header(&mut parts.headers, &state.origin_uri);

    let req = Request::from_parts(parts, body);
    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));
    match tokio::time::timeout(timeout, state.client.request(req)).await {
        Ok(Ok(resp)) => {
            if caps.protocol_compatible {
                finalize_edge_response(state, resp, tenant_scope, return_decision)
            } else {
                let (mut rparts, rbody) = resp.into_parts();
                strip_hop_by_hop(&mut rparts.headers);
                strip_vg_headers(&mut rparts.headers);
                Response::from_parts(rparts, boxed_incoming(rbody))
            }
        }
        Ok(Err(e)) => {
            error!(error = %e, "Edge passthrough request failed");
            simple_response(StatusCode::BAD_GATEWAY, &format!("origin error: {e}"))
        }
        Err(_) => simple_response(StatusCode::GATEWAY_TIMEOUT, "origin timeout"),
    }
}

fn finalize_edge_response(
    state: &EdgeState,
    resp: Response<Incoming>,
    tenant_scope: [u8; 8],
    return_decision: &ReturnDecision,
) -> Response<BoxedBody> {
    let (mut parts, incoming) = resp.into_parts();

    // Update Edge ACK caches BEFORE stripping `X-VG-*` headers.
    if let Some(ack_base_str) = parts
        .headers
        .get(X_VG_ACK_BASE)
        .and_then(|v| v.to_str().ok())
        && let Ok(sha) = decode_sha256_hex(ack_base_str)
    {
        state.base_cache.mark_acked(tenant_scope, sha);
    }
    if let Some(ack_blobs_str) = parts
        .headers
        .get(X_VG_ACK_BLOBS)
        .and_then(|v| v.to_str().ok())
        && let Ok(hashes) = decode_ack_blobs(ack_blobs_str)
    {
        for h in hashes {
            state
                .blob_index
                .mark_acked(&state.origin_id, tenant_scope, h);
        }
    }

    strip_hop_by_hop(&mut parts.headers);
    strip_vg_headers(&mut parts.headers);

    let boxed = boxed_incoming(incoming);
    let origin_sent_zstd = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("zstd"));

    if return_decision.edge_action == EdgeReturnAction::StreamDecompressZstd && origin_sent_zstd {
        match StreamTransform::zstd_decode() {
            Ok(transform) => {
                parts.headers.remove(CONTENT_ENCODING);
                parts.headers.remove(CONTENT_LENGTH);
                return Response::from_parts(parts, TransformBody::wrap(boxed, transform));
            }
            Err(e) => {
                warn!(error = %e, "Failed to init Edge zstd streaming decoder");
            }
        }
    }

    Response::from_parts(parts, boxed)
}

fn inject_vg_common_headers(
    state: &EdgeState,
    headers: &mut HeaderMap,
    req_id: &str,
    return_decision: &ReturnDecision,
) {
    let auth = sign_auth(
        &state.config.origin.shared_secret,
        &state.config.node.name,
        req_id,
        now_unix_secs(),
    );
    if let Ok(hv) = HeaderValue::from_str(&auth) {
        headers.insert(X_VG_AUTH, hv);
    }
    if let Ok(hv) = HeaderValue::from_str(&state.config.node.name) {
        headers.insert(X_VG_NODE_ID, hv);
    }
    if let Ok(hv) = HeaderValue::from_str(req_id) {
        headers.insert(X_VG_REQ_ID, hv);
    }
    if let Ok(hv) = HeaderValue::from_str(&return_decision.resp_pref.to_string()) {
        headers.insert(X_VG_RESP_PREF, hv);
    }
}

fn build_origin_target_uri(base: &Uri, req_uri: &Uri) -> anyhow::Result<Uri> {
    let scheme = base.scheme_str().unwrap_or("http");
    let authority = base
        .authority()
        .ok_or_else(|| anyhow::anyhow!("origin URL missing authority: {base}"))?;
    let pq = req_uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    Ok(format!("{scheme}://{authority}{pq}").parse()?)
}

fn ensure_host_header(headers: &mut HeaderMap, origin_uri: &Uri) {
    if !headers.contains_key(HOST)
        && let Some(auth) = origin_uri.authority()
        && let Ok(hv) = HeaderValue::from_str(auth.as_str())
    {
        headers.insert(HOST, hv);
    }
}

async fn read_into_store(
    mut body: Incoming,
    budget: Arc<InflightBudget>,
    spill_dir: std::path::PathBuf,
    spill_threshold: usize,
    max_body_bytes: usize,
) -> Result<BodyStore, CodecError> {
    let mut writer = BodyWriter::new(budget, spill_dir, spill_threshold, max_body_bytes);
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| {
            CodecError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                e.to_string(),
            ))
        })?;
        if let Ok(data) = frame.into_data() {
            writer.write_chunk(&data)?;
        }
    }
    writer.finish()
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
