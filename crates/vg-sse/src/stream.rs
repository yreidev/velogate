use std::io::{Read, Write};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use brotli::CompressorWriter;
use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use http::HeaderMap;
use http::header::{HeaderName, HeaderValue};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame, Incoming};
use parking_lot::Mutex;

use crate::SseError;

pub type BoxedBody = BoxBody<Bytes, SseError>;

pub fn boxed_full(data: Bytes) -> BoxedBody {
    Full::new(data).map_err(|never| match never {}).boxed()
}

pub fn boxed_incoming(incoming: Incoming) -> BoxedBody {
    incoming.map_err(SseError::Hyper).boxed()
}

const MAX_STREAM_DECODE_CHUNK_BYTES: usize = 16 * 1024 * 1024;

/// Bounded decompression of client-sent `Content-Encoding` (`gzip`, `zstd`, `br`) when
/// `limits.decode_client_encoding = true` on Edge.
///
/// - Returns `Ok(Some(inflated))` when decoded cleanly within `max_bytes`.
/// - Returns `Ok(None)` for unknown/unsupported/multi-layer encodings so caller can passthrough safely.
/// - Returns `Err(SseError::Io(InvalidData))` on bomb/limit overflow or corrupt payload.
pub fn decode_client_body_bounded(
    encoding: &str,
    compressed: &[u8],
    max_bytes: usize,
) -> Result<Option<Bytes>, SseError> {
    let alg = encoding.trim().to_ascii_lowercase();
    let limit = (max_bytes as u64).saturating_add(1);
    let mut out = Vec::new();
    match alg.as_str() {
        "gzip" | "x-gzip" => {
            let dec = flate2::read::GzDecoder::new(compressed);
            dec.take(limit).read_to_end(&mut out)?;
        }
        "zstd" => {
            let dec = zstd::stream::read::Decoder::new(compressed)?;
            dec.take(limit).read_to_end(&mut out)?;
        }
        "br" => {
            let dec = brotli::Decompressor::new(compressed, 4096);
            dec.take(limit).read_to_end(&mut out)?;
        }
        _ => return Ok(None),
    }
    if out.len() > max_bytes {
        return Err(SseError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("decoded client body exceeds {max_bytes} bytes limit"),
        )));
    }
    Ok(Some(Bytes::from(out)))
}

#[derive(Clone, Default)]
struct SharedBuf {
    inner: Arc<Mutex<Vec<u8>>>,
    max_bytes: usize,
}

impl SharedBuf {
    fn unbounded() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Vec::new())),
            max_bytes: 0,
        }
    }

    fn bounded(max_bytes: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Vec::new())),
            max_bytes,
        }
    }

    fn take_bytes(&self) -> Bytes {
        let mut guard = self.inner.lock();
        if guard.is_empty() {
            Bytes::new()
        } else {
            Bytes::from(std::mem::take(&mut *guard))
        }
    }
}

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self.inner.lock();
        if self.max_bytes > 0 && guard.len().saturating_add(buf.len()) > self.max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "streaming decode chunk output exceeded {} bytes cap",
                    self.max_bytes
                ),
            ));
        }
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Safe SSE streaming Gzip encoder (`zlib-rs` backend) with immediate `Z_SYNC_FLUSH` per chunk.
pub struct StreamingGzipEncoder {
    buf: SharedBuf,
    encoder: Option<GzEncoder<SharedBuf>>,
}

impl StreamingGzipEncoder {
    pub fn new(level: u32) -> Self {
        let buf = SharedBuf::unbounded();
        let encoder = GzEncoder::new(buf.clone(), Compression::new(level.clamp(1, 9)));
        Self {
            buf,
            encoder: Some(encoder),
        }
    }

    pub fn push_chunk(&mut self, data: &[u8]) -> Result<Bytes, SseError> {
        if let Some(enc) = self.encoder.as_mut() {
            enc.write_all(data)?;
            enc.flush()?;
        }
        Ok(self.buf.take_bytes())
    }

    pub fn finish(&mut self) -> Result<Bytes, SseError> {
        if let Some(enc) = self.encoder.take() {
            let _ = enc.finish()?;
        }
        Ok(self.buf.take_bytes())
    }
}

/// Streaming Brotli encoder (M3 independent verified UA whitelist) with per-chunk flush.
pub struct StreamingBrotliEncoder {
    buf: SharedBuf,
    encoder: Option<CompressorWriter<SharedBuf>>,
}

impl StreamingBrotliEncoder {
    pub fn new(quality: u32) -> Self {
        let buf = SharedBuf::unbounded();
        let encoder = CompressorWriter::new(buf.clone(), 4096, quality.clamp(1, 11), 17);
        Self {
            buf,
            encoder: Some(encoder),
        }
    }

    pub fn push_chunk(&mut self, data: &[u8]) -> Result<Bytes, SseError> {
        if let Some(enc) = self.encoder.as_mut() {
            enc.write_all(data)?;
            enc.flush()?;
        }
        Ok(self.buf.take_bytes())
    }

    pub fn finish(&mut self) -> Result<Bytes, SseError> {
        if let Some(mut enc) = self.encoder.take() {
            enc.flush()?;
            drop(enc);
        }
        Ok(self.buf.take_bytes())
    }
}

/// Streaming Zstd encoder with per-chunk flush and optional static dictionary (`sse-v1`).
pub struct StreamingZstdEncoder {
    buf: SharedBuf,
    encoder: Option<zstd::stream::write::Encoder<'static, SharedBuf>>,
}

impl StreamingZstdEncoder {
    pub fn new(level: i32) -> Result<Self, SseError> {
        Self::new_with_dict(level, None)
    }

    pub fn new_with_dict(level: i32, dict: Option<&[u8]>) -> Result<Self, SseError> {
        let buf = SharedBuf::unbounded();
        let lvl = level.clamp(1, 19);
        let mut encoder = match dict {
            Some(d) => zstd::stream::write::Encoder::with_dictionary(buf.clone(), lvl, d)?,
            None => zstd::stream::write::Encoder::new(buf.clone(), lvl)?,
        };
        let _ = encoder.window_log(17);
        Ok(Self {
            buf,
            encoder: Some(encoder),
        })
    }

    pub fn push_chunk(&mut self, data: &[u8]) -> Result<Bytes, SseError> {
        if let Some(enc) = self.encoder.as_mut() {
            enc.write_all(data)?;
            enc.flush()?;
        }
        Ok(self.buf.take_bytes())
    }

    pub fn finish(&mut self) -> Result<Bytes, SseError> {
        if let Some(enc) = self.encoder.take() {
            let _ = enc.finish()?;
        }
        Ok(self.buf.take_bytes())
    }
}

/// Streaming Zstd decoder that emits decoded plaintext immediately per incoming chunk
/// and supports optional static response dictionary (`sse-v1`).
pub struct StreamingZstdDecoder {
    buf: SharedBuf,
    decoder: Option<zstd::stream::write::Decoder<'static, SharedBuf>>,
}

impl StreamingZstdDecoder {
    pub fn new() -> Result<Self, SseError> {
        Self::new_with_dict(None)
    }

    pub fn new_with_dict(dict: Option<&[u8]>) -> Result<Self, SseError> {
        let buf = SharedBuf::bounded(MAX_STREAM_DECODE_CHUNK_BYTES);
        let decoder = match dict {
            Some(d) => zstd::stream::write::Decoder::with_dictionary(buf.clone(), d)?,
            None => zstd::stream::write::Decoder::new(buf.clone())?,
        };
        Ok(Self {
            buf,
            decoder: Some(decoder),
        })
    }

    pub fn push_chunk(&mut self, data: &[u8]) -> Result<Bytes, SseError> {
        if let Some(dec) = self.decoder.as_mut() {
            dec.write_all(data)?;
            dec.flush()?;
        }
        Ok(self.buf.take_bytes())
    }

    pub fn finish(&mut self) -> Result<Bytes, SseError> {
        if let Some(mut dec) = self.decoder.take() {
            dec.flush()?;
        }
        Ok(self.buf.take_bytes())
    }
}

pub enum StreamTransform {
    GzipEncode(StreamingGzipEncoder),
    BrotliEncode(Box<StreamingBrotliEncoder>),
    ZstdEncode(StreamingZstdEncoder),
    ZstdDecode(StreamingZstdDecoder),
}

impl StreamTransform {
    pub fn gzip_encode(level: u32) -> Self {
        Self::GzipEncode(StreamingGzipEncoder::new(level))
    }

    pub fn brotli_encode(quality: u32) -> Self {
        Self::BrotliEncode(Box::new(StreamingBrotliEncoder::new(quality)))
    }

    pub fn zstd_encode(level: i32) -> Result<Self, SseError> {
        Ok(Self::ZstdEncode(StreamingZstdEncoder::new(level)?))
    }

    pub fn zstd_encode_with_dict(level: i32, dict: Option<&[u8]>) -> Result<Self, SseError> {
        Ok(Self::ZstdEncode(StreamingZstdEncoder::new_with_dict(
            level, dict,
        )?))
    }

    pub fn zstd_decode() -> Result<Self, SseError> {
        Ok(Self::ZstdDecode(StreamingZstdDecoder::new()?))
    }

    pub fn zstd_decode_with_dict(dict: Option<&[u8]>) -> Result<Self, SseError> {
        Ok(Self::ZstdDecode(StreamingZstdDecoder::new_with_dict(dict)?))
    }

    fn push_chunk(&mut self, data: &[u8]) -> Result<Bytes, SseError> {
        match self {
            StreamTransform::GzipEncode(e) => e.push_chunk(data),
            StreamTransform::BrotliEncode(e) => e.push_chunk(data),
            StreamTransform::ZstdEncode(e) => e.push_chunk(data),
            StreamTransform::ZstdDecode(d) => d.push_chunk(data),
        }
    }

    fn finish(&mut self) -> Result<Bytes, SseError> {
        match self {
            StreamTransform::GzipEncode(e) => e.finish(),
            StreamTransform::BrotliEncode(e) => e.finish(),
            StreamTransform::ZstdEncode(e) => e.finish(),
            StreamTransform::ZstdDecode(d) => d.finish(),
        }
    }
}

/// Zero-copy Hyper `Body` adapter that counts plaintext/wire data bytes into an atomic counter.
pub struct CountingBody {
    inner: BoxedBody,
    counter: Arc<AtomicU64>,
}

impl CountingBody {
    pub fn wrap(inner: BoxedBody, counter: Arc<AtomicU64>) -> BoxedBody {
        Self { inner, counter }.boxed()
    }
}

impl Body for CountingBody {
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

/// Zero-copy Hyper `Body` adapter that emits a single internal trailer containing the final
/// atomic byte counter once the wrapped stream completes (for HTTP/1.1 chunked & HTTP/2).
pub struct TrailerCounterBody {
    inner: BoxedBody,
    counter: Arc<AtomicU64>,
    header_name: HeaderName,
    trailer_sent: bool,
}

impl TrailerCounterBody {
    pub fn wrap(inner: BoxedBody, counter: Arc<AtomicU64>, header_name: &'static str) -> BoxedBody {
        Self {
            inner,
            counter,
            header_name: HeaderName::from_static(header_name),
            trailer_sent: false,
        }
        .boxed()
    }
}

impl Body for TrailerCounterBody {
    type Data = Bytes;
    type Error = SseError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.as_mut().get_mut();
        if this.trailer_sent {
            return Poll::Ready(None);
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(None) => {
                this.trailer_sent = true;
                let total = this.counter.load(Ordering::Relaxed);
                if total > 0
                    && let Ok(hv) = HeaderValue::from_str(&total.to_string())
                {
                    let mut map = HeaderMap::new();
                    map.insert(this.header_name.clone(), hv);
                    return Poll::Ready(Some(Ok(Frame::trailers(map))));
                }
                Poll::Ready(None)
            }
            other => other,
        }
    }
}

/// Zero-buffering Hyper `Body` adapter that transforms and immediately flushes every chunk.
///
/// Guarantees strict HTTP frame ordering: if a trailing metadata frame (e.g. `Frame::trailers`)
/// arrives before EOF, the transform is finalized and its trailing bytes (such as the gzip CRC32
/// footer) are emitted strictly BEFORE the trailer frame.
pub struct TransformBody {
    inner: BoxedBody,
    transform: StreamTransform,
    finished: bool,
    pending_trailer: Option<Frame<Bytes>>,
}

impl TransformBody {
    pub fn wrap(inner: BoxedBody, transform: StreamTransform) -> BoxedBody {
        Self {
            inner,
            transform,
            finished: false,
            pending_trailer: None,
        }
        .boxed()
    }
}

impl Body for TransformBody {
    type Data = Bytes;
    type Error = SseError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.as_mut().get_mut();
        loop {
            if let Some(trailer) = this.pending_trailer.take() {
                return Poll::Ready(Some(Ok(trailer)));
            }
            if this.finished {
                return Poll::Ready(None);
            }
            match Pin::new(&mut this.inner).poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        match this.transform.push_chunk(&chunk) {
                            Ok(out) if !out.is_empty() => {
                                return Poll::Ready(Some(Ok(Frame::data(out))));
                            }
                            Ok(_) => continue,
                            Err(e) => {
                                this.finished = true;
                                return Poll::Ready(Some(Err(e)));
                            }
                        }
                    }
                    Err(non_data_frame) => {
                        this.finished = true;
                        match this.transform.finish() {
                            Ok(tail) if !tail.is_empty() => {
                                this.pending_trailer = Some(non_data_frame);
                                return Poll::Ready(Some(Ok(Frame::data(tail))));
                            }
                            Ok(_) => return Poll::Ready(Some(Ok(non_data_frame))),
                            Err(e) => return Poll::Ready(Some(Err(e))),
                        }
                    }
                },
                Poll::Ready(Some(Err(e))) => {
                    this.finished = true;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    this.finished = true;
                    match this.transform.finish() {
                        Ok(tail) if !tail.is_empty() => {
                            return Poll::Ready(Some(Ok(Frame::data(tail))));
                        }
                        Ok(_) => return Poll::Ready(None),
                        Err(e) => return Poll::Ready(Some(Err(e))),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use std::io::Read;

    #[test]
    fn gzip_flushes_every_sse_chunk_immediately() {
        let mut enc = StreamingGzipEncoder::new(1);
        let c1 = b"data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n";
        let c2 = b"data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n";
        let c3 = b"data: [DONE]\n\n";

        let o1 = enc.push_chunk(c1).unwrap();
        assert!(!o1.is_empty(), "first SSE chunk must flush immediately");
        let o2 = enc.push_chunk(c2).unwrap();
        assert!(!o2.is_empty(), "second SSE chunk must flush immediately");
        let o3 = enc.push_chunk(c3).unwrap();
        let tail = enc.finish().unwrap();

        let mut all = Vec::new();
        all.extend_from_slice(&o1);
        all.extend_from_slice(&o2);
        all.extend_from_slice(&o3);
        all.extend_from_slice(&tail);

        let mut dec = GzDecoder::new(&all[..]);
        let mut decoded = Vec::new();
        dec.read_to_end(&mut decoded).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(c1);
        expected.extend_from_slice(c2);
        expected.extend_from_slice(c3);
        assert_eq!(decoded, expected);
    }

    #[test]
    fn zstd_streaming_encode_and_decode_flushes_per_chunk() {
        let mut enc = StreamingZstdEncoder::new(1).unwrap();
        let mut dec = StreamingZstdDecoder::new().unwrap();

        let chunks = [
            &b"data: {\"delta\":\"chunk-1\"}\n\n"[..],
            &b"data: {\"delta\":\"chunk-2\"}\n\n"[..],
            &b"data: [DONE]\n\n"[..],
        ];
        let mut total_decoded = Vec::new();
        for ch in chunks {
            let wire = enc.push_chunk(ch).unwrap();
            assert!(!wire.is_empty(), "zstd chunk must flush immediately");
            let plain = dec.push_chunk(&wire).unwrap();
            assert_eq!(
                plain.as_ref(),
                ch,
                "decoder must emit SSE chunk immediately"
            );
            total_decoded.extend_from_slice(&plain);
        }
        let enc_tail = enc.finish().unwrap();
        let dec_tail1 = dec.push_chunk(&enc_tail).unwrap();
        let dec_tail2 = dec.finish().unwrap();
        total_decoded.extend_from_slice(&dec_tail1);
        total_decoded.extend_from_slice(&dec_tail2);

        let expected: Vec<u8> = chunks.concat();
        assert_eq!(total_decoded, expected);
    }

    #[tokio::test]
    async fn transform_body_emits_gzip_footer_strictly_before_trailers() {
        use http_body_util::StreamBody;
        use tokio::sync::mpsc;

        let (tx, rx) = mpsc::channel(8);
        let stream = futures_util::stream::unfold(rx, |mut r| async {
            r.recv().await.map(|item| (item, r))
        });
        let raw_body: BoxedBody = StreamBody::new(stream).boxed();
        let mut transformed = TransformBody::wrap(raw_body, StreamTransform::gzip_encode(1));

        let payload = b"data: {\"delta\":\"hello\"}\n\n";
        tx.send(Ok(Frame::data(Bytes::from_static(payload))))
            .await
            .unwrap();
        let mut trailer_map = HeaderMap::new();
        trailer_map.insert(
            HeaderName::from_static("x-vg-raw-down-bytes"),
            HeaderValue::from_static("26"),
        );
        tx.send(Ok(Frame::trailers(trailer_map))).await.unwrap();
        drop(tx);

        let mut data_bytes = Vec::new();
        let mut saw_trailer = false;
        while let Some(res) = transformed.frame().await {
            let frame = res.unwrap();
            if let Some(d) = frame.data_ref() {
                assert!(
                    !saw_trailer,
                    "data frames must NEVER be emitted after trailers"
                );
                data_bytes.extend_from_slice(d);
            } else if let Some(t) = frame.trailers_ref() {
                assert_eq!(
                    t.get("x-vg-raw-down-bytes").and_then(|v| v.to_str().ok()),
                    Some("26")
                );
                saw_trailer = true;
            }
        }
        assert!(saw_trailer, "trailer must be preserved");
        let mut dec = GzDecoder::new(&data_bytes[..]);
        let mut decoded = Vec::new();
        dec.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn decode_client_body_bounded_handles_gzip_zstd_br_and_blocks_bomb() {
        let plain = b"{\"messages\":[{\"role\":\"user\",\"content\":\"hello world!\"}]}".repeat(64);

        // gzip / x-gzip
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&plain).unwrap();
        let gz_bytes = gz.finish().unwrap();
        assert_eq!(
            decode_client_body_bounded("gzip", &gz_bytes, plain.len() + 16)
                .unwrap()
                .unwrap()
                .as_ref(),
            plain.as_slice()
        );
        assert_eq!(
            decode_client_body_bounded("X-GZIP", &gz_bytes, plain.len())
                .unwrap()
                .unwrap()
                .as_ref(),
            plain.as_slice()
        );

        // zstd
        let zstd_bytes = zstd::stream::encode_all(&plain[..], 1).unwrap();
        assert_eq!(
            decode_client_body_bounded("zstd", &zstd_bytes, plain.len())
                .unwrap()
                .unwrap()
                .as_ref(),
            plain.as_slice()
        );

        // brotli
        let mut br_bytes = Vec::new();
        {
            let mut br_enc = CompressorWriter::new(&mut br_bytes, 4096, 4, 20);
            br_enc.write_all(&plain).unwrap();
        }
        assert_eq!(
            decode_client_body_bounded("br", &br_bytes, plain.len())
                .unwrap()
                .unwrap()
                .as_ref(),
            plain.as_slice()
        );

        // Unsupported / multi-layer -> Ok(None) for safe passthrough
        assert!(
            decode_client_body_bounded("deflate", &gz_bytes, plain.len())
                .unwrap()
                .is_none()
        );
        assert!(
            decode_client_body_bounded("gzip, br", &gz_bytes, plain.len())
                .unwrap()
                .is_none()
        );

        // Bomb / size cap exceeded -> Err containing "exceeds"
        let err = decode_client_body_bounded("gzip", &gz_bytes, plain.len() - 1)
            .expect_err("must reject decoded body exceeding max_bytes");
        assert!(
            err.to_string().contains("exceeds"),
            "unexpected error: {err}"
        );
    }
}
