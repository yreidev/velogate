use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use bytes::Bytes;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, USER_AGENT};
use http::{HeaderValue, Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use tracing::warn;
use ulid::Ulid;
use vg_cache::extract_session_key;
use vg_codec::{BodyStore, CodecError, CompressOutcome, SkeletonPlan, strip_blobs};
use vg_proto::{
    BlobSpan, NegotiatedCaps, NodeStatus, OriginTransportMode, RetryReason, VgEncoding,
    compute_sha256, strip_vg_headers, tenant_scope_from_headers,
};
use vg_sse::{BoxedBody, ReturnDecision, boxed_incoming};

use crate::origin_pool::OriginTarget;
use crate::telemetry::key_fingerprint_from_headers;

use super::compress::{EncodedAttempt, prepare_compressed_attempt};
use super::forward::{
    OriginCallError, OriginResponse, forward_passthrough_bytes_with_failover,
    forward_passthrough_with_failover, json_response, read_into_store,
    send_passthrough_bytes_to_target, send_vg_request_to_target, simple_response, strip_hop_by_hop,
    text_response,
};
use super::response::{TraceContext, finalize_edge_response};
use super::{ActivePolicy, EdgeState};

struct InflightDropGuard<'a>(&'a AtomicU64);
impl Drop for InflightDropGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) async fn handle_request(
    state: Arc<EdgeState>,
    req: Request<Incoming>,
) -> Response<BoxedBody> {
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        return healthz_response(&state);
    }

    if req.method() == Method::GET && req.uri().path() == "/metrics" {
        return prometheus_metrics_response(&state);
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
        return passthrough_stored_body(
            &state,
            &candidates,
            parts,
            &body_store,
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
            trace.mode = "queue_bypass".into();
            trace.raw_up_bytes = body_store.len() as u64;
            trace.wire_up_bytes = body_store.len() as u64;
            return passthrough_stored_body(
                &state,
                &candidates,
                parts,
                &body_store,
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
        return passthrough_stored_body(
            &state,
            &candidates,
            parts,
            &body_store,
            &return_decision,
            &req_id,
            trace,
        )
        .await;
    };

    record_attempt_metrics(&state, &attempt, &mut trace);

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

    let resp = match first_resp {
        Ok(r) => {
            target.mark_success();
            r
        }
        Err(first_err) => {
            target.mark_failure();
            match failover_to_alt_origins(
                &state,
                &policy,
                &candidates,
                &parts,
                &body_store,
                &attempt,
                prepared.body_sha256,
                &prepared.all_scanned_spans,
                &mut trace,
                first_err,
            )
            .await
            {
                Ok((ok_resp, alt_target, alt_caps, alt_return)) => {
                    target = alt_target;
                    caps = alt_caps;
                    return_decision = alt_return;
                    ok_resp
                }
                Err(resp) => return resp,
            }
        }
    };

    // L3 self-healing on 409 Conflict (M1 whole-body fallback + M2 missing-blob partial resend + M3 missing-chunk).
    if resp.status == StatusCode::CONFLICT
        && let Some(retry_reason) = resp.retry_reason
    {
        return handle_conflict_retry(
            &state,
            &target,
            &parts,
            &body_store,
            &attempt,
            prepared.body_sha256,
            prepared.all_scanned_spans,
            &caps,
            &return_decision,
            tenant_scope,
            &req_id,
            retry_reason,
            resp.missing_indices,
            t_origin,
            trace,
        )
        .await;
    }

    if resp.status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        return handle_415_fallback(
            &state,
            &target,
            parts,
            &body_store,
            tenant_scope,
            &return_decision,
            &req_id,
            t_origin,
            trace,
        )
        .await;
    }

    trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
    trace.is_multiplexed = resp.is_multiplexed;
    trace.quic_stats_before = resp.quic_stats_before;
    finalize_edge_response(&state, &target, resp, tenant_scope, &return_decision, trace)
}

fn healthz_response(state: &EdgeState) -> Response<BoxedBody> {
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
    json_response(code, &body)
}

fn prometheus_metrics_response(state: &EdgeState) -> Response<BoxedBody> {
    let m = &state.metrics;
    let rt = state.runtime_stats();
    let pool = state.pool.load();
    let compat = u8::from(rt.protocol_compatible);
    let body = format!(
        "# HELP velogate_edge_requests_total Total HTTP requests handled by VeloGate Edge.\n\
         # TYPE velogate_edge_requests_total counter\n\
         velogate_edge_requests_total {}\n\
         # HELP velogate_edge_compressed_total Requests compressed by the VeloGate outbound pipeline.\n\
         # TYPE velogate_edge_compressed_total counter\n\
         velogate_edge_compressed_total {}\n\
         # HELP velogate_edge_passthrough_total Requests forwarded without outbound compression.\n\
         # TYPE velogate_edge_passthrough_total counter\n\
         velogate_edge_passthrough_total {}\n\
         # HELP velogate_edge_delta_hits_total Requests hitting Zstd Prefix Delta compression.\n\
         # TYPE velogate_edge_delta_hits_total counter\n\
         velogate_edge_delta_hits_total {}\n\
         # HELP velogate_edge_cdc_hits_total Requests encoded with FastCDC hybrid chunking.\n\
         # TYPE velogate_edge_cdc_hits_total counter\n\
         velogate_edge_cdc_hits_total {}\n\
         # HELP velogate_edge_blob_strip_hits_total Requests with L1 content-addressed blobs stripped.\n\
         # TYPE velogate_edge_blob_strip_hits_total counter\n\
         velogate_edge_blob_strip_hits_total {}\n\
         # HELP velogate_edge_retry_409_total Transparent 409 cache-miss self-healing retries.\n\
         # TYPE velogate_edge_retry_409_total counter\n\
         velogate_edge_retry_409_total {}\n\
         # HELP velogate_edge_fallback_415_total Fail-closed 415 passthrough fallbacks.\n\
         # TYPE velogate_edge_fallback_415_total counter\n\
         velogate_edge_fallback_415_total {}\n\
         # HELP velogate_edge_queue_bypass_total Requests bypassed due to compression queue timeout.\n\
         # TYPE velogate_edge_queue_bypass_total counter\n\
         velogate_edge_queue_bypass_total {}\n\
         # HELP velogate_edge_origin_failover_total Multi-origin failover reroutes.\n\
         # TYPE velogate_edge_origin_failover_total counter\n\
         velogate_edge_origin_failover_total {}\n\
         # HELP velogate_edge_raw_up_bytes_total Raw outbound request payload bytes before optimization.\n\
         # TYPE velogate_edge_raw_up_bytes_total counter\n\
         velogate_edge_raw_up_bytes_total {}\n\
         # HELP velogate_edge_wire_up_bytes_total Compressed wire outbound payload bytes.\n\
         # TYPE velogate_edge_wire_up_bytes_total counter\n\
         velogate_edge_wire_up_bytes_total {}\n\
         # HELP velogate_edge_active_inflight Currently active in-flight HTTP requests.\n\
         # TYPE velogate_edge_active_inflight gauge\n\
         velogate_edge_active_inflight {}\n\
         # HELP velogate_edge_base_cache_bytes Current LZ4 BaseCache memory usage in bytes.\n\
         # TYPE velogate_edge_base_cache_bytes gauge\n\
         velogate_edge_base_cache_bytes {}\n\
         # HELP velogate_edge_base_cache_entries Current number of LZ4 BaseCache entries.\n\
         # TYPE velogate_edge_base_cache_entries gauge\n\
         velogate_edge_base_cache_entries {}\n\
         # HELP velogate_edge_blob_index_entries Current zero-plaintext EdgeBlobIndex entry count.\n\
         # TYPE velogate_edge_blob_index_entries gauge\n\
         velogate_edge_blob_index_entries {}\n\
         # HELP velogate_edge_inflight_body_bytes Current in-flight request body buffer bytes.\n\
         # TYPE velogate_edge_inflight_body_bytes gauge\n\
         velogate_edge_inflight_body_bytes {}\n\
         # HELP velogate_edge_rss_bytes Process resident set size in bytes.\n\
         # TYPE velogate_edge_rss_bytes gauge\n\
         velogate_edge_rss_bytes {}\n\
         # HELP velogate_edge_rtt_ms Last observed origin transport RTT in milliseconds.\n\
         # TYPE velogate_edge_rtt_ms gauge\n\
         velogate_edge_rtt_ms {:.3}\n\
         # HELP velogate_edge_protocol_compatible Whether at least one origin supports VeloGate protocol (1=yes).\n\
         # TYPE velogate_edge_protocol_compatible gauge\n\
         velogate_edge_protocol_compatible {}\n\
         # HELP velogate_edge_origins_total Configured origin targets in the HRW pool.\n\
         # TYPE velogate_edge_origins_total gauge\n\
         velogate_edge_origins_total {}\n\
         # HELP velogate_edge_policy_version Active runtime policy version.\n\
         # TYPE velogate_edge_policy_version gauge\n\
         velogate_edge_policy_version {}\n",
        m.requests_total.load(Ordering::Relaxed),
        m.compressed_total.load(Ordering::Relaxed),
        m.passthrough_total.load(Ordering::Relaxed),
        m.delta_hits.load(Ordering::Relaxed),
        m.cdc_hits.load(Ordering::Relaxed),
        m.blob_strip_hits.load(Ordering::Relaxed),
        m.retry_409_total.load(Ordering::Relaxed),
        m.fallback_415_total.load(Ordering::Relaxed),
        m.queue_bypass_total.load(Ordering::Relaxed),
        m.origin_failover_total.load(Ordering::Relaxed),
        m.raw_up_bytes.load(Ordering::Relaxed),
        m.wire_up_bytes.load(Ordering::Relaxed),
        m.active_inflight.load(Ordering::Relaxed),
        rt.base_cache_bytes,
        rt.base_cache_entries,
        rt.blob_index_entries,
        rt.inflight_bytes,
        rt.rss_bytes,
        rt.rtt_ms,
        compat,
        pool.targets().len(),
        state.current_policy_version(),
    );
    text_response(
        StatusCode::OK,
        "text/plain; version=0.0.4; charset=utf-8",
        body,
    )
}

async fn passthrough_stored_body(
    state: &Arc<EdgeState>,
    candidates: &[Arc<OriginTarget>],
    mut parts: http::request::Parts,
    body_store: &BodyStore,
    return_decision: &ReturnDecision,
    req_id: &str,
    trace: TraceContext,
) -> Response<BoxedBody> {
    let raw = match body_store.to_bytes() {
        Ok(b) => b,
        Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if let Ok(hv) = HeaderValue::from_str(&raw.len().to_string()) {
        parts.headers.insert(CONTENT_LENGTH, hv);
    }
    forward_passthrough_bytes_with_failover(
        state,
        candidates,
        parts,
        raw,
        return_decision,
        req_id,
        trace,
    )
    .await
}

fn record_attempt_metrics(state: &EdgeState, attempt: &EncodedAttempt, trace: &mut TraceContext) {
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
}

#[allow(clippy::too_many_arguments)]
async fn failover_to_alt_origins(
    state: &Arc<EdgeState>,
    policy: &ActivePolicy,
    candidates: &[Arc<OriginTarget>],
    parts: &http::request::Parts,
    body_store: &BodyStore,
    attempt: &EncodedAttempt,
    body_sha256: [u8; 32],
    all_scanned_spans: &[BlobSpan],
    trace: &mut TraceContext,
    first_err: OriginCallError,
) -> Result<
    (
        OriginResponse,
        Arc<OriginTarget>,
        Arc<NegotiatedCaps>,
        ReturnDecision,
    ),
    Response<BoxedBody>,
> {
    if candidates.len() <= 1 {
        return Err(first_err.into_http_response());
    }
    let mut last_err = first_err;
    let fallback_raw = body_store
        .to_bytes()
        .map_err(|e| simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    let pool_ref = Arc::clone(&state.zstd_pool);
    let raw_for_zstd = fallback_raw.clone();
    let failover_zstd =
        tokio::task::spawn_blocking(move || pool_ref.compress_sync(&raw_for_zstd, None, false))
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
                    new_spans: all_scanned_spans.to_vec(),
                    wire_body: fallback_raw.clone(),
                    wire_sha256: body_sha256,
                    canonical_skeleton: Bytes::new(),
                    canonical_skel_sha256: attempt.plan.canonical_skel_sha256,
                },
            };
            send_vg_request_to_target(
                state,
                alt,
                parts,
                &failover_attempt,
                body_sha256,
                &alt_caps,
                &alt_return,
                &alt_req_id,
            )
            .await
        } else {
            send_passthrough_bytes_to_target(
                state,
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
                trace.mode = format!("{}(failover)", trace.mode);
                return Ok((ok_resp, Arc::clone(alt), alt_caps, alt_return));
            }
            Err(e) => {
                alt.mark_failure();
                last_err = e;
            }
        }
    }
    Err(last_err.into_http_response())
}

#[allow(clippy::too_many_arguments)]
async fn handle_conflict_retry(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    parts: &http::request::Parts,
    body_store: &BodyStore,
    attempt: &EncodedAttempt,
    body_sha256: [u8; 32],
    all_scanned_spans: Vec<BlobSpan>,
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    tenant_scope: [u8; 8],
    req_id: &str,
    retry_reason: RetryReason,
    missing_indices: Vec<usize>,
    t_origin: Instant,
    mut trace: TraceContext,
) -> Response<BoxedBody> {
    state
        .metrics
        .retry_409_total
        .fetch_add(1, Ordering::Relaxed);
    trace.retry_409 = true;
    trace.retry_reason = Some(retry_reason.as_str().to_string());
    warn!(reason = %retry_reason, req_id = %req_id, "Received 409 Conflict from Origin; self-healing");

    invalidate_stale_caches(
        state,
        target,
        attempt,
        tenant_scope,
        retry_reason,
        &missing_indices,
    );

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
        match build_partial_blob_retry_attempt(state, attempt, &fallback_raw, &missing_indices)
            .await
        {
            Ok(a) => a,
            Err(resp) => return resp,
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
                new_spans: all_scanned_spans,
                wire_body: fallback_raw,
                wire_sha256: body_sha256,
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
        state,
        target,
        parts,
        &fallback_attempt,
        body_sha256,
        caps,
        return_decision,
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
    finalize_edge_response(
        state,
        target,
        retry_resp,
        tenant_scope,
        return_decision,
        trace,
    )
}

fn invalidate_stale_caches(
    state: &EdgeState,
    target: &OriginTarget,
    attempt: &EncodedAttempt,
    tenant_scope: [u8; 8],
    retry_reason: RetryReason,
    missing_indices: &[usize],
) {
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
                for &idx in missing_indices {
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
                for &idx in missing_indices {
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
}

async fn build_partial_blob_retry_attempt(
    state: &EdgeState,
    attempt: &EncodedAttempt,
    fallback_raw: &Bytes,
    missing_indices: &[usize],
) -> Result<EncodedAttempt, Response<BoxedBody>> {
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
    let partial_skel = strip_blobs(fallback_raw, &still_stripped)
        .map_err(|e| simple_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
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
            return Err(simple_response(
                StatusCode::BAD_GATEWAY,
                "failed to build missing-blob partial retry payload",
            ));
        }
    };
    Ok(EncodedAttempt {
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
    })
}

#[allow(clippy::too_many_arguments)]
async fn handle_415_fallback(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    mut parts: http::request::Parts,
    body_store: &BodyStore,
    tenant_scope: [u8; 8],
    return_decision: &ReturnDecision,
    req_id: &str,
    t_origin: Instant,
    mut trace: TraceContext,
) -> Response<BoxedBody> {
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
        state,
        target,
        parts,
        raw,
        &passthrough_caps,
        return_decision,
        req_id,
    )
    .await
    {
        Ok(ok_resp) => {
            trace.origin_ttfb_ms = t_origin.elapsed().as_secs_f64() * 1000.0;
            finalize_edge_response(state, target, ok_resp, tenant_scope, return_decision, trace)
        }
        Err(e) => e.into_http_response(),
    }
}
