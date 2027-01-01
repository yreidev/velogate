use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use tracing::{error, warn};
use vg_proto::auth::now_unix_secs;
use vg_proto::capabilities::CAPABILITIES_PATH;
use vg_proto::headers::{X_VG_AUTH, X_VG_NODE_ID, X_VG_ORIG_HOST, X_VG_REQ_ID, X_VG_RESP_PREF};
use vg_proto::{
    HasBlobsHttpReq, HasBlobsHttpResp, ORIGIN_LINK_HAS_BLOBS_PATH, RespPref, VgEncoding,
    decode_sha256_hex, strip_vg_headers, tenant_scope_from_request, verify_auth,
};
use vg_sse::{BoxedBody, boxed_full, boxed_incoming};

use crate::router::OriginRouter;

use super::decode::decode_and_verify_http;
use super::return_resp::build_return_response;
use super::{OriginState, json_response, simple_response, strip_hop_by_hop, text_response};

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

pub(super) async fn handle_request(
    state: Arc<OriginState>,
    req: Request<Incoming>,
) -> Response<BoxedBody> {
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        return json_response(StatusCode::OK, r#"{"status":"ok","role":"origin"}"#);
    }

    if req.method() == Method::GET && req.uri().path() == "/metrics" {
        if let Err(resp) = verify_request_auth(&state, req.headers()) {
            return resp;
        }
        let body = format!(
            "# HELP velogate_origin_base_cache_bytes Current Origin BaseCache usage in bytes.\n\
             # TYPE velogate_origin_base_cache_bytes gauge\n\
             velogate_origin_base_cache_bytes {}\n\
             # HELP velogate_origin_base_cache_entries Current Origin BaseCache entry count.\n\
             # TYPE velogate_origin_base_cache_entries gauge\n\
             velogate_origin_base_cache_entries {}\n\
             # HELP velogate_origin_blob_cache_bytes Current Origin BlobCache usage in bytes.\n\
             # TYPE velogate_origin_blob_cache_bytes gauge\n\
             velogate_origin_blob_cache_bytes {}\n\
             # HELP velogate_origin_blob_cache_entries Current Origin BlobCache entry count.\n\
             # TYPE velogate_origin_blob_cache_entries gauge\n\
             velogate_origin_blob_cache_entries {}\n\
             # HELP velogate_origin_chunk_cache_bytes Current Origin FastCDC ChunkCache usage in bytes.\n\
             # TYPE velogate_origin_chunk_cache_bytes gauge\n\
             velogate_origin_chunk_cache_bytes {}\n\
             # HELP velogate_origin_chunk_cache_entries Current Origin FastCDC ChunkCache entry count.\n\
             # TYPE velogate_origin_chunk_cache_entries gauge\n\
             velogate_origin_chunk_cache_entries {}\n",
            state.base_cache.weighted_size(),
            state.base_cache.entry_count(),
            state.blob_cache.weighted_size(),
            state.blob_cache.entry_count(),
            state.chunk_cache.weighted_size(),
            state.chunk_cache.entry_count(),
        );
        return text_response(
            StatusCode::OK,
            "text/plain; version=0.0.4; charset=utf-8",
            body,
        );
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

    let vg_encoding = match VgEncoding::parse_headers(req.headers()) {
        Ok(enc) => enc,
        Err(e) => {
            warn!(error = %e, "Fail-Closed 415 on unknown/split x-vg-* encoding");
            return simple_response(StatusCode::UNSUPPORTED_MEDIA_TYPE, &e.to_string());
        }
    };

    let (mut parts, incoming_body) = req.into_parts();
    // Capture `X-VG-Orig-Host` BEFORE stripping `X-VG-*` so `origin_link_h2` preserves virtual host routing!
    let orig_host_hint = parts
        .headers
        .get(X_VG_ORIG_HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let raw_pq = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let tenant_scope = tenant_scope_from_request(&parts.headers, raw_pq);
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
    // Prefer `X-VG-Orig-Host` (sent by H2 origin-link) -> `Host` -> HTTP/2 `:authority`.
    let incoming_host = orig_host_hint
        .or_else(|| {
            parts
                .headers
                .get(HOST)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })
        .or_else(|| parts.uri.authority().map(|a| a.as_str().to_string()));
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
    } else if let Some(ref orig_h) = incoming_host
        && !parts.headers.contains_key(HOST)
        && let Ok(hv) = HeaderValue::from_str(orig_h)
    {
        parts.headers.insert(HOST, hv);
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

    let is_head = parts.method == Method::HEAD;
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
        is_head,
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

pub(super) async fn collect_bounded(
    mut body: Incoming,
    limit: usize,
) -> Result<Bytes, Response<BoxedBody>> {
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
