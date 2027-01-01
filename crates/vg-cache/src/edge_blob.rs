use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use moka::policy::EvictionPolicy;
use moka::sync::Cache;

const IDLE_TTL: Duration = Duration::from_secs(6 * 3600);

type BlobIndexKey = (Arc<str>, [u8; 8], [u8; 32]);

/// Zero-plaintext Edge index tracking which attachment hashes have been confirmed stored on Origin.
///
/// Consumes ~64 bytes per entry, letting a 512 MiB Edge VPS track hundreds of thousands of blobs.
pub struct EdgeBlobIndex {
    cache: Cache<BlobIndexKey, u64>,
}

impl EdgeBlobIndex {
    pub fn new(max_entries: u64) -> Arc<Self> {
        let cache = Cache::builder()
            .max_capacity(max_entries.max(1024))
            .eviction_policy(EvictionPolicy::lru())
            .time_to_idle(IDLE_TTL)
            .build();
        Arc::new(Self { cache })
    }

    pub fn is_acked(&self, origin_id: &Arc<str>, tenant_scope: [u8; 8], sha256: [u8; 32]) -> bool {
        self.cache
            .contains_key(&(Arc::clone(origin_id), tenant_scope, sha256))
    }

    pub fn mark_acked(&self, origin_id: &Arc<str>, tenant_scope: [u8; 8], sha256: [u8; 32]) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.cache
            .insert((Arc::clone(origin_id), tenant_scope, sha256), now);
    }

    pub fn invalidate(&self, origin_id: &Arc<str>, tenant_scope: [u8; 8], sha256: [u8; 32]) {
        self.cache
            .invalidate(&(Arc::clone(origin_id), tenant_scope, sha256));
    }

    pub fn entry_count(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.entry_count()
    }
}
