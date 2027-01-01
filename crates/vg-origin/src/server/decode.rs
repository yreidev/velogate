use std::collections::HashSet;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, Response, StatusCode};
use hyper::body::Incoming;
use tracing::warn;
use vg_codec::{CdcDecodeOutcome, CodecError, decode_cdc_packet, reassemble_body, strip_blobs};
use vg_proto::headers::{
    X_VG_BASE_SHA256, X_VG_BLOBS, X_VG_BODY_SHA256, X_VG_NEW_BLOBS, X_VG_SKEL_SHA256,
};
use vg_proto::{
    BlobSpan, RetryReason, VgEncoding, compute_sha256, decode_blob_spans, decode_sha256_hex,
};
use vg_sse::BoxedBody;

use super::handler::collect_bounded;
use super::{OriginState, conflict_response, simple_response};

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

pub(super) async fn decode_and_verify_http(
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
    let should_offload = enc.has_zstd() || wire_bytes.len() >= 64 * 1024;

    struct DecodeTaskOutput {
        full_body: Bytes,
        new_chunks: Vec<([u8; 32], Bytes)>,
        valid_new_blobs: Vec<([u8; 32], Bytes)>,
        canonical_skel: Bytes,
        canonical_sha: [u8; 32],
    }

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

        // Verify inline new blobs (`X-VG-New-Blobs`) and compute canonical skeleton inside
        // the blocking worker so large SHA-256 / strip_blobs work never stalls Tokio async threads.
        let mut valid_new_blobs = Vec::new();
        let mut valid_new_spans = Vec::new();
        for span in new_blob_hints {
            if let Some(end) = span.offset.checked_add(span.len)
                && end <= full_body.len()
            {
                let slice = full_body.slice(span.offset..end);
                if compute_sha256(&slice) == span.sha256 {
                    valid_new_blobs.push((span.sha256, slice));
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

        Ok(DecodeTaskOutput {
            full_body,
            new_chunks,
            valid_new_blobs,
            canonical_skel,
            canonical_sha,
        })
    };

    let output = if should_offload {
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

    // Persist newly received FastCDC chunks into OriginChunkCache (deduplicated).
    let mut seen_chunks = HashSet::with_capacity(output.new_chunks.len());
    let mut acked_chunks = Vec::with_capacity(output.new_chunks.len());
    for (sha, bytes) in output.new_chunks {
        if seen_chunks.insert(sha) {
            state.chunk_cache.insert(tenant_scope, sha, bytes);
            acked_chunks.push(sha);
        }
    }

    // Persist verified inline blobs into OriginBlobCache (deduplicated).
    let mut seen_blobs = HashSet::with_capacity(output.valid_new_blobs.len());
    let mut acked_blobs = Vec::with_capacity(output.valid_new_blobs.len());
    for (sha, slice) in output.valid_new_blobs {
        if seen_blobs.insert(sha) {
            state.blob_cache.insert(tenant_scope, sha, slice);
            acked_blobs.push(sha);
        }
    }

    state
        .base_cache
        .insert(tenant_scope, output.canonical_sha, output.canonical_skel);

    Ok(DecodedRequest {
        full_body: output.full_body,
        acked_base: Some(output.canonical_sha),
        acked_blobs,
        acked_chunks,
    })
}

fn msg_of(err: CodecError) -> String {
    err.to_string()
}
