use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{
    CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HOST, TRANSFER_ENCODING,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use tracing::error;
use vg_codec::{BodyStore, BodyWriter, CodecError, InflightBudget};
use vg_proto::auth::now_unix_secs;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_ACK_CHUNKS, X_VG_ACK_CHUNKS_ALL, X_VG_AUTH,
    X_VG_BASE_SHA256, X_VG_BLOBS, X_VG_BODY_SHA256, X_VG_MISSING_BLOBS, X_VG_MISSING_CHUNKS,
    X_VG_NEW_BLOBS, X_VG_NODE_ID, X_VG_ORIG_HOST, X_VG_REQ_ID, X_VG_RESP_DICT, X_VG_RESP_PREF,
    X_VG_RETRY, X_VG_SKEL_SHA256,
};
use vg_proto::{
    NegotiatedCaps, RetryReason, TunnelVgMeta, decode_ack_blobs, decode_missing_blobs,
    decode_sha256_hex, encode_blob_spans, encode_sha256_hex, sign_auth, strip_vg_headers,
    tenant_scope_from_request,
};
use vg_sse::{BoxedBody, ReturnDecision, boxed_full, boxed_incoming};

use crate::origin_pool::OriginTarget;
use crate::quic_client::{QuicCallError, QuicStatsSnapshot};

use super::EdgeState;
use super::compress::EncodedAttempt;
use super::response::{TraceContext, finalize_edge_response};

pub(super) struct OriginResponse {
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) body: BoxedBody,
    pub(super) ack_base: Option<[u8; 32]>,
    pub(super) ack_blobs: Vec<[u8; 32]>,
    pub(super) ack_chunks: Vec<[u8; 32]>,
    pub(super) ack_chunks_all: bool,
    pub(super) resp_dict: Option<String>,
    pub(super) retry_reason: Option<RetryReason>,
    pub(super) missing_indices: Vec<usize>,
    pub(super) is_multiplexed: bool,
    pub(super) quic_stats_before: Option<QuicStatsSnapshot>,
}

pub(super) enum OriginCallError {
    Transport(String),
    Timeout,
    Internal(String),
}

impl OriginCallError {
    pub(super) fn into_http_response(self) -> Response<BoxedBody> {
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_vg_request_to_target(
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

    // M3 QUIC `origin-link` multiplexed binary tunnel with automatic TCP HTTP/2 (`:9443`) fallback
    // whenever UDP `:9444` drops or fails handshake/transport.
    if let Some(quic) = target.active_quic_link() {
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
                target.mark_quic_recovered();
                return Ok(origin_response_from_quic(rhead, rbody, stats_before));
            }
            Err(QuicCallError::Timeout) => return Err(OriginCallError::Timeout),
            Err(QuicCallError::StaleConnection { conn_id, message }) => {
                quic.invalidate_if_id(conn_id).await;
                target.mark_quic_degraded(&message);
                state
                    .metrics
                    .quic_fallback_total
                    .fetch_add(1, Ordering::Relaxed);
                // Fall through immediately to TCP HTTP/2 (`:9443`) for zero-downtime delivery!
            }
            Err(QuicCallError::Transport(msg)) => {
                target.mark_quic_degraded(&msg);
                state
                    .metrics
                    .quic_fallback_total
                    .fetch_add(1, Ordering::Relaxed);
                // Fall through immediately to TCP HTTP/2 (`:9443`) for zero-downtime delivery!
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

    let is_h2 = target.uses_h2_http();
    if is_h2 {
        // HTTP/2 carries Origin authority in `:authority`; preserve downstream virtual host in
        // `X-VG-Orig-Host` so Origin multi-host `[[origin.routes]]` continues to match!
        if let Some(orig_host) = headers.remove(HOST) {
            headers.insert(X_VG_ORIG_HOST, orig_host);
        }
    } else {
        ensure_host_header(&mut headers, &target.uri);
    }

    let mut builder = Request::builder()
        .method(orig_parts.method.clone())
        .uri(target_uri);
    if is_h2 {
        builder = builder.version(http::Version::HTTP_2);
    }
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let req = builder
        .body(boxed_full(attempt.wire_payload.clone()))
        .map_err(|e| OriginCallError::Internal(e.to_string()))?;

    match tokio::time::timeout(timeout, target.client.request(req)).await {
        Ok(Ok(resp)) => Ok(origin_response_from_http(resp, is_h2)),
        Ok(Err(e)) => {
            error!(origin = %target.id, error = %e, "Edge -> Origin request failed");
            Err(OriginCallError::Transport(e.to_string()))
        }
        Err(_) => Err(OriginCallError::Timeout),
    }
}

pub(super) async fn send_passthrough_bytes_to_target(
    state: &EdgeState,
    target: &OriginTarget,
    mut parts: http::request::Parts,
    raw: Bytes,
    caps: &NegotiatedCaps,
    return_decision: &ReturnDecision,
    req_id: &str,
) -> Result<OriginResponse, OriginCallError> {
    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));

    if let Some(quic) = target.active_quic_link() {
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
        match quic
            .send_request(
                req_id.to_string(),
                parts.method.to_string(),
                pq,
                &hdr_pairs,
                vg,
                raw.clone(),
                timeout,
            )
            .await
        {
            Ok((rhead, rbody, _, stats_before)) => {
                target.mark_quic_recovered();
                return Ok(origin_response_from_quic(rhead, rbody, stats_before));
            }
            Err(QuicCallError::Timeout) => return Err(OriginCallError::Timeout),
            Err(QuicCallError::StaleConnection { conn_id, message }) => {
                quic.invalidate_if_id(conn_id).await;
                target.mark_quic_degraded(&message);
                state
                    .metrics
                    .quic_fallback_total
                    .fetch_add(1, Ordering::Relaxed);
                // Fall through immediately to TCP HTTP/2 (`:9443`)!
            }
            Err(QuicCallError::Transport(msg)) => {
                target.mark_quic_degraded(&msg);
                state
                    .metrics
                    .quic_fallback_total
                    .fetch_add(1, Ordering::Relaxed);
                // Fall through immediately to TCP HTTP/2 (`:9443`)!
            }
        }
    }

    let target_uri = build_origin_target_uri(&target.uri, &parts.uri)
        .map_err(|e| OriginCallError::Internal(e.to_string()))?;
    parts.uri = target_uri;
    if caps.protocol_compatible {
        inject_vg_common_headers(state, target, &mut parts.headers, req_id, return_decision);
    }
    let is_h2 = target.uses_h2_http();
    if is_h2 {
        if let Some(orig_host) = parts.headers.remove(HOST)
            && caps.protocol_compatible
        {
            parts.headers.insert(X_VG_ORIG_HOST, orig_host);
        }
        parts.version = http::Version::HTTP_2;
    } else {
        ensure_host_header(&mut parts.headers, &target.uri);
    }

    let req = Request::from_parts(parts, boxed_full(raw));
    match tokio::time::timeout(timeout, target.client.request(req)).await {
        Ok(Ok(resp)) => Ok(origin_response_from_http(resp, is_h2)),
        Ok(Err(e)) => Err(OriginCallError::Transport(e.to_string())),
        Err(_) => Err(OriginCallError::Timeout),
    }
}

pub(super) async fn forward_passthrough_bytes_with_failover(
    state: &Arc<EdgeState>,
    candidates: &[Arc<OriginTarget>],
    parts: http::request::Parts,
    raw: Bytes,
    return_decision: &ReturnDecision,
    req_id: &str,
    mut trace: TraceContext,
) -> Response<BoxedBody> {
    let raw_pq = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let tenant_scope = tenant_scope_from_request(&parts.headers, raw_pq);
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

pub(super) async fn forward_passthrough_with_failover(
    state: &Arc<EdgeState>,
    candidates: &[Arc<OriginTarget>],
    mut parts: http::request::Parts,
    body: BoxedBody,
    return_decision: &ReturnDecision,
    req_id: &str,
    mut trace: TraceContext,
) -> Response<BoxedBody> {
    let raw_pq = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let tenant_scope = tenant_scope_from_request(&parts.headers, raw_pq);
    let target = Arc::clone(&candidates[0]);
    let caps = target.caps.current();

    // If using active QUIC origin-link, collect streaming passthrough body with strict byte cap
    // (never unbounded `body.collect()`, preventing Edge OOM on large gzip/bypass uploads).
    if target.active_quic_link().is_some()
        || (candidates.len() > 1
            && matches!(parts.method, Method::GET | Method::HEAD | Method::DELETE))
    {
        let max_passthrough = if caps.max_decompressed_bytes > 0 {
            caps.max_decompressed_bytes
        } else {
            64 * 1024 * 1024
        };
        let collected = match collect_boxed_bounded(body, max_passthrough).await {
            Ok(b) => b,
            Err(CodecError::PayloadTooLarge { .. }) => {
                return simple_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
            }
            Err(e) => return simple_response(StatusCode::BAD_REQUEST, &e.to_string()),
        };
        trace.raw_up_bytes = collected.len() as u64;
        trace.wire_up_bytes = collected.len() as u64;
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
    let is_h2 = target.uses_h2_http();
    if is_h2 {
        if let Some(orig_host) = parts.headers.remove(HOST)
            && caps.protocol_compatible
        {
            parts.headers.insert(X_VG_ORIG_HOST, orig_host);
        }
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
            let orig_resp = origin_response_from_http(resp, is_h2);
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
    let (ack_chunks, ack_chunks_all) = match parts
        .headers
        .get(X_VG_ACK_CHUNKS)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        Some(val) if val.eq_ignore_ascii_case(X_VG_ACK_CHUNKS_ALL) => (Vec::new(), true),
        Some(val) => (decode_ack_blobs(val).unwrap_or_default(), false),
        None => (Vec::new(), false),
    };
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
        ack_chunks_all,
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
        ack_chunks_all: false,
        resp_dict: head.resp_dict,
        retry_reason,
        missing_indices: head.missing_indices,
        is_multiplexed: true,
        quic_stats_before: Some(quic_stats_before),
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

async fn collect_boxed_bounded(mut body: BoxedBody, limit: usize) -> Result<Bytes, CodecError> {
    let mut buf = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| {
            CodecError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                e.to_string(),
            ))
        })?;
        if let Ok(data) = frame.into_data() {
            if buf.len().saturating_add(data.len()) > limit {
                return Err(CodecError::PayloadTooLarge { limit });
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(Bytes::from(buf))
}

pub(super) async fn read_into_store(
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

pub(super) fn strip_hop_by_hop(headers: &mut HeaderMap) {
    // RFC 9110 §7.6.1: strip any headers nominated by the `Connection` header before removing it.
    let nominated: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .filter_map(|tok| HeaderName::from_bytes(tok.trim().as_bytes()).ok())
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

pub(super) fn simple_response(status: StatusCode, msg: &str) -> Response<BoxedBody> {
    let mut resp = Response::new(boxed_full(Bytes::from(msg.to_string())));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

pub(super) fn json_response(status: StatusCode, json: &str) -> Response<BoxedBody> {
    let mut resp = Response::new(boxed_full(Bytes::from(json.to_string())));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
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
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp
}
