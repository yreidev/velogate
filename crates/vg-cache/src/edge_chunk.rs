use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use moka::policy::EvictionPolicy;
use moka::sync::Cache;

const IDLE_TTL: Duration = Duration::from_secs(6 * 3600);

type ChunkIndexKey = (Arc<str>, [u8; 8], [u8; 32]);

/// Zero-plaintext Edge index tracking which FastCDC chunk hashes are confirmed cached on Origin.
///
/// Consumes ~64 bytes per entry, allowing low-RAM Edges to deduplicate multi-megabyte contexts
/// and cross-session system/tools prompts without storing any chunk plaintext in Edge RAM.
pub struct EdgeChunkIndex {
    cache: Cache<ChunkIndexKey, u64>,
}

impl EdgeChunkIndex {
    pub fn new(max_entries: u64) -> Arc<Self> {
        let cache = Cache::builder()
            .max_capacity(max_entries.max(4096))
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
