use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use vg_cache::SessionKey;
use vg_codec::{
    BlobScanConfig, CdcConfig, CodecError, CompressOutcome, SkeletonPlan, encode_cdc_packet,
    partition_and_build_skeletons, scan_blobs,
};
use vg_proto::{BlobSpan, NegotiatedCaps, VgEncoding, compute_sha256};

use crate::origin_pool::OriginTarget;

use super::EdgeState;

const OFFLOAD_THRESHOLD_BYTES: usize = 64 * 1024;
const HUGE_BLOB_PROBE_THRESHOLD_BYTES: usize = 2 * 1024 * 1024;

/// Phase 1 output (runs BEFORE acquiring the `zstd_pool` CPU permit so 800 ms `has_blobs`
/// network RTTs never starve global Edge compression concurrency!).
pub(super) struct ScannedRequest {
    pub(super) raw_bytes: Bytes,
    pub(super) body_sha256: [u8; 32],
    pub(super) scanned_spans: Vec<BlobSpan>,
    pub(super) blob_scan_ms: f64,
}

pub(super) struct PreparedRequest {
    pub(super) body_sha256: [u8; 32],
    pub(super) all_scanned_spans: Vec<BlobSpan>,
    pub(super) attempt: Option<EncodedAttempt>,
    pub(super) blob_scan_ms: f64,
    pub(super) compress_ms: f64,
}

pub(super) struct EncodedAttempt {
    pub(super) encoding: VgEncoding,
    pub(super) wire_payload: Bytes,
    pub(super) base_sha256: Option<[u8; 32]>,
    pub(super) cdc_referenced_hashes: Vec<[u8; 32]>,
    pub(super) cdc_inline_hashes: Vec<[u8; 32]>,
    pub(super) cdc_hit_chunks: usize,
    pub(super) plan: SkeletonPlan,
}

/// Phase 1: Hash body, scan L1 Base64/multipart blobs, and run optional `HasBlobs` pre-probe
/// over `origin-link` WITHOUT holding a `zstd_pool` CPU slot.
pub(super) async fn scan_and_probe_blobs(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    raw_bytes: Bytes,
    content_type: Option<String>,
    tenant_scope: [u8; 8],
    caps: &NegotiatedCaps,
) -> Result<ScannedRequest, CodecError> {
    let t_scan_start = Instant::now();
    let enable_blobs = caps.blob_dedup;
    let should_offload = raw_bytes.len() >= OFFLOAD_THRESHOLD_BYTES;

    let raw_for_scan = raw_bytes.clone();
    let ct_clone = content_type;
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
    let (body_sha256, scanned_spans) = if should_offload {
        tokio::task::spawn_blocking(scan_work)
            .await
            .map_err(|e| CodecError::Zstd(format!("scan task panicked: {e}")))?
    } else {
        scan_work()
    };

    // M3 HasBlobs pre-probe for huge (>= 2 MiB) unacked attachments over origin-link (deduplicated).
    if caps.origin_link && !scanned_spans.is_empty() {
        let mut huge_unacked: Vec<[u8; 32]> = Vec::new();
        for s in &scanned_spans {
            if s.len >= HUGE_BLOB_PROBE_THRESHOLD_BYTES
                && !state
                    .blob_index
                    .is_acked(&target.id, tenant_scope, s.sha256)
                && !huge_unacked.contains(&s.sha256)
            {
                huge_unacked.push(s.sha256);
            }
        }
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

    let blob_scan_ms = t_scan_start.elapsed().as_secs_f64() * 1000.0;
    Ok(ScannedRequest {
        raw_bytes,
        body_sha256,
        scanned_spans,
        blob_scan_ms,
    })
}

/// Phase 2: Build L1 skeletons + run L2 Zstd Prefix Delta / FastCDC hybrid compression
/// (caller holds a `zstd_pool` CPU concurrency permit only for this CPU-bound stage).
#[allow(clippy::too_many_arguments)]
pub(super) async fn compress_scanned_request(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    scanned: ScannedRequest,
    tenant_scope: [u8; 8],
    session_key: SessionKey,
    caps: &NegotiatedCaps,
    allow_delta_for_key: bool,
    fastcdc_enabled: bool,
) -> Result<PreparedRequest, CodecError> {
    let should_offload = scanned.raw_bytes.len() >= OFFLOAD_THRESHOLD_BYTES;
    let base_cache = Arc::clone(&state.base_cache);
    let blob_index = Arc::clone(&state.blob_index);
    let chunk_index = Arc::clone(&state.chunk_index);
    let origin_id = Arc::clone(&target.id);
    let pool = Arc::clone(&state.zstd_pool);
    let allow_delta_plain =
        allow_delta_for_key && caps.encodings.contains(&VgEncoding::XvgDeltaZstd);
    let allow_delta_skel =
        allow_delta_for_key && caps.encodings.contains(&VgEncoding::XvgSkelDeltaZstd);
    let allow_cdc_plain = fastcdc_enabled
        && allow_delta_for_key
        && caps.fastcdc
        && caps.encodings.contains(&VgEncoding::XvgCdcZstd);
    let allow_cdc_skel = fastcdc_enabled
        && allow_delta_for_key
        && caps.fastcdc
        && caps.encodings.contains(&VgEncoding::XvgSkelCdcZstd);
    let allow_skel_raw = caps.encodings.contains(&VgEncoding::XvgSkel);
    let cdc_cfg = CdcConfig::clamped(
        state.config.limits.fastcdc_min_chunk,
        state.config.limits.fastcdc_avg_chunk,
        state.config.limits.fastcdc_max_chunk,
    );
    let max_window_bytes = 1usize << pool.max_window_log().min(27);

    let work = move || -> Result<PreparedRequest, CodecError> {
        let ScannedRequest {
            raw_bytes,
            body_sha256,
            scanned_spans,
            blob_scan_ms,
        } = scanned;
        let plan = partition_and_build_skeletons(&raw_bytes, &scanned_spans, |sha| {
            blob_index.is_acked(&origin_id, tenant_scope, *sha)
        })?;

        let t_comp = Instant::now();
        let has_stripped = !plan.stripped_spans.is_empty();
        let allow_delta = if has_stripped {
            allow_delta_skel
        } else {
            allow_delta_plain
        };
        let allow_cdc = if has_stripped {
            allow_cdc_skel
        } else {
            allow_cdc_plain
        };

        let selected_base = if allow_delta {
            base_cache.select_best_base_for_origin(&origin_id, &session_key, &plan.wire_body)
        } else {
            None
        };

        base_cache.insert_unacked(
            &session_key,
            plan.canonical_skel_sha256,
            &plan.canonical_skeleton,
        );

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
                    cdc_inline_hashes: Vec::new(),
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
                    cdc_inline_hashes: cdc_plan.inline_hashes,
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
                        cdc_inline_hashes: Vec::new(),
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
                            cdc_inline_hashes: Vec::new(),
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
            all_scanned_spans: scanned_spans,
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
