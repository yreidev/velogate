use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use moka::policy::EvictionPolicy;
use moka::sync::Cache;

const IDLE_TTL: Duration = Duration::from_secs(6 * 3600);

type ScopedHash = ([u8; 8], [u8; 32]);

/// Origin-side byte-budgeted LRU cache storing LZ4-compressed confirmed skeleton bases.
///
/// Uses strict recency-based LRU (`EvictionPolicy::lru()`) instead of W-TinyLFU because every
/// conversation turn introduces a brand-new SHA-256 (`freq == 0`) that is consumed once by the
/// next turn; under W-TinyLFU, full caches reject `freq == 0` inserts and cause 409 loops.
/// Storing skeletons LZ4-compressed multiplies effective Origin RAM capacity by ~6x-10x.
pub struct OriginBaseCache {
    cache: Cache<ScopedHash, Bytes>,
}

impl OriginBaseCache {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let cache = Cache::builder()
            .max_capacity(cap)
            .eviction_policy(EvictionPolicy::lru())
            .time_to_idle(IDLE_TTL)
            .weigher(|_k: &ScopedHash, v: &Bytes| {
                (v.len().saturating_add(64)).min(u32::MAX as usize) as u32
            })
            .build();
        Arc::new(Self { cache })
    }

    pub fn get(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) -> Option<Bytes> {
        let compressed = self.cache.get(&(tenant_scope, sha256))?;
        lz4_flex::decompress_size_prepended(&compressed)
            .ok()
            .map(Bytes::from)
    }

    pub fn insert(&self, tenant_scope: [u8; 8], sha256: [u8; 32], data: Bytes) {
        let compressed = Bytes::from(lz4_flex::compress_prepend_size(&data));
        self.cache.insert((tenant_scope, sha256), compressed);
    }

    pub fn invalidate(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) {
        self.cache.invalidate(&(tenant_scope, sha256));
    }

    pub fn invalidate_all(&self) {
        self.cache.invalidate_all();
        self.cache.run_pending_tasks();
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

/// Origin-side byte-budgeted LRU cache storing deduplicated attachment blobs.
///
/// Uses LRU so newly uploaded high-entropy attachments (`freq == 0` on Turn 1) are always
/// admitted even when the cache is at full byte capacity.
pub struct OriginBlobCache {
    cache: Cache<ScopedHash, Bytes>,
}

impl OriginBlobCache {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let cache = Cache::builder()
            .max_capacity(cap)
            .eviction_policy(EvictionPolicy::lru())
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

    pub fn invalidate(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) {
        self.cache.invalidate(&(tenant_scope, sha256));
    }

    pub fn invalidate_all(&self) {
        self.cache.invalidate_all();
        self.cache.run_pending_tasks();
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

/// Origin-side byte-budgeted LRU cache storing FastCDC content-defined chunks (M3).
pub struct OriginChunkCache {
    cache: Cache<ScopedHash, Bytes>,
}

impl OriginChunkCache {
    pub fn new(max_bytes: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let cache = Cache::builder()
            .max_capacity(cap)
            .eviction_policy(EvictionPolicy::lru())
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

    pub fn invalidate(&self, tenant_scope: [u8; 8], sha256: [u8; 32]) {
        self.cache.invalidate(&(tenant_scope, sha256));
    }

    pub fn invalidate_all(&self) {
        self.cache.invalidate_all();
        self.cache.run_pending_tasks();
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

#[cfg(test)]
mod tests {
    use super::*;
    use vg_proto::compute_sha256;

    fn incompressible_bytes(len: usize, seed: u64) -> Bytes {
        let mut out = Vec::with_capacity(len);
        let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
        while out.len() < len {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            out.extend_from_slice(&s.to_le_bytes());
        }
        out.truncate(len);
        Bytes::from(out)
    }

    #[test]
    fn origin_caches_always_admit_fresh_zero_freq_entries_at_full_capacity() {
        let tenant = [42u8; 8];

        // 1 MiB minimum cap: saturate OriginBaseCache with high-entropy entries and boost their frequency.
        let base_cache = OriginBaseCache::new(1024 * 1024);
        for i in 0u64..12 {
            let payload = incompressible_bytes(160 * 1024, i + 1);
            let h = compute_sha256(&payload);
            base_cache.insert(tenant, h, payload);
            // Access repeatedly to simulate hot older entries in main space.
            let _ = base_cache.get(tenant, h);
            let _ = base_cache.get(tenant, h);
        }
        let _ = base_cache.weighted_size();

        // Insert a brand-new freq=0 turn skeleton: MUST be admitted (never rejected like TinyLFU!).
        let fresh = incompressible_bytes(180 * 1024, 999);
        let fresh_hash = compute_sha256(&fresh);
        base_cache.insert(tenant, fresh_hash, fresh.clone());
        let _ = base_cache.weighted_size();
        assert_eq!(base_cache.get(tenant, fresh_hash), Some(fresh));

        // Same invariant for OriginBlobCache & OriginChunkCache at full capacity.
        let blob_cache = OriginBlobCache::new(1024 * 1024);
        for i in 0u64..12 {
            let payload = incompressible_bytes(160 * 1024, i + 100);
            let h = compute_sha256(&payload);
            blob_cache.insert(tenant, h, payload);
            let _ = blob_cache.get(tenant, h);
        }
        let _ = blob_cache.weighted_size();
        let fresh_blob = incompressible_bytes(180 * 1024, 1999);
        let fresh_blob_hash = compute_sha256(&fresh_blob);
        blob_cache.insert(tenant, fresh_blob_hash, fresh_blob.clone());
        let _ = blob_cache.weighted_size();
        assert_eq!(blob_cache.get(tenant, fresh_blob_hash), Some(fresh_blob));

        let chunk_cache = OriginChunkCache::new(1024 * 1024);
        for i in 0u64..100 {
            let payload = incompressible_bytes(16 * 1024, i + 500);
            let h = compute_sha256(&payload);
            chunk_cache.insert(tenant, h, payload);
            let _ = chunk_cache.get(tenant, h);
        }
        let _ = chunk_cache.weighted_size();
        let fresh_chunk = incompressible_bytes(16 * 1024, 2999);
        let fresh_chunk_hash = compute_sha256(&fresh_chunk);
        chunk_cache.insert(tenant, fresh_chunk_hash, fresh_chunk.clone());
        let _ = chunk_cache.weighted_size();
        assert_eq!(chunk_cache.get(tenant, fresh_chunk_hash), Some(fresh_chunk));
    }

    #[test]
    fn origin_base_cache_compresses_json_skeletons_with_lz4() {
        let tenant = [7u8; 8];
        let cache = OriginBaseCache::new(2 * 1024 * 1024);
        let mut raw = String::with_capacity(256 * 1024);
        for i in 0..3000 {
            raw.push_str(&format!(
                "{{\"role\":\"assistant\",\"content\":\"turn {i} lossless lz4 origin base\"}}\n"
            ));
        }
        let raw_bytes = Bytes::from(raw);
        let h = compute_sha256(&raw_bytes);
        cache.insert(tenant, h, raw_bytes.clone());
        let weighted = cache.weighted_size() as usize;
        assert!(
            weighted * 4 < raw_bytes.len(),
            "expected >4x LZ4 RAM compaction in OriginBaseCache, got raw={} weighted={weighted}",
            raw_bytes.len()
        );
        assert_eq!(cache.get(tenant, h), Some(raw_bytes));
    }
}
