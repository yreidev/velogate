use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::{Bytes, BytesMut};
use sha2::{Digest, Sha256};

use crate::CodecError;

/// Global in-memory byte budget for inflight request bodies.
#[derive(Debug)]
pub struct InflightBudget {
    max_bytes: usize,
    used_bytes: AtomicUsize,
}

impl InflightBudget {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            max_bytes,
            used_bytes: AtomicUsize::new(0),
        })
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes.load(Ordering::Relaxed)
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn try_reserve(self: &Arc<Self>, bytes: usize) -> Option<BudgetGuard> {
        if bytes == 0 {
            return Some(BudgetGuard {
                budget: Arc::clone(self),
                reserved: 0,
            });
        }
        let mut cur = self.used_bytes.load(Ordering::Relaxed);
        loop {
            let next = cur.checked_add(bytes)?;
            if next > self.max_bytes {
                return None;
            }
            match self.used_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return Some(BudgetGuard {
                        budget: Arc::clone(self),
                        reserved: bytes,
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

#[derive(Debug)]
pub struct BudgetGuard {
    budget: Arc<InflightBudget>,
    reserved: usize,
}

impl BudgetGuard {
    fn try_grow(&mut self, additional: usize) -> bool {
        if additional == 0 {
            return true;
        }
        if let Some(extra) = self.budget.try_reserve(additional) {
            self.reserved += extra.reserved;
            std::mem::forget(extra);
            true
        } else {
            false
        }
    }

    fn release_all(&mut self) {
        if self.reserved > 0 {
            self.budget
                .used_bytes
                .fetch_sub(self.reserved, Ordering::Release);
            self.reserved = 0;
        }
    }
}

impl Drop for BudgetGuard {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Request body retained either in RAM (under `InflightBudget`) or spilled to a
/// private anonymous unlinked temporary file (`tempfile::tempfile_in`, automatically
/// reclaimed by the kernel when dropped, leaving no plaintext on disk).
#[derive(Debug)]
pub enum BodyStore {
    InMem { data: Bytes, _guard: BudgetGuard },
    Spilled { file: File, len: usize },
}

impl BodyStore {
    pub fn len(&self) -> usize {
        match self {
            BodyStore::InMem { data, .. } => data.len(),
            BodyStore::Spilled { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_spilled(&self) -> bool {
        matches!(self, BodyStore::Spilled { .. })
    }

    /// Return body bytes (zero-copy clone when in RAM; reads from anonymous fd when spilled).
    pub fn to_bytes(&self) -> Result<Bytes, CodecError> {
        match self {
            BodyStore::InMem { data, .. } => Ok(data.clone()),
            BodyStore::Spilled { file, len } => {
                let mut f = file.try_clone()?;
                f.seek(SeekFrom::Start(0))?;
                let mut buf = Vec::with_capacity(*len);
                f.read_to_end(&mut buf)?;
                Ok(Bytes::from(buf))
            }
        }
    }

    /// Stream-compute SHA-256 without doubling memory when spilled.
    pub fn compute_sha256(&self) -> Result<[u8; 32], CodecError> {
        let mut hasher = Sha256::new();
        match self {
            BodyStore::InMem { data, .. } => hasher.update(data),
            BodyStore::Spilled { file, .. } => {
                let mut f = file.try_clone()?;
                f.seek(SeekFrom::Start(0))?;
                let mut chunk = [0u8; 64 * 1024];
                loop {
                    let n = f.read(&mut chunk)?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&chunk[..n]);
                }
            }
        }
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Ok(out)
    }
}

/// Incremental writer that buffers in memory up to `spill_threshold_bytes` (or until
/// `InflightBudget` is exhausted) and then transparently spills to an unlinked temp file.
pub struct BodyWriter {
    spill_dir: PathBuf,
    spill_threshold_bytes: usize,
    max_body_bytes: usize,
    total_len: usize,
    state: WriterState,
}

enum WriterState {
    InMem { buf: BytesMut, guard: BudgetGuard },
    Spilled { file: File },
}

impl BodyWriter {
    pub fn new(
        budget: Arc<InflightBudget>,
        spill_dir: impl AsRef<Path>,
        spill_threshold_bytes: usize,
        max_body_bytes: usize,
    ) -> Self {
        let guard = BudgetGuard {
            budget,
            reserved: 0,
        };
        Self {
            spill_dir: spill_dir.as_ref().to_path_buf(),
            spill_threshold_bytes,
            max_body_bytes,
            total_len: 0,
            state: WriterState::InMem {
                buf: BytesMut::new(),
                guard,
            },
        }
    }

    pub fn len(&self) -> usize {
        self.total_len
    }

    pub fn is_empty(&self) -> bool {
        self.total_len == 0
    }

    pub fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), CodecError> {
        if chunk.is_empty() {
            return Ok(());
        }
        let next_total = self.total_len.saturating_add(chunk.len());
        if next_total > self.max_body_bytes {
            return Err(CodecError::PayloadTooLarge {
                limit: self.max_body_bytes,
            });
        }

        let need_spill = match &mut self.state {
            WriterState::InMem { buf, guard } => {
                if next_total > self.spill_threshold_bytes || !guard.try_grow(chunk.len()) {
                    true
                } else {
                    buf.extend_from_slice(chunk);
                    false
                }
            }
            WriterState::Spilled { file } => {
                file.write_all(chunk)?;
                false
            }
        };

        if need_spill {
            self.spill_to_disk(chunk)?;
        }

        self.total_len = next_total;
        Ok(())
    }

    fn spill_to_disk(&mut self, incoming: &[u8]) -> Result<(), CodecError> {
        if !self.spill_dir.exists() {
            let _ = std::fs::create_dir_all(&self.spill_dir);
        }
        let mut file = tempfile::tempfile_in(&self.spill_dir).or_else(|_| tempfile::tempfile())?;
        if let WriterState::InMem { buf, guard } = &mut self.state {
            if !buf.is_empty() {
                file.write_all(buf)?;
            }
            buf.clear();
            guard.release_all();
        }
        file.write_all(incoming)?;
        self.state = WriterState::Spilled { file };
        Ok(())
    }

    pub fn finish(self) -> Result<BodyStore, CodecError> {
        match self.state {
            WriterState::InMem { buf, guard } => Ok(BodyStore::InMem {
                data: buf.freeze(),
                _guard: guard,
            }),
            WriterState::Spilled { mut file } => {
                file.flush()?;
                Ok(BodyStore::Spilled {
                    file,
                    len: self.total_len,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spills_when_threshold_or_budget_exceeded() {
        let budget = InflightBudget::new(1024);
        let dir = std::env::temp_dir().join("velogate-spill-test");
        let mut w = BodyWriter::new(Arc::clone(&budget), &dir, 512, 4096);
        w.write_chunk(&[b'a'; 300]).unwrap();
        assert_eq!(budget.used_bytes(), 300);
        w.write_chunk(&[b'b'; 300]).unwrap();
        assert_eq!(budget.used_bytes(), 0);
        let store = w.finish().unwrap();
        assert!(store.is_spilled());
        assert_eq!(store.len(), 600);
        let raw = store.to_bytes().unwrap();
        assert_eq!(&raw[..300], &[b'a'; 300]);
        assert_eq!(&raw[300..], &[b'b'; 300]);
        assert_eq!(
            store.compute_sha256().unwrap(),
            vg_proto::compute_sha256(&raw)
        );
    }

    #[test]
    fn releases_budget_on_drop() {
        let budget = InflightBudget::new(2048);
        let dir = std::env::temp_dir().join("velogate-spill-test");
        {
            let mut w = BodyWriter::new(Arc::clone(&budget), &dir, 2048, 4096);
            w.write_chunk(&[1u8; 400]).unwrap();
            let store = w.finish().unwrap();
            assert!(!store.is_spilled());
            assert_eq!(budget.used_bytes(), 400);
        }
        assert_eq!(budget.used_bytes(), 0);
    }
}
