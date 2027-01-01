use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use parking_lot::Mutex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zstd_safe::{
    CCtx, CONTENTSIZE_ERROR, CONTENTSIZE_UNKNOWN, CParameter, DCtx, DParameter, DictContentType,
    ResetDirective,
};

use crate::CodecError;

#[derive(Debug, Clone)]
pub enum CompressOutcome {
    /// Compressed bytes achieved meaningful savings (< 98% of original).
    Compressed(Bytes),
    /// Output was >= 98% of input; caller should skip Zstd and send raw/skeleton.
    NegativeRatio,
}

/// Fixed-size pooled `CCtx` / `DCtx` manager bounded by a concurrency semaphore.
///
/// Reuses contexts across requests to prevent high-frequency allocator churn
/// on small-RAM Edge VPSes, and caps `window_log` dynamically per request.
pub struct ZstdPool {
    compress_sem: Arc<Semaphore>,
    decompress_sem: Arc<Semaphore>,
    cctxs: Mutex<Vec<CCtx<'static>>>,
    dctxs: Mutex<Vec<DCtx<'static>>>,
    max_c_slots: usize,
    max_d_slots: usize,
    max_window_log: u32,
    compression_level: i32,
    queue_timeout: Duration,
}

impl ZstdPool {
    pub fn new(
        compress_concurrency: usize,
        decompress_concurrency: usize,
        max_window_log: u32,
        queue_timeout_ms: u64,
    ) -> Arc<Self> {
        let c_slots = compress_concurrency.max(1);
        let d_slots = decompress_concurrency.max(1);

        let mut cctxs = Vec::with_capacity(c_slots);
        for _ in 0..c_slots {
            cctxs.push(CCtx::create());
        }
        let mut dctxs = Vec::with_capacity(d_slots);
        for _ in 0..d_slots {
            dctxs.push(DCtx::create());
        }

        Arc::new(Self {
            compress_sem: Arc::new(Semaphore::new(c_slots)),
            decompress_sem: Arc::new(Semaphore::new(d_slots)),
            cctxs: Mutex::new(cctxs),
            dctxs: Mutex::new(dctxs),
            max_c_slots: c_slots,
            max_d_slots: d_slots,
            max_window_log: max_window_log.clamp(18, 27),
            compression_level: 1,
            queue_timeout: Duration::from_millis(queue_timeout_ms.max(50)),
        })
    }

    pub fn max_window_log(&self) -> u32 {
        self.max_window_log
    }

    pub fn compress_concurrency(&self) -> usize {
        self.max_c_slots
    }

    pub fn queue_timeout_ms(&self) -> u64 {
        self.queue_timeout.as_millis() as u64
    }

    /// Acquire a compression slot with backpressure timeout.
    pub async fn acquire_compress_slot(&self) -> Result<OwnedSemaphorePermit, CodecError> {
        tokio::time::timeout(
            self.queue_timeout,
            Arc::clone(&self.compress_sem).acquire_owned(),
        )
        .await
        .map_err(|_| CodecError::QueueTimeout {
            timeout_ms: self.queue_timeout.as_millis() as u64,
        })?
        .map_err(|_| CodecError::Zstd("compress semaphore closed".into()))
    }

    /// Acquire a decompression slot.
    pub async fn acquire_decompress_slot(&self) -> Result<OwnedSemaphorePermit, CodecError> {
        Arc::clone(&self.decompress_sem)
            .acquire_owned()
            .await
            .map_err(|_| CodecError::Zstd("decompress semaphore closed".into()))
    }

    /// Synchronous compression using a pooled `CCtx` (call inside `spawn_blocking`
    /// while holding a permit from `acquire_compress_slot`).
    pub fn compress_sync(
        &self,
        src: &[u8],
        prefix: Option<&[u8]>,
        enforce_negative_guard: bool,
    ) -> Result<CompressOutcome, CodecError> {
        let mut cctx = self.cctxs.lock().pop().unwrap_or_else(CCtx::create);
        let res = self.run_compress(&mut cctx, src, prefix, enforce_negative_guard);
        let mut pool = self.cctxs.lock();
        if pool.len() < self.max_c_slots {
            pool.push(cctx);
        }
        res
    }

    fn run_compress(
        &self,
        cctx: &mut CCtx<'static>,
        src: &[u8],
        prefix: Option<&[u8]>,
        enforce_negative_guard: bool,
    ) -> Result<CompressOutcome, CodecError> {
        cctx.reset(ResetDirective::SessionAndParameters)
            .map_err(zstd_err)?;

        let base_len = prefix.map_or(0, <[u8]>::len);
        let wlog = compute_window_log(base_len, src.len(), self.max_window_log);

        cctx.set_parameter(CParameter::CompressionLevel(self.compression_level))
            .map_err(zstd_err)?;
        cctx.set_parameter(CParameter::ContentSizeFlag(true))
            .map_err(zstd_err)?;
        cctx.set_parameter(CParameter::ChecksumFlag(false))
            .map_err(zstd_err)?;
        if prefix.is_some() || src.len() >= 64 * 1024 {
            cctx.set_parameter(CParameter::EnableLongDistanceMatching(true))
                .map_err(zstd_err)?;
            cctx.set_parameter(CParameter::WindowLog(wlog))
                .map_err(zstd_err)?;
        }

        if let Some(base) = prefix {
            let bound = zstd_safe::compress_bound(src.len());
            let mut out = Vec::with_capacity(bound);
            cctx.compress_with_prefix(&mut out, src, base)
                .map_err(zstd_err)?;
            let _ = cctx.reset(ResetDirective::SessionAndParameters);
            return finalize_compress_outcome(out, src.len(), enforce_negative_guard);
        }

        let bound = zstd_safe::compress_bound(src.len());
        let mut out = Vec::with_capacity(bound);
        cctx.compress2(&mut out, src).map_err(zstd_err)?;
        finalize_compress_outcome(out, src.len(), enforce_negative_guard)
    }

    /// Synchronous decompression using a pooled `DCtx` with strict bomb protection.
    ///
    /// Checks frame `pledged_src_size <= max_decompressed_bytes` BEFORE allocating.
    pub fn decompress_sync(
        &self,
        compressed: &[u8],
        prefix: Option<&[u8]>,
        max_decompressed_bytes: usize,
    ) -> Result<Bytes, CodecError> {
        let pledged = match zstd_safe::get_frame_content_size(compressed) {
            Ok(Some(size)) => {
                if size == CONTENTSIZE_ERROR || size == CONTENTSIZE_UNKNOWN {
                    return Err(CodecError::DecompressionBomb(
                        "missing or invalid pledged_src_size in zstd frame".into(),
                    ));
                }
                usize::try_from(size).map_err(|_| {
                    CodecError::DecompressionBomb("pledged_src_size overflows usize".into())
                })?
            }
            Ok(None) => {
                return Err(CodecError::DecompressionBomb(
                    "zstd frame lacks pledged_src_size header".into(),
                ));
            }
            Err(_) => {
                return Err(CodecError::DecompressionBomb(
                    "corrupted zstd frame header".into(),
                ));
            }
        };

        if pledged > max_decompressed_bytes {
            return Err(CodecError::DecompressionBomb(format!(
                "pledged_src_size {pledged} exceeds max_decompressed_bytes {max_decompressed_bytes}"
            )));
        }

        let mut dctx = self.dctxs.lock().pop().unwrap_or_else(DCtx::create);
        let res = run_decompress(&mut dctx, compressed, prefix, pledged);
        let _ = dctx.reset(ResetDirective::SessionAndParameters);
        let mut pool = self.dctxs.lock();
        if pool.len() < self.max_d_slots {
            pool.push(dctx);
        }
        res
    }
}

fn finalize_compress_outcome(
    out: Vec<u8>,
    src_len: usize,
    enforce_negative_guard: bool,
) -> Result<CompressOutcome, CodecError> {
    if enforce_negative_guard
        && src_len > 0
        && out.len().saturating_mul(100) >= src_len.saturating_mul(98)
    {
        return Ok(CompressOutcome::NegativeRatio);
    }
    Ok(CompressOutcome::Compressed(Bytes::from(out)))
}

fn run_decompress(
    dctx: &mut DCtx<'static>,
    compressed: &[u8],
    prefix: Option<&[u8]>,
    pledged: usize,
) -> Result<Bytes, CodecError> {
    dctx.reset(ResetDirective::SessionAndParameters)
        .map_err(zstd_err)?;
    dctx.set_parameter(DParameter::WindowLogMax(27))
        .map_err(zstd_err)?;
    if let Some(base) = prefix {
        dctx.load_dictionary_advanced(base, DictContentType::RawContent)
            .map_err(zstd_err)?;
    }
    let mut out = Vec::with_capacity(pledged);
    let written = dctx.decompress(&mut out, compressed).map_err(zstd_err)?;
    if written != pledged || out.len() != pledged {
        return Err(CodecError::DecompressionBomb(format!(
            "decompressed size {written} != pledged_src_size {pledged}"
        )));
    }
    Ok(Bytes::from(out))
}

/// Dynamic window log capped at `max_window_log` (default 22 = 4 MiB on 1-2 GiB Edges).
pub fn compute_window_log(base_len: usize, src_len: usize, max_window_log: u32) -> u32 {
    let combined = base_len.saturating_add(src_len).max(1);
    let needed = usize::BITS - combined.saturating_sub(1).leading_zeros();
    let cap = max_window_log.clamp(18, 27);
    needed.clamp(18, cap)
}

fn zstd_err(code: usize) -> CodecError {
    CodecError::Zstd(zstd_safe::get_error_name(code).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_log_caps_correctly() {
        assert_eq!(compute_window_log(0, 64 * 1024, 22), 18);
        assert_eq!(compute_window_log(512 * 1024, 520 * 1024, 22), 21);
        assert_eq!(compute_window_log(4 * 1024 * 1024, 4 * 1024 * 1024, 22), 22);
        assert_eq!(compute_window_log(4 * 1024 * 1024, 4 * 1024 * 1024, 24), 23);
    }

    #[test]
    fn prefix_delta_compresses_multiturn_heavily() {
        let pool = ZstdPool::new(2, 2, 22, 1500);
        let mut base = String::with_capacity(256 * 1024);
        for i in 0..4000 {
            base.push_str(&format!(
                "{{\"role\":\"assistant\",\"content\":\"turn {i} analysis of velogate zstd prefix delta\"}}\n"
            ));
        }
        let mut next_turn = base.clone();
        next_turn
            .push_str("{\"role\":\"user\",\"content\":\"now add unit tests for prefix delta\"}\n");

        let CompressOutcome::Compressed(delta) = pool
            .compress_sync(next_turn.as_bytes(), Some(base.as_bytes()), true)
            .unwrap()
        else {
            panic!("expected strong delta compression");
        };

        assert!(
            delta.len() * 100 < next_turn.len(),
            "expected >100x delta compression, got {} -> {}",
            next_turn.len(),
            delta.len()
        );

        let rebuilt = pool
            .decompress_sync(&delta, Some(base.as_bytes()), 64 * 1024 * 1024)
            .unwrap();
        assert_eq!(rebuilt.as_ref(), next_turn.as_bytes());
    }

    #[test]
    fn rejects_compression_bomb() {
        let pool = ZstdPool::new(1, 1, 22, 1500);
        let big = vec![b'A'; 1024 * 1024];
        let CompressOutcome::Compressed(z) = pool.compress_sync(&big, None, false).unwrap() else {
            panic!("expected compressed");
        };
        assert!(z.len() < 1024);
        let err = pool.decompress_sync(&z, None, 64 * 1024).unwrap_err();
        assert!(matches!(err, CodecError::DecompressionBomb(_)));
    }
}
