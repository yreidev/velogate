use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::Bytes;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH};
use http::{HeaderValue, Response};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use tracing::warn;
use vg_proto::headers::X_VG_RAW_DOWN_BYTES;
use vg_proto::{LiveTraceSample, SixStageTimings, strip_vg_headers};
use vg_sse::{
    BoxedBody, CountingBody, EdgeReturnAction, ReturnDecision, SseError, StreamTransform,
    TransformBody, resolve_resp_dict,
};

use crate::http_client::SocketMonitor;
use crate::origin_pool::OriginTarget;
use crate::quic_client::{OriginQuicLink, QuicStatsSnapshot};
use crate::telemetry::{RawTcpInfo, now_unix_ms};

use super::EdgeState;
use super::forward::{OriginResponse, strip_hop_by_hop};

pub(super) struct TraceContext {
    pub(super) req_id: String,
    pub(super) method: String,
    pub(super) path: String,
    pub(super) key_fp: String,
    pub(super) ua: String,
    pub(super) t_start: Instant,
    pub(super) read_body_ms: f64,
    pub(super) blob_scan_ms: f64,
    pub(super) compress_ms: f64,
    pub(super) origin_ttfb_ms: f64,
    pub(super) mode: String,
    pub(super) raw_up_bytes: u64,
    pub(super) blob_saved_bytes: u64,
    pub(super) wire_up_bytes: u64,
    pub(super) retry_409: bool,
    pub(super) retry_reason: Option<String>,
    pub(super) is_delta: bool,
    pub(super) is_blob: bool,
    pub(super) socket_monitor: Arc<SocketMonitor>,
    pub(super) tcp_before: Option<RawTcpInfo>,
    pub(super) connects_before: u64,
    pub(super) concurrent_inflight: bool,
    pub(super) is_multiplexed: bool,
    pub(super) quic_stats_before: Option<QuicStatsSnapshot>,
    pub(super) pending_inline_chunks: Vec<[u8; 32]>,
}

pub(super) fn finalize_edge_response(
    state: &Arc<EdgeState>,
    target: &Arc<OriginTarget>,
    resp: OriginResponse,
    tenant_scope: [u8; 8],
    return_decision: &ReturnDecision,
    trace: TraceContext,
) -> Response<BoxedBody> {
    if let Some(sha) = resp.ack_base {
        state
            .base_cache
            .mark_acked_for_origin(&target.id, tenant_scope, sha);
    }
    for h in resp.ack_blobs {
        state.blob_index.mark_acked(&target.id, tenant_scope, h);
    }
    if resp.ack_chunks_all {
        for &c in &trace.pending_inline_chunks {
            state.chunk_index.mark_acked(&target.id, tenant_scope, c);
        }
    } else {
        for c in resp.ack_chunks {
            state.chunk_index.mark_acked(&target.id, tenant_scope, c);
        }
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
                    let mut resp = Response::new(tracked);
                    *resp.status_mut() = status;
                    *resp.version_mut() = http::Version::HTTP_11;
                    *resp.headers_mut() = headers;
                    return resp;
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
                    let mut resp = Response::new(tracked);
                    *resp.status_mut() = status;
                    *resp.version_mut() = http::Version::HTTP_11;
                    *resp.headers_mut() = headers;
                    return resp;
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
    let mut resp = Response::new(tracked);
    *resp.status_mut() = status;
    *resp.version_mut() = http::Version::HTTP_11;
    *resp.headers_mut() = headers;
    resp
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
