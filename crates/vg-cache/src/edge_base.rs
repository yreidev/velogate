use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use dashmap::DashMap;
use http::HeaderMap;
use moka::policy::EvictionPolicy;
use moka::sync::Cache;
use parking_lot::Mutex;
use vg_proto::tenant_scope_from_request;
use xxhash_rust::xxh3::xxh3_64;

const IDLE_TTL: Duration = Duration::from_secs(6 * 3600);
const MIN_LCP_BYTES: usize = 512;
const DEFAULT_ORIGIN_ID: &str = "default";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub tenant_scope: [u8; 8],
    /// Non-empty when extracted from an explicit session header; empty for session-less bucket clustering.
    pub session_id: String,
    pub path: String,
}

impl SessionKey {
    pub fn is_explicit(&self) -> bool {
        !self.session_id.is_empty()
    }
}

/// Extract a strictly tenant-isolated session key from headers, query-string keys
/// (e.g. Gemini `?key=AIza...`), and normalized path.
pub fn extract_session_key(
    headers: &HeaderMap,
    raw_path_and_query: &str,
    session_header_names: &[String],
) -> SessionKey {
    let tenant_scope = tenant_scope_from_request(headers, raw_path_and_query);
    let path = raw_path_and_query
        .split('?')
        .next()
        .unwrap_or(raw_path_and_query)
        .to_string();

    for name in session_header_names {
        if let Some(val) = headers.get(name.as_str())
            && let Ok(s) = val.to_str()
        {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return SessionKey {
                    tenant_scope,
                    session_id: format!("{}:{trimmed}", name.to_ascii_lowercase()),
                    path,
                };
            }
        }
    }

    SessionKey {
        tenant_scope,
        session_id: String::new(),
        path,
    }
}

/// Compact multi-scale `xxh3_64` prefix & proportional deep-context fingerprint (~152 bytes).
///
/// Combines fixed early prefix anchors (`4K/16K/64K` + 8 offsets up to `384K`) with 4 dynamic
/// proportional offsets across the full payload length so multi-megabyte branching sub-agents
/// sharing the same first 400 KiB still select the exact matching branch base.
#[derive(Debug, Clone, Copy)]
struct PrefixFingerprint {
    h4k: Option<u64>,
    h16k: Option<u64>,
    h64k: Option<u64>,
    samples: [Option<u64>; 8],
    deep_samples: [Option<(usize, u64)>; 4],
}

impl PrefixFingerprint {
    fn compute(data: &[u8]) -> Self {
        let h4k = (data.len() >= 4096).then(|| xxh3_64(&data[..4096]));
        let h16k = (data.len() >= 16_384).then(|| xxh3_64(&data[..16_384]));
        let h64k = (data.len() >= 65_536).then(|| xxh3_64(&data[..65_536]));

        const OFFSETS: [usize; 8] = [
            0,
            2 * 1024,
            8 * 1024,
            24 * 1024,
            48 * 1024,
            96 * 1024,
            192 * 1024,
            384 * 1024,
        ];
        let mut samples = [None; 8];
        for (slot, &off) in samples.iter_mut().zip(OFFSETS.iter()) {
            if data.len() >= off + 256 {
                *slot = Some(xxh3_64(&data[off..off + 256]));
            }
        }

        // Dynamic deep-context checkpoints beyond 384 KiB at 256 KiB-aligned power milestones
        // (512K, 1M, 2M, 4M) so branches diverging deep in a 1-4 MiB conversation score distinctly!
        const DEEP_OFFSETS: [usize; 4] =
            [512 * 1024, 1024 * 1024, 2 * 1024 * 1024, 4 * 1024 * 1024];
        let mut deep_samples = [None; 4];
        for (slot, &off) in deep_samples.iter_mut().zip(DEEP_OFFSETS.iter()) {
            if data.len() >= off + 256 {
                *slot = Some((off, xxh3_64(&data[off..off + 256])));
            }
        }

        Self {
            h4k,
            h16k,
            h64k,
            samples,
            deep_samples,
        }
    }

    fn score_against(&self, other: &Self) -> u32 {
        let mut score = 0u32;
        if self.h64k.is_some() && self.h64k == other.h64k {
            score += 64;
        }
        if self.h16k.is_some() && self.h16k == other.h16k {
            score += 16;
        }
        if self.h4k.is_some() && self.h4k == other.h4k {
            score += 8;
        }
        for (a, b) in self.samples.iter().zip(other.samples.iter()) {
            if a.is_some() && a == b {
                score += 2;
            }
        }
        // Deep checkpoints carry exponentially higher weight so matching at 1 MiB beats matching only at 384 KiB.
        for (idx, (a, b)) in self
            .deep_samples
            .iter()
            .zip(other.deep_samples.iter())
            .enumerate()
        {
            if a.is_some() && a == b {
                score += 16u32 << idx;
            }
        }
        score
    }
}

struct CompressedBase {
    sha256: [u8; 32],
    #[allow(dead_code)]
    raw_len: usize,
    lz4_data: Bytes,
    fingerprint: PrefixFingerprint,
    /// Per-Origin confirmation set so multi-origin failover/failback never causes cross-origin 409s.
    acked_origins: Mutex<Vec<Arc<str>>>,
}

impl CompressedBase {
    fn new(sha256: [u8; 32], raw: &[u8]) -> Self {
        let compressed = lz4_flex::compress_prepend_size(raw);
        let fingerprint = PrefixFingerprint::compute(raw);
        Self {
            sha256,
            raw_len: raw.len(),
            lz4_data: Bytes::from(compressed),
            fingerprint,
            acked_origins: Mutex::new(Vec::new()),
        }
    }

    fn decompress(&self) -> Option<Bytes> {
        lz4_flex::decompress_size_prepended(&self.lz4_data)
            .ok()
            .map(Bytes::from)
    }

    fn is_acked_any(&self) -> bool {
        !self.acked_origins.lock().is_empty()
    }

    fn is_acked_for(&self, origin_id: &str) -> bool {
        self.acked_origins
            .lock()
            .iter()
            .any(|id| id.as_ref() == origin_id)
    }

    fn mark_acked_for(&self, origin_id: &Arc<str>) {
        let mut guard = self.acked_origins.lock();
        if !guard.iter().any(|id| id.as_ref() == origin_id.as_ref()) {
            guard.push(Arc::clone(origin_id));
        }
    }

    fn unack_for(&self, origin_id: &str) -> bool {
        let mut guard = self.acked_origins.lock();
        guard.retain(|id| id.as_ref() != origin_id);
        guard.is_empty()
    }
}

type EntryKey = ([u8; 8], [u8; 32]);

/// Edge-side LZ4-compressed LRU multi-base cache.
///
/// Stores skeletons compressed with `lz4_flex` and accounts cache weight by actual
/// compressed byte size, multiplying effective session capacity by 4x-6x on small VPSes.
/// Uses `EvictionPolicy::lru()` so fresh `freq == 0` skeletons are always admitted at capacity.
pub struct EdgeBaseCache {
    entries: Cache<EntryKey, Arc<CompressedBase>>,
    buckets: DashMap<SessionKey, Mutex<VecDeque<[u8; 32]>>>,
    max_bases_per_session: usize,
}

impl EdgeBaseCache {
    pub fn new(max_bytes: usize, max_bases_per_session: usize) -> Arc<Self> {
        let cap = (max_bytes.max(1024 * 1024)) as u64;
        let entries = Cache::builder()
            .max_capacity(cap)
            .eviction_policy(EvictionPolicy::lru())
            .time_to_idle(IDLE_TTL)
            .weigher(|_k: &EntryKey, v: &Arc<CompressedBase>| {
                (v.lz4_data.len().saturating_add(256)).min(u32::MAX as usize) as u32
            })
            .build();

        Arc::new(Self {
            entries,
            buckets: DashMap::new(),
            max_bases_per_session: max_bases_per_session.clamp(1, 8),
        })
    }

    /// Insert a candidate skeleton as unacked (waiting for Origin's `X-VG-Ack-Base`).
    pub fn insert_unacked(&self, session: &SessionKey, skel_sha256: [u8; 32], raw_skel: &[u8]) {
        let entry_key = (session.tenant_scope, skel_sha256);
        if self.entries.get(&entry_key).is_none() {
            let compressed = Arc::new(CompressedBase::new(skel_sha256, raw_skel));
            self.entries.insert(entry_key, compressed);
        }

        // Prevent unbounded session bucket growth over days of unique `x-session-id` traffic.
        if self.buckets.len() > 4096 {
            self.prune_empty_buckets();
        }

        let bucket_limit = if session.is_explicit() {
            self.max_bases_per_session
        } else {
            (self.max_bases_per_session * 4).max(16)
        };

        let entry = self
            .buckets
            .entry(session.clone())
            .or_insert_with(|| Mutex::new(VecDeque::with_capacity(bucket_limit)));
        let mut q = entry.lock();
        q.retain(|h| self.entries.contains_key(&(session.tenant_scope, *h)));
        if let Some(pos) = q.iter().position(|h| *h == skel_sha256) {
            q.remove(pos);
        }
        q.push_front(skel_sha256);
        while q.len() > bucket_limit {
            // Prefer evicting the oldest *unacked* candidate so concurrent bursts never push
            // confirmed ACKed bases out of the session bucket.
            let unacked_pos = q.iter().rposition(|h| {
                self.entries
                    .get(&(session.tenant_scope, *h))
                    .is_none_or(|b| !b.is_acked_any())
            });
            if let Some(pos) = unacked_pos {
                // Avoid evicting the brand-new item at index 0 unless every older item is acked.
                if pos > 0 {
                    q.remove(pos);
                } else {
                    q.pop_back();
                }
            } else {
                q.pop_back();
            }
        }
    }

    fn prune_empty_buckets(&self) {
        self.buckets.retain(|sk, q_mutex| {
            let mut q = q_mutex.lock();
            q.retain(|h| self.entries.contains_key(&(sk.tenant_scope, *h)));
            !q.is_empty()
        });
    }

    /// Mark a base skeleton as explicitly confirmed stored by a specific Origin (`X-VG-Ack-Base`).
    pub fn mark_acked_for_origin(
        &self,
        origin_id: &Arc<str>,
        tenant_scope: [u8; 8],
        skel_sha256: [u8; 32],
    ) {
        if let Some(entry) = self.entries.get(&(tenant_scope, skel_sha256)) {
            entry.mark_acked_for(origin_id);
        }
    }

    /// Backwards-compatible single-origin ACK helper.
    pub fn mark_acked(&self, tenant_scope: [u8; 8], skel_sha256: [u8; 32]) {
        let default_id: Arc<str> = Arc::from(DEFAULT_ORIGIN_ID);
        self.mark_acked_for_origin(&default_id, tenant_scope, skel_sha256);
    }

    /// Remove ACK confirmation for a single Origin (e.g. after `409 missing-base` on that Origin)
    /// without invalidating other healthy Origins that still cache this base.
    pub fn evict_for_origin(&self, origin_id: &str, tenant_scope: [u8; 8], skel_sha256: [u8; 32]) {
        if let Some(entry) = self.entries.get(&(tenant_scope, skel_sha256))
            && entry.unack_for(origin_id)
        {
            self.entries.invalidate(&(tenant_scope, skel_sha256));
        }
    }

    /// Evict a base skeleton across all origins.
    pub fn evict(&self, tenant_scope: [u8; 8], skel_sha256: [u8; 32]) {
        self.entries.invalidate(&(tenant_scope, skel_sha256));
    }

    /// Select the best ACK'd base for a specific Origin using 2-stage multi-scale fingerprint + LCP.
    pub fn select_best_base_for_origin(
        &self,
        origin_id: &str,
        session: &SessionKey,
        current_skel: &[u8],
    ) -> Option<([u8; 32], Bytes)> {
        let bucket_ref = self.buckets.get(session)?;
        let candidate_hashes: Vec<[u8; 32]> = {
            let mut q = bucket_ref.lock();
            // Prune entries already evicted from moka.
            q.retain(|h| self.entries.contains_key(&(session.tenant_scope, *h)));
            q.iter().copied().collect()
        };
        drop(bucket_ref);

        if candidate_hashes.is_empty() {
            self.buckets.remove_if(session, |_, q| q.lock().is_empty());
            return None;
        }

        let cur_fp = PrefixFingerprint::compute(current_skel);
        let mut scored: Vec<(u32, usize, Arc<CompressedBase>)> = Vec::new();
        for (recency_idx, hash) in candidate_hashes.into_iter().enumerate() {
            if let Some(base) = self.entries.get(&(session.tenant_scope, hash))
                && base.is_acked_for(origin_id)
            {
                let fp_score = cur_fp.score_against(&base.fingerprint);
                scored.push((fp_score, recency_idx, base));
            }
        }
        if scored.is_empty() {
            return None;
        }

        // Sort descending by fingerprint score, then ascending by recency (newest first).
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        // Build top-3 shortlist: top 2 by fingerprint + newest acked candidate.
        let mut shortlist: Vec<(u32, Arc<CompressedBase>)> = Vec::with_capacity(3);
        for (fp_score, _, base) in scored.iter().take(2) {
            shortlist.push((*fp_score, Arc::clone(base)));
        }
        if let Some((fp_score, _, newest)) = scored.iter().min_by_key(|x| x.1)
            && !shortlist.iter().any(|(_, b)| b.sha256 == newest.sha256)
        {
            shortlist.push((*fp_score, Arc::clone(newest)));
        }

        let mut best: Option<(usize, u32, [u8; 32], Bytes)> = None;
        for (fp_score, cand) in shortlist {
            let Some(decompressed) = cand.decompress() else {
                continue;
            };
            let lcp = longest_common_prefix_len(&decompressed, current_skel);
            if lcp < MIN_LCP_BYTES && fp_score < 4 {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((best_lcp, best_fp, _, _)) => {
                    lcp > *best_lcp || (lcp == *best_lcp && fp_score > *best_fp)
                }
            };
            if replace {
                best = Some((lcp, fp_score, cand.sha256, decompressed));
            }
        }

        best.map(|(_, _, sha, bytes)| (sha, bytes))
    }

    /// Backwards-compatible single-origin base selector.
    pub fn select_best_base(
        &self,
        session: &SessionKey,
        current_skel: &[u8],
    ) -> Option<([u8; 32], Bytes)> {
        self.select_best_base_for_origin(DEFAULT_ORIGIN_ID, session, current_skel)
    }

    pub fn entry_count(&self) -> u64 {
        self.entries.run_pending_tasks();
        self.entries.entry_count()
    }

    pub fn weighted_size(&self) -> u64 {
        self.entries.run_pending_tasks();
        self.entries.weighted_size()
    }
}

#[inline]
fn longest_common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut i = 0usize;
    while i + 8 <= n && a[i..i + 8] == b[i..i + 8] {
        i += 8;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use vg_proto::compute_sha256;

    #[test]
    fn only_selects_acked_base_and_picks_longest_prefix() {
        let cache = EdgeBaseCache::new(16 * 1024 * 1024, 4);
        let key = SessionKey {
            tenant_scope: [7u8; 8],
            session_id: "x-session-id:s1".into(),
            path: "/v1/messages".into(),
        };

        let turn1 = format!("{}turn1", "X".repeat(8192));
        let h1 = compute_sha256(turn1.as_bytes());
        cache.insert_unacked(&key, h1, turn1.as_bytes());

        // Before X-VG-Ack-Base arrives, must NOT select unacked base.
        let turn2 = format!("{turn1}\nturn2_payload_here");
        assert!(cache.select_best_base(&key, turn2.as_bytes()).is_none());

        // After ACK, selects turn1 cleanly.
        cache.mark_acked(key.tenant_scope, h1);
        let (sel_h, sel_b) = cache.select_best_base(&key, turn2.as_bytes()).unwrap();
        assert_eq!(sel_h, h1);
        assert_eq!(sel_b.as_ref(), turn1.as_bytes());

        // Add turn2 and ack; turn3 should prefer turn2 (longer common prefix).
        let h2 = compute_sha256(turn2.as_bytes());
        cache.insert_unacked(&key, h2, turn2.as_bytes());
        cache.mark_acked(key.tenant_scope, h2);
        let turn3 = format!("{turn2}\nturn3_payload");
        let (sel_h2, _) = cache.select_best_base(&key, turn3.as_bytes()).unwrap();
        assert_eq!(sel_h2, h2);

        // Tenant isolation: another tenant cannot see this base.
        let other_key = SessionKey {
            tenant_scope: [9u8; 8],
            ..key.clone()
        };
        assert!(
            cache
                .select_best_base(&other_key, turn3.as_bytes())
                .is_none()
        );
    }

    #[test]
    fn unacked_burst_does_not_evict_confirmed_acked_base() {
        let cache = EdgeBaseCache::new(4 * 1024 * 1024, 2);
        let key = SessionKey {
            tenant_scope: [3u8; 8],
            session_id: "x-session-id:burst".into(),
            path: "/v1/responses".into(),
        };

        let golden = format!("{}golden_turn", "G".repeat(4096));
        let h_golden = compute_sha256(golden.as_bytes());
        cache.insert_unacked(&key, h_golden, golden.as_bytes());
        cache.mark_acked(key.tenant_scope, h_golden);

        // Simulate 5 concurrent unacked sub-requests: golden acked base must survive!
        for i in 0..5 {
            let sub = format!("{golden}_sub_{i}");
            let h = compute_sha256(sub.as_bytes());
            cache.insert_unacked(&key, h, sub.as_bytes());
        }

        let probe = format!("{golden}_next");
        let (picked, _) = cache
            .select_best_base(&key, probe.as_bytes())
            .expect("acked golden base must not be evicted by unacked burst");
        assert_eq!(picked, h_golden);
    }

    #[test]
    fn per_origin_ack_isolates_failover_and_deep_fingerprint_distinguishes_branches() {
        let cache = EdgeBaseCache::new(16 * 1024 * 1024, 4);
        let key = SessionKey {
            tenant_scope: [11u8; 8],
            session_id: "x-session-id:multi-origin".into(),
            path: "/v1/responses".into(),
        };
        let origin_a: Arc<str> = Arc::from("origin-a");
        let origin_b: Arc<str> = Arc::from("origin-b");

        // Build two 1.2 MiB branches sharing the exact same first 600 KiB prefix!
        let shared_head = "S".repeat(600 * 1024);
        let branch_a = format!("{shared_head}{}", "A".repeat(650 * 1024));
        let branch_b = format!("{shared_head}{}", "B".repeat(650 * 1024));
        let ha = compute_sha256(branch_a.as_bytes());
        let hb = compute_sha256(branch_b.as_bytes());

        cache.insert_unacked(&key, ha, branch_a.as_bytes());
        cache.insert_unacked(&key, hb, branch_b.as_bytes());
        cache.mark_acked_for_origin(&origin_a, key.tenant_scope, ha);
        cache.mark_acked_for_origin(&origin_a, key.tenant_scope, hb);

        // Origin B has NOT acked either base -> must return None (zero cross-origin 409!).
        let next_a = format!("{branch_a}_turn2");
        assert!(
            cache
                .select_best_base_for_origin(&origin_b, &key, next_a.as_bytes())
                .is_none()
        );

        // Origin A MUST pick branch_a (matching at 1 MiB deep checkpoint!) over newer branch_b.
        let (picked, _) = cache
            .select_best_base_for_origin(&origin_a, &key, next_a.as_bytes())
            .expect("origin_a must select matching deep branch");
        assert_eq!(picked, ha);

        // Evicting for origin_b does not affect origin_a.
        cache.evict_for_origin(&origin_b, key.tenant_scope, ha);
        assert!(
            cache
                .select_best_base_for_origin(&origin_a, &key, next_a.as_bytes())
                .is_some()
        );
    }
}
