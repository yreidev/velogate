use std::io::Write;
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

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    fn take_bytes(&self) -> Bytes {
        let mut guard = self.0.lock();
        if guard.is_empty() {
            Bytes::new()
        } else {
            Bytes::from(std::mem::take(&mut *guard))
        }
    }
}

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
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
        let buf = SharedBuf::default();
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
        let buf = SharedBuf::default();
        let encoder = CompressorWriter::new(buf.clone(), 4096, quality.clamp(1, 11), 20);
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
        let buf = SharedBuf::default();
        let lvl = level.clamp(1, 19);
        let encoder = match dict {
            Some(d) => zstd::stream::write::Encoder::with_dictionary(buf.clone(), lvl, d)?,
            None => zstd::stream::write::Encoder::new(buf.clone(), lvl)?,
        };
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
        let buf = SharedBuf::default();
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
pub struct TransformBody {
    inner: BoxedBody,
    transform: StreamTransform,
    finished: bool,
}

impl TransformBody {
    pub fn wrap(inner: BoxedBody, transform: StreamTransform) -> BoxedBody {
        Self {
            inner,
            transform,
            finished: false,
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
                    Err(non_data_frame) => return Poll::Ready(Some(Ok(non_data_frame))),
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
}
