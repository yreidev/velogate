use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderValue, Response, StatusCode};
use hyper::body::Incoming;
use tracing::warn;
use vg_proto::headers::{
    X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_ACK_CHUNKS, X_VG_ACK_CHUNKS_ALL, X_VG_RAW_DOWN_BYTES,
    X_VG_RESP_DICT,
};
use vg_proto::{RespEncoding, RespPref, encode_ack_blobs, encode_sha256_hex, strip_vg_headers};
use vg_sse::{
    BoxedBody, CountingBody, SseCoalesceConfig, SseCoalescerBody, StreamTransform,
    TrailerCounterBody, TransformBody, boxed_incoming, resolve_resp_dict,
};

use super::strip_hop_by_hop;

pub(crate) struct BuiltReturnResponse {
    pub response: Response<BoxedBody>,
    pub raw_down_counter: Arc<AtomicU64>,
    pub compressed_by_origin: bool,
    pub raw_down_in_header: bool,
}

const MIN_NON_SSE_COMPRESS_BYTES: u64 = 256;

pub(crate) fn build_return_response(
    upstream_resp: Response<Incoming>,
    resp_pref: &RespPref,
    acked_base: Option<[u8; 32]>,
    acked_blobs: &[[u8; 32]],
    acked_chunks: &[[u8; 32]],
    emit_http_trailer: bool,
    is_head_request: bool,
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
    if !acked_chunks.is_empty() {
        if resp_pref.compact_ack {
            // Compact 3-byte `X-VG-Ack-Chunks: all` eliminates 16-80 KiB hex lists over HTTP/2!
            parts.headers.insert(
                X_VG_ACK_CHUNKS,
                HeaderValue::from_static(X_VG_ACK_CHUNKS_ALL),
            );
        } else if let Ok(hv) = HeaderValue::from_str(&encode_ack_blobs(acked_chunks)) {
            parts.headers.insert(X_VG_ACK_CHUNKS, hv);
        }
    }

    let already_encoded = parts
        .headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"));

    let status_allows_body = !is_head_request
        && !parts.status.is_informational()
        && parts.status != StatusCode::NO_CONTENT
        && parts.status != StatusCode::NOT_MODIFIED;

    let is_sse = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));

    // Skip compressing tiny non-SSE responses (< 256 B) where framing headers cause negative ratio.
    let tiny_non_sse =
        !is_sse && orig_content_length.is_some_and(|cl| cl < MIN_NON_SSE_COMPRESS_BYTES);

    let mut boxed = boxed_incoming(incoming);
    let raw_down_counter = Arc::new(AtomicU64::new(0));

    // M3 SSE micro-batching coalescer + heartbeat throttling BEFORE streaming compression.
    // Engages whenever either micro-batch delay > 0 OR keepalive throttling (`;ka=<secs>`) is requested.
    if is_sse && !already_encoded && status_allows_body {
        let (delay_ms, max_bytes) = resp_pref.batch.unwrap_or((0, 1536));
        let keepalive_secs = resp_pref
            .keepalive_secs
            .unwrap_or(if delay_ms > 0 { 15 } else { 0 });
        if delay_ms > 0 || keepalive_secs > 0 {
            boxed = SseCoalescerBody::wrap(
                boxed,
                SseCoalesceConfig {
                    max_delay_ms: delay_ms,
                    max_bytes,
                    keepalive_min_interval_secs: keepalive_secs,
                },
            );
        }
    }

    if already_encoded
        || !status_allows_body
        || tiny_non_sse
        || matches!(resp_pref.encoding, RespEncoding::Raw)
    {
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
