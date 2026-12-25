use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use moka::sync::Cache;

const IDLE_TTL: Duration = Duration::from_secs(6 * 3600);

type ScopedHash = ([u8; 8], [u8; 32]);

/// Origin-side byte-budgeted W-TinyLFU cache storing confirmed skeleton bases.
pub struct OriginBaseCache {
    cache: Cache<ScopedHash, Bytes>,
}

impl OriginBaseCache {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let cache = Cache::builder()
            .max_capacity(cap)
            .time_to_idle(IDLE_TTL)
            .weigher(|_k: &ScopedHash, v: &Bytes| {
                (v.len().saturating_add(64)).min(u32::MAX as usize) as u32
            })
            .build();
        Arc::new(Self { cache })
    }

    pub fn get(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) -> Option<Bytes> {
        self.cache.get(&(tenant_scope, sha256))
    }

    pub fn insert(&self, tenant_scope: [u8; 8], sha256: [u8; 32], data: Bytes) {
        self.cache.insert((tenant_scope, sha256), data);
    }

    pub fn entry_count(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.entry_count()
    }

    pub fn weighted_size(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.weighted_size()
    }
}

/// Origin-side byte-budgeted W-TinyLFU cache storing deduplicated attachment blobs.
pub struct OriginBlobCache {
    cache: Cache<ScopedHash, Bytes>,
}

impl OriginBlobCache {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let cache = Cache::builder()
            .max_capacity(cap)
            .time_to_idle(IDLE_TTL)
            .weigher(|_k: &ScopedHash, v: &Bytes| {
                (v.len().saturating_add(64)).min(u32::MAX as usize) as u32
            })
            .build();
        Arc::new(Self { cache })
    }

    pub fn get(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) -> Option<Bytes> {
        self.cache.get(&(tenant_scope, sha256))
    }

    pub fn insert(&self, tenant_scope: [u8; 8], sha256: [u8; 32], data: Bytes) {
        self.cache.insert((tenant_scope, sha256), data);
    }

    pub fn entry_count(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.entry_count()
    }

    pub fn weighted_size(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.weighted_size()
    }
}

/// Origin-side byte-budgeted W-TinyLFU cache storing FastCDC content-defined chunks (M3).
pub struct OriginChunkCache {
    cache: Cache<ScopedHash, Bytes>,
}

impl OriginChunkCache {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let cache = Cache::builder()
            .max_capacity(cap)
            .time_to_idle(IDLE_TTL)
            .weigher(|_k: &ScopedHash, v: &Bytes| {
                (v.len().saturating_add(64)).min(u32::MAX as usize) as u32
            })
            .build();
        Arc::new(Self { cache })
    }

    pub fn get(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) -> Option<Bytes> {
        self.cache.get(&(tenant_scope, sha256))
    }

    pub fn insert(&self, tenant_scope: [u8; 8], sha256: [u8; 32], data: Bytes) {
        self.cache.insert((tenant_scope, sha256), data);
    }

    pub fn entry_count(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.entry_count()
    }

    pub fn weighted_size(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.weighted_size()
    }
}
