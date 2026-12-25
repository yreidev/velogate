use std::collections::HashSet;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use arc_swap::ArcSwap;
use bytes::Bytes;
use http::header::{
    CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HOST, TRANSFER_ENCODING, USER_AGENT,
};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tracing::{debug, error, info, warn};
use ulid::Ulid;
use vg_cache::{EdgeBaseCache, EdgeBlobIndex, SessionKey, extract_session_key};
use vg_codec::{
    BlobScanConfig, BodyStore, BodyWriter, CodecError, CompressOutcome, InflightBudget,
    SkeletonPlan, ZstdPool, partition_and_build_skeletons, scan_blobs, strip_blobs,
};
use vg_proto::auth::now_unix_secs;
use vg_proto::config::ReturnPolicyConfig;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_AUTH, X_VG_BASE_SHA256, X_VG_BLOBS, X_VG_BODY_SHA256,
    X_VG_MISSING_BLOBS, X_VG_NEW_BLOBS, X_VG_NODE_ID, X_VG_REQ_ID, X_VG_RESP_PREF, X_VG_RETRY,
    X_VG_SKEL_SHA256,
};
use vg_proto::{
    BlobSpan, EdgeConfig, LiveTraceSample, NegotiatedCaps, NodeStatus, OverrideMode, RetryReason,
    RuntimeNodeStats, RuntimePolicySnapshot, SixStageTimings, VgEncoding, compute_sha256,
    decode_ack_blobs, decode_missing_blobs, decode_sha256_hex, encode_blob_spans,
    encode_sha256_hex, sign_auth, strip_vg_headers, tenant_scope_from_headers,
};
use vg_sse::{
    BoxedBody, EdgeReturnAction, ReturnDecision, ReturnPolicyEngine, SseError, StreamTransform,
    TransformBody, boxed_full, boxed_incoming,
};

use crate::caps::CapabilityTracker;
use crate::control_client::{load_cached_policy, spawn_control_agent};
use crate::http_client::{OriginHttpClient, SocketMonitor, build_monitored_origin_client};
use crate::telemetry::{
    EdgeTelemetry, RawTcpInfo, key_fingerprint_from_headers, now_unix_ms, read_self_rss_bytes,
};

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
    pub active_inflight: AtomicU64,
}

/// Hot-swappable runtime policy (atomic swap via `ArcSwap` on Panel push).
pub struct ActivePolicy {
    pub version: i64,
    pub min_compress_bytes: usize,
    pub return_policy: ReturnPolicyEngine,
    pub force_delta_off_hashes: HashSet<[u8; 32]>,
    pub bypass_all: bool,
    pub draining: bool,
}

impl ActivePolicy {
    fn from_edge_config(cfg: &EdgeConfig) -> anyhow::Result<Self> {
        let return_policy = ReturnPolicyEngine::from_config(&cfg.return_policy)?;
        Ok(Self {
            version: 0,
            min_compress_bytes: cfg.limits.min_compress_bytes,
            return_policy,
            force_delta_off_hashes: HashSet::new(),
            bypass_all: false,
            draining: false,
        })
    }

    fn from_snapshot(snap: &RuntimePolicySnapshot, base_cfg: &EdgeConfig) -> anyhow::Result<Self> {
        let mut kill_keys = base_cfg.return_policy.kill_switch_keys.clone();
        let mut force_delta_off_hashes = HashSet::new();

        for ov in &snap.key_overrides {
            if ov.force_return_encoding == OverrideMode::Off {
                kill_keys.push(format!("sha256:{}", ov.key_hash));
            }
            if ov.force_delta == OverrideMode::Off
                && let Ok(h) = decode_sha256_hex(&ov.key_hash)
            {
                force_delta_off_hashes.insert(h);
            }
        }

        let ret_cfg = ReturnPolicyConfig {
            gzip_ua_whitelist: snap.gzip_ua_whitelist.clone(),
            kill_switch_keys: kill_keys,
            gzip_level: snap.gzip_level,
        };
        let return_policy = ReturnPolicyEngine::from_config(&ret_cfg)?;

        Ok(Self {
            version: snap.version,
            min_compress_bytes: snap.min_compress_bytes,
            return_policy,
            force_delta_off_hashes,
            bypass_all: snap.bypass_all,
            draining: snap.draining,
        })
    }

    fn is_delta_disabled(&self, headers: &HeaderMap) -> bool {
        if self.force_delta_off_hashes.is_empty() {
            return false;
        }
        for header_name in [
            http::header::AUTHORIZATION.as_str(),
            "x-api-key",
            "x-goog-api-key",
        ] {
            if let Some(val) = headers.get(header_name)
                && let Ok(s) = val.to_str()
            {
                let trimmed = s.trim();
                let bare = trimmed
                    .strip_prefix("Bearer ")
                    .or_else(|| trimmed.strip_prefix("bearer "))
                    .unwrap_or(trimmed)
                    .trim();
                if self
                    .force_delta_off_hashes
                    .contains(&compute_sha256(bare.as_bytes()))
                    || self
                        .force_delta_off_hashes
                        .contains(&compute_sha256(trimmed.as_bytes()))
                {
                    return true;
                }
            }
        }
        false
    }
}

pub struct EdgeState {
    pub config: EdgeConfig,
    pub origin_uri: Uri,
    pub origin_id: Arc<str>,
    pub base_cache: Arc<EdgeBaseCache>,
    pub blob_index: Arc<EdgeBlobIndex>,
    pub zstd_pool: Arc<ZstdPool>,
    pub inflight_budget: Arc<InflightBudget>,
    pub active_policy: ArcSwap<ActivePolicy>,
    pub local_bypass_override: AtomicBool,
    pub local_draining_override: AtomicBool,
    pub client: OriginHttpClient,
    pub socket_monitor: Arc<SocketMonitor>,
    pub caps: Arc<CapabilityTracker>,
    pub metrics: Arc<EdgeMetrics>,
    pub telemetry: Arc<EdgeTelemetry>,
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

        let initial_policy = load_cached_policy(&config.node.state_dir)
            .and_then(|snap| ActivePolicy::from_snapshot(&snap, &config).ok())
            .unwrap_or(ActivePolicy::from_edge_config(&config)?);

        let socket_monitor = SocketMonitor::new();
        let client = build_monitored_origin_client(Some(Arc::clone(&socket_monitor)));
        let caps = CapabilityTracker::new(
            origin_uri.clone(),
            config.node.name.clone(),
            config.origin.shared_secret.clone(),
            client.clone(),
        );
        let telemetry = EdgeTelemetry::new(config.node.name.clone(), config.node.wan_iface.clone());

        Ok(Arc::new(Self {
            config,
            origin_uri,
            origin_id,
            base_cache,
            blob_index,
            zstd_pool,
            inflight_budget,
            active_policy: ArcSwap::from_pointee(initial_policy),
            local_bypass_override: AtomicBool::new(false),
            local_draining_override: AtomicBool::new(false),
            client,
            socket_monitor,
            caps,
            metrics: Arc::new(EdgeMetrics::default()),
            telemetry,
        }))
    }

    pub fn apply_runtime_policy(&self, snap: RuntimePolicySnapshot) {
        match ActivePolicy::from_snapshot(&snap, &self.config) {
            Ok(active) => {
                self.active_policy.store(Arc::new(active));
            }
            Err(e) => {
                warn!(error = %e, "Failed to compile pushed RuntimePolicySnapshot");
            }
        }
    }

    pub fn apply_node_action(&self, action: &str) {
        match action {
            "bypass" => {
                self.local_bypass_override.store(true, Ordering::Release);
            }
            "drain" => {
                self.local_draining_override.store(true, Ordering::Release);
            }
            "resume" => {
                self.local_bypass_override.store(false, Ordering::Release);
                self.local_draining_override.store(false, Ordering::Release);
            }
            _ => {}
        }
    }

    pub fn current_policy_version(&self) -> i64 {
        self.active_policy.load().version
    }

    pub fn current_node_status(&self) -> NodeStatus {
        let pol = self.active_policy.load();
        if self.local_draining_override.load(Ordering::Acquire) || pol.draining {
            NodeStatus::Draining
        } else if self.local_bypass_override.load(Ordering::Acquire) || pol.bypass_all {
            NodeStatus::Bypass
        } else {
            NodeStatus::Online
        }
    }

    pub fn runtime_stats(&self) -> RuntimeNodeStats {
        RuntimeNodeStats {
            rss_bytes: read_self_rss_bytes(),
            base_cache_bytes: self.base_cache.weighted_size(),
            base_cache_max_bytes: (self.config.limits.base_cache_mb.max(1) * 1024 * 1024) as u64,
            base_cache_entries: self.base_cache.entry_count(),
            blob_index_entries: self.blob_index.entry_count(),
            blob_index_max_entries: self.config.limits.blob_index_entries,
            inflight_bytes: self.inflight_budget.used_bytes() as u64,
            protocol_compatible: self.caps.current().protocol_compatible,
            queue_bypasses: self.metrics.queue_bypass_total.load(Ordering::Relaxed),
            rtt_ms: self.telemetry.last_rtt_ms(),
        }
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
        let _ = state.caps.probe_once().await;
        state
            .caps
            .spawn_background_refresh(state.config.origin.capability_refresh_secs);

        if let Some(hub) = state.config.hub.clone() {
            spawn_control_agent(Arc::clone(&state), hub);
        }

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

struct TraceContext {
    req_id: String,
    method: String,
    path: String,
    key_fp: String,
    ua: String,
    t_start: Instant,
    read_body_ms: f64,
    blob_scan_ms: f64,
    compress_ms: f64,
    origin_ttfb_ms: f64,
    mode: String,
    raw_up_bytes: u64,
    blob_saved_bytes: u64,
    wire_up_bytes: u64,
    retry_409: bool,
    retry_reason: Option<String>,
    is_delta: bool,
    is_blob: bool,
    tcp_before: Option<RawTcpInfo>,
    connects_before: u64,
    concurrent_inflight: bool,
}

async fn handle_request(state: Arc<EdgeState>, req: Request<Incoming>) -> Response<BoxedBody> {
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        let compat = state.caps.current().protocol_compatible;
        let status = state.current_node_status();
        let code = if status == NodeStatus::Draining {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::OK
        };
        let body = format!(
            r#"{{"status":"{:?}","role":"edge","billing_mode":"{:?}","protocol_compatible":{compat},"policy_version":{}}}"#,
            status,
            state.config.node.billing_mode,
            state.current_policy_version()
        );
        return json_response(code, &body);
    }

    let t_start = Instant::now();
    state.metrics.requests_total.fetch_add(1, Ordering::Relaxed);
    let prev_inflight = state.metrics.active_inflight.fetch_add(1, Ordering::AcqRel);
    let _inflight_guard = InflightDropGuard(&state.metrics.active_inflight);

    let (mut parts, incoming) = req.into_parts();

    // L0 mandatory defense-in-depth: strip ALL external `X-VG-*` headers unconditionally.
    strip_vg_headers(&mut parts.headers);
    strip_hop_by_hop(&mut parts.headers);

    let caps = state.caps.current();
    let policy = state.active_policy.load();
    let return_decision = policy
        .return_policy
        .decide(state.config.node.billing_mode, &parts.headers);
    let req_id = Ulid::generate().to_string();

    let mut trace = TraceContext {
        req_id: req_id.clone(),
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        key_fp: key_fingerprint_from_headers(&parts.headers),
        ua: parts
            .headers
            .get(USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
            .chars()
            .take(64)
            .collect(),
        t_start,
        read_body_ms: 0.0,
        blob_scan_ms: 0.0,
        compress_ms: 0.0,
        origin_ttfb_ms: 0.0,
        mode: "passthrough".into(),
        raw_up_bytes: 0,
        blob_saved_bytes: 0,
        wire_up_bytes: 0,
        retry_409: false,
        retry_reason: None,
        is_delta: false,
        is_blob: false,
        tcp_before: state.socket_monitor.sample_latest(),
        connects_before: state.socket_monitor.connect_count(),
        concurrent_inflight: prev_inflight > 0,
    };

    let bypass_active = policy.bypass_all || state.local_bypass_override.load(Ordering::Acquire);
    let is_write_method = matches!(parts.method, Method::POST | Method::PUT | Method::PATCH);
    let client_has_encoding = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"));

    let min_compress = policy.min_compress_bytes;
    let known_content_len = parts
        .headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok());

    let skip_compression = bypass_active
        || !caps.protocol_compatible
        || !is_write_method
        || (client_has_encoding && !state.config.limits.decode_client_encoding)
        || known_content_len.is_some_and(|len| len < min_compress);

    if skip_compression {
        let len = known_content_len.unwrap_or(0) as u64;
        trace.raw_up_bytes = len;
        trace.wire_up_bytes = len;
        if bypass_active {
            trace.mode = "bypass".into();
        }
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
            trace,
        )
        .await;
    }

    let max_body_bytes = if caps.max_decompressed_bytes > 0 {
        caps.max_decompressed_bytes
    } else {
        64 * 1024 * 1024
    };
    let spill_threshold = state.config.limits.spill_threshold_mb.max(1) * 1024 * 1024;
    let spill_dir = state.config.node.state_dir.join("spill");

    let t_read = Instant::now();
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
    trace.read_body_ms = t_read.elapsed().as_secs_f64() * 1000.0;

    if body_store.len() < min_compress {
        trace.raw_up_bytes = body_store.len() as u64;
        trace.wire_up_bytes = body_store.len() as u64;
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
            trace,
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
    let allow_delta_for_key = !policy.is_delta_disabled(&parts.headers);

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
            state.telemetry.emit_anomaly(
                &req_id,
                "queue_bypass",
                &trace.path,
                &trace.key_fp,
                serde_json::json!({ "timeout_ms": timeout_ms }),
            );
            let raw = match body_store.to_bytes() {
                Ok(b) => b,
                Err(e) => {
                    return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
                }
            };
            trace.mode = "queue_bypass".into();
            trace.raw_up_bytes = raw.len() as u64;
            trace.wire_up_bytes = raw.len() as u64;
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
                trace,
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
    trace.raw_up_bytes = raw_len as u64;

    let prepared = match prepare_compressed_attempt(
        &state,
        raw_bytes,
        content_type,
        tenant_scope,
        session_key.clone(),
        &caps,
        allow_delta_for_key,
    )
    .await
    {
        Ok(p) => p,
        Err(e) => {
            drop(permit);
            return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
        }
    };
    drop(permit);

    trace.blob_scan_ms = prepared.blob_scan_ms;
    trace.compress_ms = prepared.compress_ms;
    state
        .metrics
        .raw_up_bytes
        .fetch_add(raw_len as u64, Ordering::Relaxed);

    let Some(attempt) = prepared.attempt else {
        state
            .metrics
            .passthrough_total
            .fetch_add(1, Ordering::Relaxed);
        state
            .metrics
            .wire_up_bytes
            .fetch_add(raw_len as u64, Ordering::Relaxed);
        trace.mode = "negative_ratio_raw".into();
        trace.wire_up_bytes = raw_len as u64;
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
            trace,
        )
        .await;
    };

    state
        .metrics
        .compressed_total
        .fetch_add(1, Ordering::Relaxed);
    if attempt.base_sha256.is_some() {
        state.metrics.delta_hits.fetch_add(1, Ordering::Relaxed);
        trace.is_delta = true;
    }
    let blob_saved: u64 = attempt
        .plan
        .stripped_spans
        .iter()
        .map(|s| s.len as u64)
        .sum();
    if blob_saved > 0 {
        state
            .metrics
            .blob_strip_hits
            .fetch_add(1, Ordering::Relaxed);
        trace.is_blob = true;
    }
    trace.blob_saved_bytes = blob_saved;
    trace.mode = attempt.encoding.as_str().to_string();
    trace.wire_up_bytes = attempt.wire_payload.len() as u64;
    state
        .metrics
        .wire_up_bytes
        .fetch_add(attempt.wire_payload.len() as u64, Ordering::Relaxed);

    trace.tcp_before = state.socket_monitor.sample_latest();
    trace.connects_before = state.socket_monitor.connect_count();
    let t_origin = Instant::now();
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

    // L3 self-healing on 409 Conflict (M1 whole-body fallback + M2 missing-blob partial resend).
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
        trace.retry_409 = true;
        trace.retry_reason = Some(retry_reason.as_str().to_string());
        warn!(reason = %retry_reason, req_id = %req_id, "Received 409 Conflict from Origin; self-healing");

        let mut missing_blob_indices = Vec::new();
        match retry_reason {
            RetryReason::MissingBase => {
                if let Some(base_sha) = attempt.base_sha256 {
                    state.base_cache.evict(tenant_scope, base_sha);
                }
            }
            RetryReason::MissingBlob => {
                missing_blob_indices = resp
                    .headers()
                    .get(X_VG_MISSING_BLOBS)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| decode_missing_blobs(s).ok())
                    .unwrap_or_default();
                if missing_blob_indices.is_empty() {
                    for span in &attempt.plan.stripped_spans {
                        state
                            .blob_index
                            .invalidate(&state.origin_id, tenant_scope, span.sha256);
                    }
                } else {
                    for &idx in &missing_blob_indices {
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

        let fallback_raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };

        // M2 partial missing-blob resend: keep still-cached blobs stripped and inline ONLY missing blobs!
        let use_partial_blob_retry = retry_reason == RetryReason::MissingBlob
            && caps.missing_blob_retry
            && !missing_blob_indices.is_empty()
            && attempt.plan.stripped_spans.len() > 1
            && missing_blob_indices.len() < attempt.plan.stripped_spans.len();

        let fallback_attempt = if use_partial_blob_retry {
            let missing_set: HashSet<usize> = missing_blob_indices.iter().copied().collect();
            let mut still_stripped = Vec::new();
            let mut retry_new = attempt.plan.new_spans.clone();
            for (idx, &span) in attempt.plan.stripped_spans.iter().enumerate() {
                if missing_set.contains(&idx) {
                    retry_new.push(span);
                } else {
                    still_stripped.push(span);
                }
            }
            retry_new.sort_by_key(|s| s.offset);
            let partial_skel = match strip_blobs(&fallback_raw, &still_stripped) {
                Ok(s) => s,
                Err(e) => {
                    return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
                }
            };
            let partial_skel_sha = compute_sha256(&partial_skel);
            let pool = Arc::clone(&state.zstd_pool);
            let skel_for_zstd = partial_skel.clone();
            let compressed = match tokio::task::spawn_blocking(move || {
                pool.compress_sync(&skel_for_zstd, None, false)
            })
            .await
            {
                Ok(Ok(CompressOutcome::Compressed(z))) => z,
                _ => {
                    return simple_response(
                        StatusCode::BAD_GATEWAY,
                        "failed to build missing-blob partial retry payload",
                    );
                }
            };
            EncodedAttempt {
                encoding: VgEncoding::XvgSkelZstd,
                wire_payload: compressed,
                base_sha256: None,
                plan: SkeletonPlan {
                    stripped_spans: still_stripped,
                    new_spans: retry_new,
                    wire_body: partial_skel,
                    wire_sha256: partial_skel_sha,
                    canonical_skeleton: Bytes::new(),
                    canonical_skel_sha256: attempt.plan.canonical_skel_sha256,
                },
            }
        } else {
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
            EncodedAttempt {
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
            }
        };

        trace.wire_up_bytes += fallback_attempt.wire_payload.len() as u64;
        state.metrics.wire_up_bytes.fetch_add(
            fallback_attempt.wire_payload.len() as u64,
            Ordering::Relaxed,
        );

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
        trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
        return finalize_edge_response(&state, retry_resp, tenant_scope, &return_decision, trace);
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
        trace.mode = "fallback_415_raw".into();
        let passthrough_caps = NegotiatedCaps::passthrough_only();
        return forward_passthrough(
            &state,
            parts,
            boxed_full(raw),
            &passthrough_caps,
            &return_decision,
            &req_id,
            trace,
        )
        .await;
    }

    trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
    finalize_edge_response(&state, resp, tenant_scope, &return_decision, trace)
}

struct InflightDropGuard<'a>(&'a AtomicU64);
impl Drop for InflightDropGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct PreparedRequest {
    body_sha256: [u8; 32],
    all_scanned_spans: Vec<BlobSpan>,
    attempt: Option<EncodedAttempt>,
    blob_scan_ms: f64,
    compress_ms: f64,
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
    allow_delta_for_key: bool,
) -> Result<PreparedRequest, CodecError> {
    let base_cache = Arc::clone(&state.base_cache);
    let blob_index = Arc::clone(&state.blob_index);
    let origin_id = Arc::clone(&state.origin_id);
    let pool = Arc::clone(&state.zstd_pool);
    let enable_blobs = caps.blob_dedup;
    let allow_delta = allow_delta_for_key
        && (caps.encodings.contains(&VgEncoding::XvgDeltaZstd)
            || caps.encodings.contains(&VgEncoding::XvgSkelDeltaZstd));
    let allow_skel_raw = caps.encodings.contains(&VgEncoding::XvgSkel);
    let should_offload = raw_bytes.len() >= OFFLOAD_THRESHOLD_BYTES;

    let work = move || -> Result<PreparedRequest, CodecError> {
        let t_scan = Instant::now();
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
        let blob_scan_ms = t_scan.elapsed().as_secs_f64() * 1000.0;

        let t_comp = Instant::now();
        let selected_base = if allow_delta {
            base_cache.select_best_base(&session_key, &plan.wire_body)
        } else {
            None
        };

        base_cache.insert_unacked(
            &session_key,
            plan.canonical_skel_sha256,
            &plan.canonical_skeleton,
        );

        let base_ref = selected_base.as_ref().map(|(_, b)| b.as_ref());
        let has_stripped = !plan.stripped_spans.is_empty();
        let has_base = selected_base.is_some();

        let outcome = pool.compress_sync(&plan.wire_body, base_ref, true)?;
        let compress_ms = t_comp.elapsed().as_secs_f64() * 1000.0;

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
            blob_scan_ms,
            compress_ms,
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
    state: &Arc<EdgeState>,
    mut parts: http::request::Parts,
    body: BoxedBody,
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    req_id: &str,
    mut trace: TraceContext,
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
    trace.tcp_before = state.socket_monitor.sample_latest();
    trace.connects_before = state.socket_monitor.connect_count();
    let t_origin = Instant::now();
    match tokio::time::timeout(timeout, state.client.request(req)).await {
        Ok(Ok(resp)) => {
            trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
            if caps.protocol_compatible {
                finalize_edge_response(state, resp, tenant_scope, return_decision, trace)
            } else {
                let (mut rparts, rbody) = resp.into_parts();
                strip_hop_by_hop(&mut rparts.headers);
                strip_vg_headers(&mut rparts.headers);
                let status_u16 = rparts.status.as_u16();
                let wrapped = TelemetryBody::wrap(
                    boxed_incoming(rbody),
                    Arc::clone(state),
                    trace,
                    status_u16,
                    "raw".into(),
                    None,
                );
                Response::from_parts(rparts, wrapped)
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
    state: &Arc<EdgeState>,
    resp: Response<Incoming>,
    tenant_scope: [u8; 8],
    return_decision: &ReturnDecision,
    trace: TraceContext,
) -> Response<BoxedBody> {
    let (mut parts, incoming) = resp.into_parts();
    parts.version = http::Version::HTTP_11;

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

    let status_u16 = parts.status.as_u16();
    let origin_enc = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("raw")
        .trim()
        .to_ascii_lowercase();

    let boxed = boxed_incoming(incoming);
    if return_decision.edge_action == EdgeReturnAction::StreamDecompressZstd && origin_enc == "zstd"
    {
        match StreamTransform::zstd_decode() {
            Ok(transform) => {
                parts.headers.remove(CONTENT_ENCODING);
                parts.headers.remove(CONTENT_LENGTH);
                let wire_counter = Arc::new(AtomicU64::new(0));
                let counted_in = WireCounterBody::wrap(boxed, Arc::clone(&wire_counter));
                let decoded = TransformBody::wrap(counted_in, transform);
                let tracked = TelemetryBody::wrap(
                    decoded,
                    Arc::clone(state),
                    trace,
                    status_u16,
                    "zstd->raw".into(),
                    Some(wire_counter),
                );
                return Response::from_parts(parts, tracked);
            }
            Err(e) => {
                warn!(error = %e, "Failed to init Edge zstd streaming decoder");
            }
        }
    }

    let tracked = TelemetryBody::wrap(
        boxed,
        Arc::clone(state),
        trace,
        status_u16,
        origin_enc,
        None,
    );
    Response::from_parts(parts, tracked)
}

/// Zero-copy body wrapper counting raw incoming wire bytes before decompression.
struct WireCounterBody {
    inner: BoxedBody,
    counter: Arc<AtomicU64>,
}

impl WireCounterBody {
    fn wrap(inner: BoxedBody, counter: Arc<AtomicU64>) -> BoxedBody {
        Self { inner, counter }.boxed()
    }
}

impl Body for WireCounterBody {
    type Data = Bytes;
    type Error = SseError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.as_mut().get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(d) = frame.data_ref() {
                    this.counter.fetch_add(d.len() as u64, Ordering::Relaxed);
                }
                Poll::Ready(Some(Ok(frame)))
            }
            other => other,
        }
    }
}

/// Zero-copy body wrapper that emits a sanitized `LiveTraceSample` + `TCP_INFO` card upon stream completion.
struct TelemetryBody {
    inner: BoxedBody,
    state: Arc<EdgeState>,
    trace: Option<TraceContext>,
    status: u16,
    return_encoding: String,
    stream_start: Instant,
    out_bytes: u64,
    wire_in_counter: Option<Arc<AtomicU64>>,
}

impl TelemetryBody {
    fn wrap(
        inner: BoxedBody,
        state: Arc<EdgeState>,
        trace: TraceContext,
        status: u16,
        return_encoding: String,
        wire_in_counter: Option<Arc<AtomicU64>>,
    ) -> BoxedBody {
        Self {
            inner,
            state,
            trace: Some(trace),
            status,
            return_encoding,
            stream_start: Instant::now(),
            out_bytes: 0,
            wire_in_counter,
        }
        .boxed()
    }

    fn emit_final(&mut self) {
        let Some(trace) = self.trace.take() else {
            return;
        };
        let return_stream_ms = self.stream_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = trace.t_start.elapsed().as_secs_f64() * 1000.0;
        let wire_down_bytes = self
            .wire_in_counter
            .as_ref()
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(self.out_bytes);
        let raw_down_bytes = self.out_bytes;

        let tcp_after = self.state.socket_monitor.sample_latest();
        let conn_card = self.state.socket_monitor.observer().build_conn_card(
            trace.tcp_before,
            tcp_after,
            trace.connects_before,
            trace.wire_up_bytes,
            wire_down_bytes,
            trace.concurrent_inflight,
        );

        let sample = LiveTraceSample {
            req_id: trace.req_id,
            node_id: self.state.telemetry.node_id(),
            ts_ms: now_unix_ms(),
            method: trace.method,
            path: trace.path,
            status: self.status,
            mode: trace.mode,
            return_encoding: self.return_encoding.clone(),
            raw_up_bytes: trace.raw_up_bytes,
            blob_saved_bytes: trace.blob_saved_bytes,
            wire_up_bytes: trace.wire_up_bytes,
            raw_down_bytes,
            wire_down_bytes,
            retry_409: trace.retry_409,
            retry_reason: trace.retry_reason,
            key_fp: trace.key_fp,
            ua: trace.ua,
            conn_card,
            timings: SixStageTimings {
                read_body_ms: trace.read_body_ms,
                blob_scan_ms: trace.blob_scan_ms,
                compress_ms: trace.compress_ms,
                origin_ttfb_ms: trace.origin_ttfb_ms,
                return_stream_ms,
                total_ms,
            },
        };
        self.state
            .telemetry
            .record_request(sample, trace.is_delta, trace.is_blob);
    }
}

impl Drop for TelemetryBody {
    fn drop(&mut self) {
        self.emit_final();
    }
}

impl Body for TelemetryBody {
    type Data = Bytes;
    type Error = SseError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.as_mut().get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(d) = frame.data_ref() {
                    this.out_bytes += d.len() as u64;
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.emit_final();
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                this.emit_final();
                Poll::Ready(None)
            }
        }
    }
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
