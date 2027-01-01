use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use memchr::memmem;
use tokio::time::Sleep;

use crate::{BoxedBody, SseError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseCoalesceConfig {
    /// Micro-batch window in milliseconds (`0` = disabled, pass chunks immediately).
    pub max_delay_ms: u32,
    /// Flush immediately once buffered bytes reach this threshold (default `1536`).
    pub max_bytes: usize,
    /// Minimum interval between forwarded pure `: keep-alive` / `: ping` SSE comments (default `15s`).
    pub keepalive_min_interval_secs: u64,
}

impl Default for SseCoalesceConfig {
    fn default() -> Self {
        Self {
            max_delay_ms: 15,
            max_bytes: 1536,
            keepalive_min_interval_secs: 15,
        }
    }
}

/// M3 SSE micro-batching & heartbeat-throttling Hyper `Body` wrapper:
/// - **First chunk flushes at 0 ms** (zero TTFT regression).
/// - Subsequent rapid token chunks coalesce up to `max_delay_ms` or `max_bytes`, drastically
///   reducing outbound TCP/TLS packet headers while improving downstream compression window hit rate.
/// - Critical SSE markers (`[DONE]`, `message_stop`, `event: error`, `finish_reason`, `tool_use`,
///   `tool_calls`) trigger an **immediate hard flush**.
/// - Standalone `: keep-alive` / `: ping` comment heartbeats are throttled to at most once every
///   `keepalive_min_interval_secs`.
pub struct SseCoalescerBody {
    inner: BoxedBody,
    cfg: SseCoalesceConfig,
    first_chunk_emitted: bool,
    at_line_start: bool,
    buf: BytesMut,
    pending_frame: Option<Frame<Bytes>>,
    timer: Option<Pin<Box<Sleep>>>,
    last_keepalive_forwarded: Option<Instant>,
    eof: bool,
}

impl SseCoalescerBody {
    pub fn wrap(inner: BoxedBody, cfg: SseCoalesceConfig) -> BoxedBody {
        if cfg.max_delay_ms == 0 && cfg.keepalive_min_interval_secs == 0 {
            return inner;
        }
        Self {
            inner,
            cfg,
            first_chunk_emitted: false,
            at_line_start: true,
            buf: BytesMut::with_capacity(cfg.max_bytes.max(512)),
            pending_frame: None,
            timer: None,
            last_keepalive_forwarded: None,
            eof: false,
        }
        .boxed()
    }

    fn take_flush(&mut self) -> Bytes {
        self.timer = None;
        self.buf.split().freeze()
    }
}

impl Body for SseCoalescerBody {
    type Data = Bytes;
    type Error = SseError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.as_mut().get_mut();

        loop {
            if let Some(frame) = this.pending_frame.take() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if this.eof {
                if !this.buf.is_empty() {
                    let out = this.take_flush();
                    return Poll::Ready(Some(Ok(Frame::data(out))));
                }
                return Poll::Ready(None);
            }

            // Drain any immediately ready frames from upstream before waiting on the timer.
            match Pin::new(&mut this.inner).poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            continue;
                        }

                        // Throttle redundant standalone `: keep-alive` / `: ping` SSE comments.
                        // Only match when positioned strictly at start-of-line so TCP splits mid-JSON
                        // (e.g. `:"hello"}}`) are NEVER misclassified as SSE comments.
                        if this.cfg.keepalive_min_interval_secs > 0
                            && this.at_line_start
                            && is_pure_sse_keepalive(&chunk)
                        {
                            let now = Instant::now();
                            let min_gap = Duration::from_secs(this.cfg.keepalive_min_interval_secs);
                            if let Some(prev) = this.last_keepalive_forwarded
                                && now.duration_since(prev) < min_gap
                            {
                                continue;
                            }
                            this.last_keepalive_forwarded = Some(now);
                        }

                        this.at_line_start = chunk.ends_with(b"\n");

                        // First chunk ALWAYS flushes at 0ms for zero TTFT latency!
                        if !this.first_chunk_emitted {
                            this.first_chunk_emitted = true;
                            return Poll::Ready(Some(Ok(Frame::data(chunk))));
                        }

                        // When micro-batch delay is 0 (keepalive-only mode), pass straight through.
                        if this.cfg.max_delay_ms == 0 {
                            return Poll::Ready(Some(Ok(Frame::data(chunk))));
                        }

                        let was_empty = this.buf.is_empty();
                        this.buf.extend_from_slice(&chunk);

                        if this.buf.len() >= this.cfg.max_bytes.max(1)
                            || has_hard_flush_marker(&chunk)
                        {
                            let out = this.take_flush();
                            return Poll::Ready(Some(Ok(Frame::data(out))));
                        }

                        if was_empty {
                            this.timer = Some(Box::pin(tokio::time::sleep(Duration::from_millis(
                                this.cfg.max_delay_ms as u64,
                            ))));
                        }
                        // Loop to see if another upstream chunk is already ready in the socket buffer.
                        continue;
                    }
                    Err(non_data_frame) => {
                        if !this.buf.is_empty() {
                            // Flush buffered data first, then emit the preserved trailer frame next.
                            this.pending_frame = Some(non_data_frame);
                            let out = this.take_flush();
                            return Poll::Ready(Some(Ok(Frame::data(out))));
                        }
                        return Poll::Ready(Some(Ok(non_data_frame)));
                    }
                },
                Poll::Ready(Some(Err(e))) => {
                    this.eof = true;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    this.eof = true;
                    if !this.buf.is_empty() {
                        let out = this.take_flush();
                        return Poll::Ready(Some(Ok(Frame::data(out))));
                    }
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    if let Some(timer) = this.timer.as_mut()
                        && timer.as_mut().poll(cx).is_ready()
                    {
                        let out = this.take_flush();
                        if !out.is_empty() {
                            return Poll::Ready(Some(Ok(Frame::data(out))));
                        }
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

/// Detect pure SSE comment heartbeat chunks (e.g. `: keep-alive\n\n` or `: ping\n\n`)
/// containing zero `data:` or `event:` payloads and ending on a complete SSE event boundary.
pub fn is_pure_sse_keepalive(chunk: &[u8]) -> bool {
    if !(chunk.ends_with(b"\n\n") || chunk.ends_with(b"\r\n\r\n")) {
        return false;
    }
    let Ok(s) = std::str::from_utf8(chunk) else {
        return false;
    };
    let mut saw_comment = false;
    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(':') {
            saw_comment = true;
        } else {
            return false;
        }
    }
    saw_comment
}

/// Check if an SSE chunk carries a critical completion/error/tool boundary that must flush immediately.
pub fn has_hard_flush_marker(chunk: &[u8]) -> bool {
    const MARKERS: &[&[u8]] = &[
        b"[DONE]",
        b"message_stop",
        b"event: error",
        b"finish_reason",
        b"\"tool_use\"",
        b"\"tool_calls\"",
        b"response.completed",
    ];
    MARKERS.iter().any(|m| memmem::find(chunk, m).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::StreamBody;
    use tokio::sync::mpsc;

    fn channel_body(rx: mpsc::Receiver<Result<Frame<Bytes>, SseError>>) -> BoxedBody {
        let stream = futures_util::stream::unfold(rx, |mut rx| async {
            rx.recv().await.map(|item| (item, rx))
        });
        StreamBody::new(stream).boxed()
    }

    #[tokio::test]
    async fn first_chunk_is_zero_delay_and_burst_coalesces_with_hard_flush() {
        let (tx, rx) = mpsc::channel(32);
        let body = SseCoalescerBody::wrap(
            channel_body(rx),
            SseCoalesceConfig {
                max_delay_ms: 40,
                max_bytes: 2048,
                keepalive_min_interval_secs: 15,
            },
        );

        let producer = tokio::spawn(async move {
            // Chunk 1: should flush immediately at 0ms
            tx.send(Ok(Frame::data(Bytes::from_static(
                b"data: {\"delta\":\"first\"}\n\n",
            ))))
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;

            // 6 tiny rapid token chunks + 3 redundant keepalive heartbeats
            for i in 0..6 {
                tx.send(Ok(Frame::data(Bytes::from(format!(
                    "data: {{\"delta\":\"tok-{i}\"}}\n\n"
                )))))
                .await
                .unwrap();
            }
            tx.send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n"))))
                .await
                .unwrap();
            tx.send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n"))))
                .await
                .unwrap();
            tx.send(Ok(Frame::data(Bytes::from_static(b": ping\n\n"))))
                .await
                .unwrap();

            // Wait slightly past 40ms window to let coalesced batch flush, then send [DONE]
            tokio::time::sleep(Duration::from_millis(55)).await;
            tx.send(Ok(Frame::data(Bytes::from_static(b"data: [DONE]\n\n"))))
                .await
                .unwrap();
        });

        let mut pinned = body;
        let mut frames = Vec::new();
        let t0 = Instant::now();
        let mut first_elapsed = Duration::MAX;
        while let Some(res) = pinned.frame().await {
            let data = res.unwrap().into_data().unwrap();
            if frames.is_empty() {
                first_elapsed = t0.elapsed();
            }
            frames.push(data);
        }
        producer.await.unwrap();

        assert!(
            first_elapsed < Duration::from_millis(25),
            "first SSE chunk must flush immediately without waiting for batch timer: {first_elapsed:?}"
        );
        // 10 upstream chunks collapsed into <= 4 outbound frames (first + coalesced batch + [DONE])
        assert!(
            frames.len() <= 4,
            "expected burst coalescing, got {} frames",
            frames.len()
        );
        let combined: Vec<u8> = frames.iter().flat_map(|f| f.iter().copied()).collect();
        let text = String::from_utf8(combined).unwrap();
        assert!(text.contains("first"));
        for i in 0..6 {
            assert!(text.contains(&format!("tok-{i}")));
        }
        assert!(text.contains("[DONE]"));
        // Redundant keepalive heartbeats throttled down to 1!
        assert_eq!(text.matches(": keep-alive").count(), 1);
        assert_eq!(text.matches(": ping").count(), 0);
    }

    #[tokio::test]
    async fn preserves_mid_json_colon_split_and_trailers() {
        use http::HeaderMap;
        use http::header::{HeaderName, HeaderValue};

        let (tx, rx) = mpsc::channel(16);
        let mut body = SseCoalescerBody::wrap(
            channel_body(rx),
            SseCoalesceConfig {
                max_delay_ms: 40,
                max_bytes: 4096,
                keepalive_min_interval_secs: 60,
            },
        );

        let producer = tokio::spawn(async move {
            tx.send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n"))))
                .await
                .unwrap();
            // Simulate a TCP read split right before `:` inside JSON payload!
            tx.send(Ok(Frame::data(Bytes::from_static(
                b"data: {\"delta\":{\"content\"",
            ))))
            .await
            .unwrap();
            tx.send(Ok(Frame::data(Bytes::from_static(b":\"hello\"}}\n\n"))))
                .await
                .unwrap();
            let mut tr = HeaderMap::new();
            tr.insert(
                HeaderName::from_static("x-test-trailer"),
                HeaderValue::from_static("ok"),
            );
            tx.send(Ok(Frame::trailers(tr))).await.unwrap();
        });

        let mut bytes = Vec::new();
        let mut saw_trailer = false;
        while let Some(res) = body.frame().await {
            let f = res.unwrap();
            if let Some(d) = f.data_ref() {
                assert!(!saw_trailer);
                bytes.extend_from_slice(d);
            } else if let Some(t) = f.trailers_ref() {
                assert_eq!(t.get("x-test-trailer").unwrap(), "ok");
                saw_trailer = true;
            }
        }
        producer.await.unwrap();

        let text = String::from_utf8(bytes).unwrap();
        assert!(
            text.contains("data: {\"delta\":{\"content\":\"hello\"}}\n\n"),
            "mid-JSON colon split must NEVER be dropped as keepalive: {text:?}"
        );
        assert!(saw_trailer, "trailer must be preserved after buffered data");
    }
}
