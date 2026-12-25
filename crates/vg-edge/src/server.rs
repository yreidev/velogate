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
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tracing::{debug, error, info, warn};
use ulid::Ulid;
use vg_cache::{EdgeBaseCache, EdgeBlobIndex, EdgeChunkIndex, SessionKey, extract_session_key};
use vg_codec::{
    BlobScanConfig, BodyStore, BodyWriter, CdcConfig, CodecError, CompressOutcome, InflightBudget,
    SkeletonPlan, ZstdPool, encode_cdc_packet, partition_and_build_skeletons, scan_blobs,
    strip_blobs,
};
use vg_proto::auth::now_unix_secs;
use vg_proto::config::ReturnPolicyConfig;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_ACK_CHUNKS, X_VG_AUTH, X_VG_BASE_SHA256, X_VG_BLOBS,
    X_VG_BODY_SHA256, X_VG_MISSING_BLOBS, X_VG_MISSING_CHUNKS, X_VG_NEW_BLOBS, X_VG_NODE_ID,
    X_VG_RAW_DOWN_BYTES, X_VG_REQ_ID, X_VG_RESP_DICT, X_VG_RESP_PREF, X_VG_RETRY, X_VG_SKEL_SHA256,
};
use vg_proto::{
    BlobSpan, EdgeConfig, LiveTraceSample, NegotiatedCaps, NodeStatus, OriginTransportMode,
    OverrideMode, RESP_DICT_SSE_V1, RetryReason, RuntimeNodeStats, RuntimePolicySnapshot,
    SixStageTimings, TunnelVgMeta, VgEncoding, compute_sha256, decode_ack_blobs,
    decode_missing_blobs, decode_sha256_hex, encode_blob_spans, encode_sha256_hex, sign_auth,
    strip_vg_headers, tenant_scope_from_headers,
};
use vg_sse::{
    BoxedBody, CountingBody, EdgeReturnAction, ReturnDecision, ReturnPolicyEngine, SseError,
    StreamTransform, TransformBody, boxed_full, boxed_incoming, resolve_resp_dict,
};

use crate::caps::CapabilityTracker;
use crate::control_client::{load_cached_policy, spawn_control_agent};
use crate::http_client::SocketMonitor;
use crate::origin_pool::{OriginPool, OriginTarget};
use crate::quic_client::{OriginQuicLink, QuicStatsSnapshot};
use crate::telemetry::{
    EdgeTelemetry, RawTcpInfo, key_fingerprint_from_headers, now_unix_ms, read_self_rss_bytes,
};

const OFFLOAD_THRESHOLD_BYTES: usize = 64 * 1024;
const HUGE_BLOB_PROBE_THRESHOLD_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct EdgeMetrics {
    pub requests_total: AtomicU64,
    pub passthrough_total: AtomicU64,
    pub compressed_total: AtomicU64,
    pub delta_hits: AtomicU64,
    pub cdc_hits: AtomicU64,
    pub blob_strip_hits: AtomicU64,
    pub retry_409_total: AtomicU64,
    pub fallback_415_total: AtomicU64,
    pub queue_bypass_total: AtomicU64,
    pub origin_failover_total: AtomicU64,
    pub raw_up_bytes: AtomicU64,
    pub wire_up_bytes: AtomicU64,
    pub active_inflight: AtomicU64,
}

/// Hot-swappable runtime policy (atomic swap via `ArcSwap` on Panel push).
pub struct ActivePolicy {
    pub version: i64,
    pub min_compress_bytes: usize,
    pub fastcdc_enabled: bool,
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
            fastcdc_enabled: cfg.limits.fastcdc_enabled,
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
            br_ua_whitelist: snap.br_ua_whitelist.clone(),
            zstd_ua_whitelist: snap.zstd_ua_whitelist.clone(),
            kill_switch_keys: kill_keys,
            gzip_level: snap.gzip_level,
            br_level: base_cfg.return_policy.br_level,
            sse_batch_max_delay_ms: snap.sse_batch_max_delay_ms,
            sse_batch_max_bytes: snap.sse_batch_max_bytes,
            sse_keepalive_min_interval_secs: snap.sse_keepalive_min_interval_secs,
            resp_dict_id: if snap.resp_dict_enabled {
                Some(RESP_DICT_SSE_V1.to_string())
            } else {
                None
            },
        };
        let return_policy = ReturnPolicyEngine::from_config(&ret_cfg)?;

        Ok(Self {
            version: snap.version,
            min_compress_bytes: snap.min_compress_bytes,
            fastcdc_enabled: snap.fastcdc_enabled,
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
    pub pool: ArcSwap<OriginPool>,
    pub base_cache: Arc<EdgeBaseCache>,
    pub blob_index: Arc<EdgeBlobIndex>,
    pub chunk_index: Arc<EdgeChunkIndex>,
    pub zstd_pool: Arc<ZstdPool>,
    pub inflight_budget: Arc<InflightBudget>,
    pub active_policy: ArcSwap<ActivePolicy>,
    pub local_bypass_override: AtomicBool,
    pub local_draining_override: AtomicBool,
    /// Primary Origin capability tracker (kept for backward compatibility with M1/M2 inspection).
    pub caps: Arc<CapabilityTracker>,
    pub metrics: Arc<EdgeMetrics>,
    pub telemetry: Arc<EdgeTelemetry>,
}

impl EdgeState {
    pub fn new(config: EdgeConfig) -> anyhow::Result<Arc<Self>> {
        let base_cache = EdgeBaseCache::new(
            config.limits.base_cache_mb.max(1) * 1024 * 1024,
            config.limits.max_bases_per_session,
        );
        let blob_index = EdgeBlobIndex::new(config.limits.blob_index_entries);
        let chunk_index = EdgeChunkIndex::new(config.limits.chunk_index_entries);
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

        let pool = OriginPool::from_config(
            &config,
            Arc::clone(&base_cache),
            Arc::clone(&blob_index),
            Arc::clone(&chunk_index),
        )?;
        let caps = Arc::clone(&pool.primary().caps);
        let telemetry = EdgeTelemetry::new(config.node.name.clone(), config.node.wan_iface.clone());

        Ok(Arc::new(Self {
            config,
            pool: ArcSwap::from_pointee(pool),
            base_cache,
            blob_index,
            chunk_index,
            zstd_pool,
            inflight_budget,
            active_policy: ArcSwap::from_pointee(initial_policy),
            local_bypass_override: AtomicBool::new(false),
            local_draining_override: AtomicBool::new(false),
            caps,
            metrics: Arc::new(EdgeMetrics::default()),
            telemetry,
        }))
    }

    pub fn apply_runtime_policy(&self, snap: RuntimePolicySnapshot) {
        if !snap.origins.is_empty() {
            match OriginPool::from_endpoints(
                &snap.origins,
                &self.config.node.name,
                &self.config.origin.shared_secret,
                self.config.origin.fail_threshold,
                self.config.origin.cooldown_secs,
                Arc::clone(&self.base_cache),
                Arc::clone(&self.blob_index),
                Arc::clone(&self.chunk_index),
            ) {
                Ok(new_pool) => {
                    let new_pool = Arc::new(new_pool);
                    let probe_pool = Arc::clone(&new_pool);
                    self.pool.store(new_pool);
                    tokio::spawn(async move {
                        probe_pool.probe_all().await;
                    });
                }
                Err(e) => {
                    warn!(error = %e, "Failed to rebuild multi-origin pool from hot snapshot");
                }
            }
        }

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
        let pool = self.pool.load();
        RuntimeNodeStats {
            rss_bytes: read_self_rss_bytes(),
            base_cache_bytes: self.base_cache.weighted_size(),
            base_cache_max_bytes: (self.config.limits.base_cache_mb.max(1) * 1024 * 1024) as u64,
            base_cache_entries: self.base_cache.entry_count(),
            blob_index_entries: self.blob_index.entry_count(),
            blob_index_max_entries: self.config.limits.blob_index_entries,
            inflight_bytes: self.inflight_budget.used_bytes() as u64,
            protocol_compatible: pool.any_compatible(),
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
        state.pool.load().probe_all().await;

        // Background capability refresh & ejected-origin health recovery loop
        let bg_state = Arc::clone(&state);
        let refresh_secs = state.config.origin.capability_refresh_secs.max(5);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(refresh_secs));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let pool = bg_state.pool.load();
                for target in pool.targets() {
                    let _ = target.probe_once().await;
                }
            }
        });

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
        let pool = self.state.pool.load();
        info!(
            addr = %self.local_addr,
            origins = pool.targets().len(),
            primary_origin = %pool.primary().uri,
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
                let res = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
                if let Err(e) = res {
                    debug!(%peer, error = %e, "Edge client connection closed");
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
    socket_monitor: Arc<SocketMonitor>,
    tcp_before: Option<RawTcpInfo>,
    connects_before: u64,
    concurrent_inflight: bool,
    is_multiplexed: bool,
    quic_stats_before: Option<QuicStatsSnapshot>,
}

struct OriginResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: BoxedBody,
    ack_base: Option<[u8; 32]>,
    ack_blobs: Vec<[u8; 32]>,
    ack_chunks: Vec<[u8; 32]>,
    resp_dict: Option<String>,
    retry_reason: Option<RetryReason>,
    missing_indices: Vec<usize>,
    is_multiplexed: bool,
    quic_stats_before: Option<QuicStatsSnapshot>,
}

enum OriginCallError {
    Transport(String),
    Timeout,
    Internal(String),
}

impl OriginCallError {
    fn into_http_response(self) -> Response<BoxedBody> {
        match self {
            OriginCallError::Transport(e) => {
                simple_response(StatusCode::BAD_GATEWAY, &format!("origin error: {e}"))
            }
            OriginCallError::Timeout => {
                simple_response(StatusCode::GATEWAY_TIMEOUT, "origin request timeout")
            }
            OriginCallError::Internal(e) => simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
        }
    }
}

async fn handle_request(state: Arc<EdgeState>, req: Request<Incoming>) -> Response<BoxedBody> {
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        let pool = state.pool.load();
        let compat = pool.any_compatible();
        let status = state.current_node_status();
        let code = if status == NodeStatus::Draining {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::OK
        };
        let body = format!(
            r#"{{"status":"{:?}","role":"edge","billing_mode":"{:?}","protocol_compatible":{compat},"policy_version":{},"origins":{}}}"#,
            status,
            state.config.node.billing_mode,
            state.current_policy_version(),
            pool.targets().len()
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

    let tenant_scope = tenant_scope_from_headers(&parts.headers);
    let session_key = extract_session_key(
        &parts.headers,
        parts.uri.path(),
        &state.config.limits.session_headers,
    );
    let pool = state.pool.load();
    let candidates = pool.select_candidates(&session_key);
    let mut target = Arc::clone(&candidates[0]);
    let mut caps = target.caps.current();

    let policy = state.active_policy.load();
    let mut return_decision = policy.return_policy.decide_with_caps(
        state.config.node.billing_mode,
        &parts.headers,
        &caps.resp_dicts,
        caps.sse_microbatch,
    );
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
        socket_monitor: Arc::clone(&target.socket_monitor),
        tcp_before: target.socket_monitor.sample_latest(),
        connects_before: target.socket_monitor.connect_count(),
        concurrent_inflight: prev_inflight > 0,
        is_multiplexed: target.transport != OriginTransportMode::Http1,
        quic_stats_before: None,
    };

    let bypass_active = policy.bypass_all || state.local_bypass_override.load(Ordering::Acquire);
    let is_write_method = matches!(parts.method, Method::POST | Method::PUT | Method::PATCH);
    let has_client_content_encoding = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"));

    let known_content_len = parts
        .headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok());

    let min_compress = policy.min_compress_bytes;
    let skip_compression = bypass_active
        || !caps.protocol_compatible
        || !is_write_method
        || (has_client_content_encoding && !state.config.limits.decode_client_encoding)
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
        return forward_passthrough_with_failover(
            &state,
            &candidates,
            parts,
            boxed_incoming(incoming),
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
        return forward_passthrough_bytes_with_failover(
            &state,
            &candidates,
            parts,
            raw,
            &return_decision,
            &req_id,
            trace,
        )
        .await;
    }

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
            return forward_passthrough_bytes_with_failover(
                &state,
                &candidates,
                parts,
                raw,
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
        &target,
        raw_bytes,
        content_type,
        tenant_scope,
        session_key.clone(),
        &caps,
        allow_delta_for_key,
        policy.fastcdc_enabled,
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
        return forward_passthrough_bytes_with_failover(
            &state,
            &candidates,
            parts,
            raw,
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
    if attempt.encoding.has_cdc() {
        state.metrics.cdc_hits.fetch_add(1, Ordering::Relaxed);
        if attempt.cdc_hit_chunks > 0 {
            trace.is_delta = true;
        }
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

    trace.socket_monitor = Arc::clone(&target.socket_monitor);
    trace.tcp_before = target.socket_monitor.sample_latest();
    trace.connects_before = target.socket_monitor.connect_count();
    let t_origin = Instant::now();
    let first_resp = send_vg_request_to_target(
        &state,
        &target,
        &parts,
        &attempt,
        prepared.body_sha256,
        &caps,
        &return_decision,
        &req_id,
    )
    .await;

    // Multi-Origin automatic failover on transport failure: transparently eject broken Origin
    // and retry on the next healthy Origin in the consistent-hash ring with zero client error!
    let resp = match first_resp {
        Ok(r) => {
            target.mark_success();
            r
        }
        Err(first_err) => {
            target.mark_failure();
            if candidates.len() <= 1 {
                return first_err.into_http_response();
            }
            let mut recovered = None;
            let mut last_err = first_err;
            let fallback_raw = match body_store.to_bytes() {
                Ok(b) => b,
                Err(e) => {
                    return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
                }
            };
            let pool_ref = Arc::clone(&state.zstd_pool);
            let raw_for_zstd = fallback_raw.clone();
            let failover_zstd = tokio::task::spawn_blocking(move || {
                pool_ref.compress_sync(&raw_for_zstd, None, false)
            })
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|o| match o {
                CompressOutcome::Compressed(z) => Some(z),
                CompressOutcome::NegativeRatio => None,
            });

            for alt in candidates.iter().skip(1) {
                state
                    .metrics
                    .origin_failover_total
                    .fetch_add(1, Ordering::Relaxed);
                let alt_caps = alt.caps.current();
                let alt_return = policy.return_policy.decide_with_caps(
                    state.config.node.billing_mode,
                    &parts.headers,
                    &alt_caps.resp_dicts,
                    alt_caps.sse_microbatch,
                );
                let alt_req_id = Ulid::generate().to_string();
                trace.socket_monitor = Arc::clone(&alt.socket_monitor);
                trace.tcp_before = alt.socket_monitor.sample_latest();
                trace.connects_before = alt.socket_monitor.connect_count();
                trace.is_multiplexed = alt.transport != OriginTransportMode::Http1;

                let res = if let Some(ref zbytes) = failover_zstd
                    && alt_caps.protocol_compatible
                {
                    let failover_attempt = EncodedAttempt {
                        encoding: VgEncoding::XvgZstd,
                        wire_payload: zbytes.clone(),
                        base_sha256: None,
                        cdc_referenced_hashes: Vec::new(),
                        cdc_hit_chunks: 0,
                        plan: SkeletonPlan {
                            stripped_spans: Vec::new(),
                            new_spans: prepared.all_scanned_spans.clone(),
                            wire_body: fallback_raw.clone(),
                            wire_sha256: prepared.body_sha256,
                            canonical_skeleton: Bytes::new(),
                            canonical_skel_sha256: attempt.plan.canonical_skel_sha256,
                        },
                    };
                    send_vg_request_to_target(
                        &state,
                        alt,
                        &parts,
                        &failover_attempt,
                        prepared.body_sha256,
                        &alt_caps,
                        &alt_return,
                        &alt_req_id,
                    )
                    .await
                } else {
                    send_passthrough_bytes_to_target(
                        &state,
                        alt,
                        parts.clone(),
                        fallback_raw.clone(),
                        &alt_caps,
                        &alt_return,
                        &alt_req_id,
                    )
                    .await
                };

                match res {
                    Ok(ok_resp) => {
                        alt.mark_success();
                        target = Arc::clone(alt);
                        caps = alt_caps;
                        return_decision = alt_return;
                        trace.mode = format!("{}(failover)", trace.mode);
                        recovered = Some(ok_resp);
                        break;
                    }
                    Err(e) => {
                        alt.mark_failure();
                        last_err = e;
                    }
                }
            }
            match recovered {
                Some(r) => r,
                None => return last_err.into_http_response(),
            }
        }
    };

    // L3 self-healing on 409 Conflict (M1 whole-body fallback + M2 missing-blob partial resend + M3 missing-chunk).
    if resp.status == StatusCode::CONFLICT
        && let Some(retry_reason) = resp.retry_reason
    {
        state
            .metrics
            .retry_409_total
            .fetch_add(1, Ordering::Relaxed);
        trace.retry_409 = true;
        trace.retry_reason = Some(retry_reason.as_str().to_string());
        warn!(reason = %retry_reason, req_id = %req_id, "Received 409 Conflict from Origin; self-healing");

        let missing_indices = resp.missing_indices.clone();
        match retry_reason {
            RetryReason::MissingBase => {
                if let Some(base_sha) = attempt.base_sha256 {
                    state.base_cache.evict(tenant_scope, base_sha);
                }
            }
            RetryReason::MissingBlob => {
                if missing_indices.is_empty() {
                    for span in &attempt.plan.stripped_spans {
                        state
                            .blob_index
                            .invalidate(&target.id, tenant_scope, span.sha256);
                    }
                } else {
                    for &idx in &missing_indices {
                        if let Some(span) = attempt.plan.stripped_spans.get(idx) {
                            state
                                .blob_index
                                .invalidate(&target.id, tenant_scope, span.sha256);
                        }
                    }
                }
            }
            RetryReason::MissingChunk => {
                if missing_indices.is_empty() {
                    for sha in &attempt.cdc_referenced_hashes {
                        state.chunk_index.invalidate(&target.id, tenant_scope, *sha);
                    }
                } else {
                    for &idx in &missing_indices {
                        if let Some(sha) = attempt.cdc_referenced_hashes.get(idx) {
                            state.chunk_index.invalidate(&target.id, tenant_scope, *sha);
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
                        .invalidate(&target.id, tenant_scope, span.sha256);
                }
                for sha in &attempt.cdc_referenced_hashes {
                    state.chunk_index.invalidate(&target.id, tenant_scope, *sha);
                }
            }
        }

        let fallback_raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };

        let use_partial_blob_retry = retry_reason == RetryReason::MissingBlob
            && caps.missing_blob_retry
            && !missing_indices.is_empty()
            && attempt.plan.stripped_spans.len() > 1
            && missing_indices.len() < attempt.plan.stripped_spans.len();

        let fallback_attempt = if use_partial_blob_retry {
            let missing_set: HashSet<usize> = missing_indices.iter().copied().collect();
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
            let pool_ref = Arc::clone(&state.zstd_pool);
            let skel_for_zstd = partial_skel.clone();
            let compressed = match tokio::task::spawn_blocking(move || {
                pool_ref.compress_sync(&skel_for_zstd, None, false)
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
                cdc_referenced_hashes: Vec::new(),
                cdc_hit_chunks: 0,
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
            let pool_ref = Arc::clone(&state.zstd_pool);
            let raw_clone = fallback_raw.clone();
            let compressed = match tokio::task::spawn_blocking(move || {
                pool_ref.compress_sync(&raw_clone, None, false)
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
                cdc_referenced_hashes: Vec::new(),
                cdc_hit_chunks: 0,
                plan: SkeletonPlan {
                    stripped_spans: Vec::new(),
                    new_spans: prepared.all_scanned_spans,
                    wire_body: fallback_raw,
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
        let retry_resp = match send_vg_request_to_target(
            &state,
            &target,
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
            Err(err) => return err.into_http_response(),
        };
        trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
        trace.is_multiplexed = retry_resp.is_multiplexed;
        trace.quic_stats_before = retry_resp.quic_stats_before;
        return finalize_edge_response(
            &state,
            &target,
            retry_resp,
            tenant_scope,
            &return_decision,
            trace,
        );
    }

    if resp.status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        state
            .metrics
            .fallback_415_total
            .fetch_add(1, Ordering::Relaxed);
        target.caps.mark_incompatible();
        let raw = match body_store.to_bytes() {
            Ok(b) => b,
            Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        if let Ok(hv) = HeaderValue::from_str(&raw.len().to_string()) {
            parts.headers.insert(CONTENT_LENGTH, hv);
        }
        trace.mode = "fallback_415_raw".into();
        let passthrough_caps = NegotiatedCaps::passthrough_only();
        match send_passthrough_bytes_to_target(
            &state,
            &target,
            parts,
            raw,
            &passthrough_caps,
            &return_decision,
            &req_id,
        )
        .await
        {
            Ok(ok_resp) => {
                trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
                return finalize_edge_response(
                    &state,
                    &target,
                    ok_resp,
                    tenant_scope,
                    &return_decision,
                    trace,
                );
            }
            Err(e) => return e.into_http_response(),
        }
    }

    trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
    trace.is_multiplexed = resp.is_multiplexed;
    trace.quic_stats_before = resp.quic_stats_before;
    finalize_edge_response(&state, &target, resp, tenant_scope, &return_decision, trace)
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
    cdc_referenced_hashes: Vec<[u8; 32]>,
    cdc_hit_chunks: usize,
    plan: SkeletonPlan,
}

#[allow(clippy::too_many_arguments)]
async fn prepare_compressed_attempt(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    raw_bytes: Bytes,
    content_type: Option<String>,
    tenant_scope: [u8; 8],
    session_key: SessionKey,
    caps: &NegotiatedCaps,
    allow_delta_for_key: bool,
    fastcdc_enabled: bool,
) -> Result<PreparedRequest, CodecError> {
    let t_scan_start = Instant::now();
    let enable_blobs = caps.blob_dedup;
    let should_offload = raw_bytes.len() >= OFFLOAD_THRESHOLD_BYTES;

    let raw_for_scan = raw_bytes.clone();
    let ct_clone = content_type.clone();
    let scan_work = move || -> ([u8; 32], Vec<BlobSpan>) {
        let body_sha256 = compute_sha256(&raw_for_scan);
        let scanned = if enable_blobs {
            scan_blobs(
                &raw_for_scan,
                ct_clone.as_deref(),
                BlobScanConfig::default(),
            )
        } else {
            Vec::new()
        };
        (body_sha256, scanned)
    };
    let (body_sha256, scanned) = if should_offload {
        tokio::task::spawn_blocking(scan_work)
            .await
            .map_err(|e| CodecError::Zstd(format!("scan task panicked: {e}")))?
    } else {
        scan_work()
    };

    // M3 HasBlobs pre-probe for huge (>= 2 MiB) unacked attachments over origin-link!
    if caps.origin_link && !scanned.is_empty() {
        let huge_unacked: Vec<[u8; 32]> = scanned
            .iter()
            .filter(|s| {
                s.len >= HUGE_BLOB_PROBE_THRESHOLD_BYTES
                    && !state
                        .blob_index
                        .is_acked(&target.id, tenant_scope, s.sha256)
            })
            .map(|s| s.sha256)
            .collect();
        if !huge_unacked.is_empty()
            && let Some(present) = target.has_blobs(tenant_scope, huge_unacked.clone()).await
        {
            for (sha, hit) in huge_unacked.into_iter().zip(present) {
                if hit {
                    state.blob_index.mark_acked(&target.id, tenant_scope, sha);
                }
            }
        }
    }

    let base_cache = Arc::clone(&state.base_cache);
    let blob_index = Arc::clone(&state.blob_index);
    let chunk_index = Arc::clone(&state.chunk_index);
    let origin_id = Arc::clone(&target.id);
    let pool = Arc::clone(&state.zstd_pool);
    let allow_delta = allow_delta_for_key
        && (caps.encodings.contains(&VgEncoding::XvgDeltaZstd)
            || caps.encodings.contains(&VgEncoding::XvgSkelDeltaZstd));
    let allow_cdc = fastcdc_enabled
        && allow_delta_for_key
        && caps.fastcdc
        && caps.encodings.contains(&VgEncoding::XvgCdcZstd);
    let allow_skel_raw = caps.encodings.contains(&VgEncoding::XvgSkel);
    let cdc_cfg = CdcConfig::clamped(
        state.config.limits.fastcdc_min_chunk,
        state.config.limits.fastcdc_avg_chunk,
        state.config.limits.fastcdc_max_chunk,
    );
    let max_window_bytes = 1usize << pool.max_window_log().min(27);

    let work = move || -> Result<PreparedRequest, CodecError> {
        let plan = partition_and_build_skeletons(&raw_bytes, &scanned, |sha| {
            blob_index.is_acked(&origin_id, tenant_scope, *sha)
        })?;
        let blob_scan_ms = t_scan_start.elapsed().as_secs_f64() * 1000.0;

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

        let has_stripped = !plan.stripped_spans.is_empty();
        let exceeds_window = selected_base
            .as_ref()
            .is_some_and(|(_, b)| b.len().saturating_add(plan.wire_body.len()) > max_window_bytes);

        let cdc_eligible = allow_cdc && plan.wire_body.len() >= 16 * 1024;

        // Try Prefix Delta first when a confirmed base fits within the Zstd sliding window.
        let mut best_attempt: Option<EncodedAttempt> = None;
        if let Some((base_sha, ref base_bytes)) = selected_base
            && !exceeds_window
        {
            let outcome = pool.compress_sync(&plan.wire_body, Some(base_bytes.as_ref()), true)?;
            if let CompressOutcome::Compressed(zbytes) = outcome {
                let encoding = if has_stripped {
                    VgEncoding::XvgSkelDeltaZstd
                } else {
                    VgEncoding::XvgDeltaZstd
                };
                best_attempt = Some(EncodedAttempt {
                    encoding,
                    wire_payload: zbytes,
                    base_sha256: Some(base_sha),
                    cdc_referenced_hashes: Vec::new(),
                    cdc_hit_chunks: 0,
                    plan: plan.clone(),
                });
            }
        }

        // Engage M3 FastCDC hybrid engine when:
        // (1) Cold start (no confirmed session base — deduplicates shared system/tools across sessions), OR
        // (2) Ultra-long context exceeds 2^max_window_log (breaks the 4 MiB Zstd window cliff), OR
        // (3) Prefix Delta hit a weak ratio (e.g. middle-message edit/compaction) and FastCDC beats it!
        let should_try_cdc = cdc_eligible
            && match &best_attempt {
                None => true,
                Some(delta) => delta.wire_payload.len().saturating_mul(8) > plan.wire_body.len(),
            };

        if should_try_cdc
            && let Ok(cdc_plan) = encode_cdc_packet(&plan.wire_body, cdc_cfg, |sha| {
                chunk_index.is_acked(&origin_id, tenant_scope, *sha)
            })
            && let Ok(CompressOutcome::Compressed(cdc_zstd)) =
                pool.compress_sync(&cdc_plan.packet_bytes, None, false)
        {
            let use_cdc = match &best_attempt {
                None => {
                    // On cold start / past-window, use CDC whenever it stays below raw size
                    // so Turn 1 seeds OriginChunkCache and Turn 1 of sibling sessions hits immediately!
                    cdc_zstd.len().saturating_mul(100) < plan.wire_body.len().saturating_mul(98)
                        || cdc_plan.hit_chunks > 0
                }
                Some(delta) => cdc_zstd.len() < delta.wire_payload.len(),
            };
            if use_cdc {
                let encoding = if has_stripped {
                    VgEncoding::XvgSkelCdcZstd
                } else {
                    VgEncoding::XvgCdcZstd
                };
                best_attempt = Some(EncodedAttempt {
                    encoding,
                    wire_payload: cdc_zstd,
                    base_sha256: None,
                    cdc_referenced_hashes: cdc_plan.referenced_hashes,
                    cdc_hit_chunks: cdc_plan.hit_chunks,
                    plan: plan.clone(),
                });
            }
        }

        // Plain Zstd fallback when neither Delta nor FastCDC produced an attempt.
        if best_attempt.is_none() {
            let outcome = pool.compress_sync(&plan.wire_body, None, true)?;
            best_attempt = match outcome {
                CompressOutcome::Compressed(zbytes) => {
                    let encoding = if has_stripped {
                        VgEncoding::XvgSkelZstd
                    } else {
                        VgEncoding::XvgZstd
                    };
                    Some(EncodedAttempt {
                        encoding,
                        wire_payload: zbytes,
                        base_sha256: None,
                        cdc_referenced_hashes: Vec::new(),
                        cdc_hit_chunks: 0,
                        plan,
                    })
                }
                CompressOutcome::NegativeRatio => {
                    if has_stripped && allow_skel_raw {
                        Some(EncodedAttempt {
                            encoding: VgEncoding::XvgSkel,
                            wire_payload: plan.wire_body.clone(),
                            base_sha256: None,
                            cdc_referenced_hashes: Vec::new(),
                            cdc_hit_chunks: 0,
                            plan,
                        })
                    } else {
                        None
                    }
                }
            };
        }

        let compress_ms = t_comp.elapsed().as_secs_f64() * 1000.0;
        Ok(PreparedRequest {
            body_sha256,
            all_scanned_spans: scanned,
            attempt: best_attempt,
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

#[allow(clippy::too_many_arguments)]
async fn send_vg_request_to_target(
    state: &EdgeState,
    target: &OriginTarget,
    orig_parts: &http::request::Parts,
    attempt: &EncodedAttempt,
    body_sha256: [u8; 32],
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    req_id: &str,
) -> Result<OriginResponse, OriginCallError> {
    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));

    // M3 QUIC `origin-link` multiplexed binary tunnel with dynamic header dictionary!
    if let Some(ref quic) = target.quic_link {
        let mut hdr_pairs = Vec::with_capacity(orig_parts.headers.len());
        for (k, v) in &orig_parts.headers {
            let ks = k.as_str();
            if ks.eq_ignore_ascii_case("content-length")
                || ks.eq_ignore_ascii_case("transfer-encoding")
                || ks.eq_ignore_ascii_case("content-encoding")
            {
                continue;
            }
            hdr_pairs.push((ks.to_string(), v.as_bytes().to_vec()));
        }
        let vg = TunnelVgMeta {
            encoding: Some(attempt.encoding.as_str().to_string()),
            body_sha256: Some(body_sha256),
            skel_sha256: if attempt.encoding.has_skeleton() {
                Some(attempt.plan.wire_sha256)
            } else {
                None
            },
            base_sha256: attempt.base_sha256,
            stripped_blobs: if attempt.encoding.has_skeleton() {
                attempt.plan.stripped_spans.clone()
            } else {
                Vec::new()
            },
            new_blobs: if caps.new_blobs_align {
                attempt.plan.new_spans.clone()
            } else {
                Vec::new()
            },
            resp_pref: return_decision.resp_pref.to_string(),
        };
        let pq = orig_parts
            .uri
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
            .to_string();
        match quic
            .send_request(
                req_id.to_string(),
                orig_parts.method.to_string(),
                pq,
                &hdr_pairs,
                vg,
                attempt.wire_payload.clone(),
                timeout,
            )
            .await
        {
            Ok((rhead, rbody, _wire_sent, stats_before)) => {
                return Ok(origin_response_from_quic(rhead, rbody, stats_before));
            }
            Err(e) => {
                quic.invalidate().await;
                return Err(OriginCallError::Transport(e.to_string()));
            }
        }
    }

    // HTTP/1.1 or HTTP/2 (`origin_link_h2`) path
    let target_uri = build_origin_target_uri(&target.uri, &orig_parts.uri)
        .map_err(|e| OriginCallError::Internal(e.to_string()))?;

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

    inject_vg_common_headers(state, target, &mut headers, req_id, return_decision);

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

    if target.transport == OriginTransportMode::OriginLinkH2 {
        // HTTP/2 carries authority in `:authority`; an explicit mismatched `Host` header is rejected by hyper/h2.
        headers.remove(HOST);
    } else {
        ensure_host_header(&mut headers, &target.uri);
    }

    let mut builder = Request::builder()
        .method(orig_parts.method.clone())
        .uri(target_uri);
    if target.transport == OriginTransportMode::OriginLinkH2 {
        builder = builder.version(http::Version::HTTP_2);
    }
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let req = builder
        .body(boxed_full(attempt.wire_payload.clone()))
        .map_err(|e| OriginCallError::Internal(e.to_string()))?;

    match tokio::time::timeout(timeout, target.client.request(req)).await {
        Ok(Ok(resp)) => Ok(origin_response_from_http(
            resp,
            target.transport == OriginTransportMode::OriginLinkH2,
        )),
        Ok(Err(e)) => {
            error!(origin = %target.id, error = %e, "Edge -> Origin request failed");
            Err(OriginCallError::Transport(e.to_string()))
        }
        Err(_) => Err(OriginCallError::Timeout),
    }
}

async fn send_passthrough_bytes_to_target(
    state: &EdgeState,
    target: &OriginTarget,
    mut parts: http::request::Parts,
    raw: Bytes,
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    req_id: &str,
) -> Result<OriginResponse, OriginCallError> {
    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));

    if let Some(ref quic) = target.quic_link {
        let mut hdr_pairs = Vec::with_capacity(parts.headers.len());
        for (k, v) in &parts.headers {
            hdr_pairs.push((k.as_str().to_string(), v.as_bytes().to_vec()));
        }
        let vg = TunnelVgMeta {
            encoding: None,
            resp_pref: return_decision.resp_pref.to_string(),
            ..Default::default()
        };
        let pq = parts
            .uri
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
            .to_string();
        return match quic
            .send_request(
                req_id.to_string(),
                parts.method.to_string(),
                pq,
                &hdr_pairs,
                vg,
                raw,
                timeout,
            )
            .await
        {
            Ok((rhead, rbody, _, stats_before)) => {
                Ok(origin_response_from_quic(rhead, rbody, stats_before))
            }
            Err(e) => {
                quic.invalidate().await;
                Err(OriginCallError::Transport(e.to_string()))
            }
        };
    }

    let target_uri = build_origin_target_uri(&target.uri, &parts.uri)
        .map_err(|e| OriginCallError::Internal(e.to_string()))?;
    parts.uri = target_uri;
    if caps.protocol_compatible {
        inject_vg_common_headers(state, target, &mut parts.headers, req_id, return_decision);
    }
    if target.transport == OriginTransportMode::OriginLinkH2 {
        parts.headers.remove(HOST);
        parts.version = http::Version::HTTP_2;
    } else {
        ensure_host_header(&mut parts.headers, &target.uri);
    }

    let req = Request::from_parts(parts, boxed_full(raw));
    match tokio::time::timeout(timeout, target.client.request(req)).await {
        Ok(Ok(resp)) => Ok(origin_response_from_http(
            resp,
            target.transport == OriginTransportMode::OriginLinkH2,
        )),
        Ok(Err(e)) => Err(OriginCallError::Transport(e.to_string())),
        Err(_) => Err(OriginCallError::Timeout),
    }
}

async fn forward_passthrough_bytes_with_failover(
    state: &Arc<EdgeState>,
    candidates: &[Arc<OriginTarget>],
    parts: http::request::Parts,
    raw: Bytes,
    return_decision: &ReturnDecision,
    req_id: &str,
    mut trace: TraceContext,
) -> Response<BoxedBody> {
    let tenant_scope = tenant_scope_from_headers(&parts.headers);
    let mut last_err = None;
    for (idx, target) in candidates.iter().enumerate() {
        if idx > 0 {
            state
                .metrics
                .origin_failover_total
                .fetch_add(1, Ordering::Relaxed);
        }
        let caps = target.caps.current();
        trace.socket_monitor = Arc::clone(&target.socket_monitor);
        trace.tcp_before = target.socket_monitor.sample_latest();
        trace.connects_before = target.socket_monitor.connect_count();
        let t_origin = Instant::now();
        match send_passthrough_bytes_to_target(
            state,
            target,
            parts.clone(),
            raw.clone(),
            &caps,
            return_decision,
            req_id,
        )
        .await
        {
            Ok(resp) => {
                target.mark_success();
                trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
                trace.is_multiplexed = resp.is_multiplexed;
                trace.quic_stats_before = resp.quic_stats_before;
                return finalize_edge_response(
                    state,
                    target,
                    resp,
                    tenant_scope,
                    return_decision,
                    trace,
                );
            }
            Err(e) => {
                target.mark_failure();
                last_err = Some(e);
            }
        }
    }
    last_err
        .unwrap_or_else(|| OriginCallError::Transport("no origin candidates".into()))
        .into_http_response()
}

async fn forward_passthrough_with_failover(
    state: &Arc<EdgeState>,
    candidates: &[Arc<OriginTarget>],
    mut parts: http::request::Parts,
    body: BoxedBody,
    return_decision: &ReturnDecision,
    req_id: &str,
    mut trace: TraceContext,
) -> Response<BoxedBody> {
    let tenant_scope = tenant_scope_from_headers(&parts.headers);
    let target = Arc::clone(&candidates[0]);
    let caps = target.caps.current();

    // If using QUIC origin-link, collect streaming passthrough body (typically small or GET)
    // and dispatch cleanly with multi-origin failover.
    if target.quic_link.is_some()
        || (candidates.len() > 1
            && matches!(parts.method, Method::GET | Method::HEAD | Method::DELETE))
    {
        let collected = match body.collect().await {
            Ok(c) => c.to_bytes(),
            Err(e) => return simple_response(StatusCode::BAD_REQUEST, &e.to_string()),
        };
        return forward_passthrough_bytes_with_failover(
            state,
            candidates,
            parts,
            collected,
            return_decision,
            req_id,
            trace,
        )
        .await;
    }

    let target_uri = match build_origin_target_uri(&target.uri, &parts.uri) {
        Ok(u) => u,
        Err(e) => return simple_response(StatusCode::BAD_GATEWAY, &e.to_string()),
    };
    parts.uri = target_uri;
    if caps.protocol_compatible {
        inject_vg_common_headers(state, &target, &mut parts.headers, req_id, return_decision);
    }
    if target.transport == OriginTransportMode::OriginLinkH2 {
        parts.headers.remove(HOST);
        parts.version = http::Version::HTTP_2;
    } else {
        ensure_host_header(&mut parts.headers, &target.uri);
    }

    let req = Request::from_parts(parts, body);
    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));
    trace.socket_monitor = Arc::clone(&target.socket_monitor);
    trace.tcp_before = target.socket_monitor.sample_latest();
    trace.connects_before = target.socket_monitor.connect_count();
    let t_origin = Instant::now();
    match tokio::time::timeout(timeout, target.client.request(req)).await {
        Ok(Ok(resp)) => {
            target.mark_success();
            trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
            let orig_resp = origin_response_from_http(
                resp,
                target.transport == OriginTransportMode::OriginLinkH2,
            );
            trace.is_multiplexed = orig_resp.is_multiplexed;
            finalize_edge_response(
                state,
                &target,
                orig_resp,
                tenant_scope,
                return_decision,
                trace,
            )
        }
        Ok(Err(e)) => {
            target.mark_failure();
            error!(origin = %target.id, error = %e, "Edge passthrough request failed");
            simple_response(StatusCode::BAD_GATEWAY, &format!("origin error: {e}"))
        }
        Err(_) => {
            target.mark_failure();
            simple_response(StatusCode::GATEWAY_TIMEOUT, "origin timeout")
        }
    }
}

fn origin_response_from_http(resp: Response<Incoming>, is_multiplexed: bool) -> OriginResponse {
    let (parts, incoming) = resp.into_parts();
    let ack_base = parts
        .headers
        .get(X_VG_ACK_BASE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| decode_sha256_hex(s).ok());
    let ack_blobs = parts
        .headers
        .get(X_VG_ACK_BLOBS)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| decode_ack_blobs(s).ok())
        .unwrap_or_default();
    let ack_chunks = parts
        .headers
        .get(X_VG_ACK_CHUNKS)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| decode_ack_blobs(s).ok())
        .unwrap_or_default();
    let resp_dict = parts
        .headers
        .get(X_VG_RESP_DICT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let retry_reason = parts
        .headers
        .get(X_VG_RETRY)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| RetryReason::parse(s).ok());
    let missing_indices = parts
        .headers
        .get(X_VG_MISSING_CHUNKS)
        .or_else(|| parts.headers.get(X_VG_MISSING_BLOBS))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| decode_missing_blobs(s).ok())
        .unwrap_or_default();

    OriginResponse {
        status: parts.status,
        headers: parts.headers,
        body: boxed_incoming(incoming),
        ack_base,
        ack_blobs,
        ack_chunks,
        resp_dict,
        retry_reason,
        missing_indices,
        is_multiplexed,
        quic_stats_before: None,
    }
}

fn origin_response_from_quic(
    head: vg_proto::TunnelResponseHead,
    body: BoxedBody,
    quic_stats_before: QuicStatsSnapshot,
) -> OriginResponse {
    let status = StatusCode::from_u16(head.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut headers = HeaderMap::new();
    for (k, v) in head.headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_bytes(&v),
        ) {
            headers.append(name, val);
        }
    }
    let retry_reason = head
        .retry_reason
        .as_deref()
        .and_then(|s| RetryReason::parse(s).ok());

    OriginResponse {
        status,
        headers,
        body,
        ack_base: head.ack_base,
        ack_blobs: head.ack_blobs,
        ack_chunks: head.ack_chunks,
        resp_dict: head.resp_dict,
        retry_reason,
        missing_indices: head.missing_indices,
        is_multiplexed: true,
        quic_stats_before: Some(quic_stats_before),
    }
}

fn finalize_edge_response(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    resp: OriginResponse,
    tenant_scope: [u8; 8],
    return_decision: &ReturnDecision,
    trace: TraceContext,
) -> Response<BoxedBody> {
    if let Some(sha) = resp.ack_base {
        state.base_cache.mark_acked(tenant_scope, sha);
    }
    for h in resp.ack_blobs {
        state.blob_index.mark_acked(&target.id, tenant_scope, h);
    }
    for c in resp.ack_chunks {
        state.chunk_index.mark_acked(&target.id, tenant_scope, c);
    }

    let mut headers = resp.headers;
    let header_raw_down_hint = headers
        .get(X_VG_RAW_DOWN_BYTES)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    strip_hop_by_hop(&mut headers);
    strip_vg_headers(&mut headers);

    let status = resp.status;
    let status_u16 = status.as_u16();
    let origin_enc = headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("raw")
        .trim()
        .to_ascii_lowercase();

    let boxed = resp.body;
    match return_decision.edge_action {
        EdgeReturnAction::StreamDecompressZstd if origin_enc == "zstd" => {
            let dict_bytes = resp.resp_dict.as_deref().and_then(resolve_resp_dict);
            let label = match resp.resp_dict.as_deref() {
                Some(id) if dict_bytes.is_some() => format!("zstd({id})->raw"),
                _ => "zstd->raw".into(),
            };
            match StreamTransform::zstd_decode_with_dict(dict_bytes) {
                Ok(transform) => {
                    headers.remove(CONTENT_ENCODING);
                    headers.remove(CONTENT_LENGTH);
                    let wire_counter = Arc::new(AtomicU64::new(0));
                    let counted_in = CountingBody::wrap(boxed, Arc::clone(&wire_counter));
                    let decoded = TransformBody::wrap(counted_in, transform);
                    let tracked = TelemetryBody::wrap(
                        decoded,
                        Arc::clone(state),
                        trace,
                        status_u16,
                        label,
                        Some(wire_counter),
                        None,
                        header_raw_down_hint,
                        target.quic_link.clone(),
                    );
                    let mut builder = Response::builder()
                        .status(status)
                        .version(http::Version::HTTP_11);
                    if let Some(h) = builder.headers_mut() {
                        *h = headers;
                    }
                    return builder.body(tracked).unwrap();
                }
                Err(e) => {
                    warn!(error = %e, "Failed to init Edge zstd streaming decoder");
                }
            }
        }
        EdgeReturnAction::StreamTranscodeZstdToGzip { level } if origin_enc == "zstd" => {
            let dict_bytes = resp.resp_dict.as_deref().and_then(resolve_resp_dict);
            let label = match resp.resp_dict.as_deref() {
                Some(id) if dict_bytes.is_some() => format!("zstd({id})->gzip"),
                _ => "zstd->gzip".into(),
            };
            match StreamTransform::zstd_decode_with_dict(dict_bytes) {
                Ok(dec_transform) => {
                    headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                    headers.remove(CONTENT_LENGTH);
                    let wire_counter = Arc::new(AtomicU64::new(0));
                    let raw_counter = Arc::new(AtomicU64::new(0));
                    let counted_in = CountingBody::wrap(boxed, Arc::clone(&wire_counter));
                    let decoded = TransformBody::wrap(counted_in, dec_transform);
                    let counted_raw = CountingBody::wrap(decoded, Arc::clone(&raw_counter));
                    let gzipped =
                        TransformBody::wrap(counted_raw, StreamTransform::gzip_encode(level));
                    let tracked = TelemetryBody::wrap(
                        gzipped,
                        Arc::clone(state),
                        trace,
                        status_u16,
                        label,
                        Some(wire_counter),
                        Some(raw_counter),
                        header_raw_down_hint,
                        target.quic_link.clone(),
                    );
                    let mut builder = Response::builder()
                        .status(status)
                        .version(http::Version::HTTP_11);
                    if let Some(h) = builder.headers_mut() {
                        *h = headers;
                    }
                    return builder.body(tracked).unwrap();
                }
                Err(e) => {
                    warn!(error = %e, "Failed to init Edge zstd->gzip streaming transcoder");
                }
            }
        }
        _ => {}
    }

    let tracked = TelemetryBody::wrap(
        boxed,
        Arc::clone(state),
        trace,
        status_u16,
        origin_enc,
        None,
        None,
        header_raw_down_hint,
        target.quic_link.clone(),
    );
    let mut builder = Response::builder()
        .status(status)
        .version(http::Version::HTTP_11);
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    builder.body(tracked).unwrap()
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
    raw_down_counter: Option<Arc<AtomicU64>>,
    raw_down_hint: Option<u64>,
    trailer_raw_down: Option<u64>,
    quic_link: Option<Arc<OriginQuicLink>>,
}

impl TelemetryBody {
    #[allow(clippy::too_many_arguments)]
    fn wrap(
        inner: BoxedBody,
        state: Arc<EdgeState>,
        trace: TraceContext,
        status: u16,
        return_encoding: String,
        wire_in_counter: Option<Arc<AtomicU64>>,
        raw_down_counter: Option<Arc<AtomicU64>>,
        raw_down_hint: Option<u64>,
        quic_link: Option<Arc<OriginQuicLink>>,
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
            raw_down_counter,
            raw_down_hint,
            trailer_raw_down: None,
            quic_link,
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
        let raw_down_bytes = if let Some(raw_c) = self.raw_down_counter.as_ref() {
            raw_c.load(Ordering::Relaxed)
        } else if self.wire_in_counter.is_some() {
            self.out_bytes
        } else {
            self.trailer_raw_down
                .or(self.raw_down_hint)
                .or_else(|| {
                    self.quic_link
                        .as_ref()
                        .and_then(|q| q.take_resp_raw_down_bytes(&trace.req_id))
                })
                .unwrap_or(self.out_bytes)
                .max(wire_down_bytes)
        };

        let conn_card = if let Some(q_before) = trace.quic_stats_before {
            let q_after = self.quic_link.as_ref().and_then(|q| q.stats_snapshot());
            trace.socket_monitor.observer().build_quic_conn_card(
                q_before,
                q_after,
                trace.wire_up_bytes,
                wire_down_bytes,
            )
        } else {
            let tcp_after = trace.socket_monitor.sample_latest();
            trace.socket_monitor.observer().build_conn_card(
                trace.tcp_before,
                tcp_after,
                trace.connects_before,
                trace.wire_up_bytes,
                wire_down_bytes,
                trace.concurrent_inflight || trace.is_multiplexed,
            )
        };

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
            client_out_bytes: self.out_bytes,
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
        loop {
            match Pin::new(&mut this.inner).poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(frame))) => {
                    if let Some(d) = frame.data_ref() {
                        this.out_bytes += d.len() as u64;
                        return Poll::Ready(Some(Ok(frame)));
                    }
                    match frame.into_trailers() {
                        Ok(mut trailers) => {
                            if let Some(val) = trailers
                                .remove(X_VG_RAW_DOWN_BYTES)
                                .and_then(|v| v.to_str().ok().map(str::to_string))
                                .and_then(|s| s.trim().parse::<u64>().ok())
                            {
                                this.trailer_raw_down = Some(val);
                            }
                            if trailers.is_empty() {
                                continue;
                            }
                            return Poll::Ready(Some(Ok(Frame::trailers(trailers))));
                        }
                        Err(other) => return Poll::Ready(Some(Ok(other))),
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    this.emit_final();
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    this.emit_final();
                    return Poll::Ready(None);
                }
            }
        }
    }
}

fn inject_vg_common_headers(
    state: &EdgeState,
    target: &OriginTarget,
    headers: &mut HeaderMap,
    req_id: &str,
    return_decision: &ReturnDecision,
) {
    let auth = sign_auth(
        &target.shared_secret,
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
    headers.insert(http::header::TE, HeaderValue::from_static("trailers"));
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
    headers.remove(http::header::TRAILER);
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
