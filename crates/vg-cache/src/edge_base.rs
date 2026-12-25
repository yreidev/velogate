use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use dashmap::DashMap;
use http::HeaderMap;
use moka::sync::Cache;
use parking_lot::Mutex;
use vg_proto::tenant_scope_from_headers;
use xxhash_rust::xxh3::xxh3_64;

const IDLE_TTL: Duration = Duration::from_secs(6 * 3600);
const MIN_LCP_BYTES: usize = 512;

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

/// Extract a strictly tenant-isolated session key from headers and normalized path.
pub fn extract_session_key(
    headers: &HeaderMap,
    raw_path: &str,
    session_header_names: &[String],
) -> SessionKey {
    let tenant_scope = tenant_scope_from_headers(headers);
    let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();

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

/// Compact multi-scale `xxh3_64` prefix & sampled-window fingerprint (~112 bytes).
#[derive(Debug, Clone, Copy)]
struct PrefixFingerprint {
    h4k: Option<u64>,
    h16k: Option<u64>,
    h64k: Option<u64>,
    samples: [Option<u64>; 8],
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
        Self {
            h4k,
            h16k,
            h64k,
            samples,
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
        score
    }
}

struct CompressedBase {
    sha256: [u8; 32],
    #[allow(dead_code)]
    raw_len: usize,
    lz4_data: Bytes,
    fingerprint: PrefixFingerprint,
    acked: AtomicBool,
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
            acked: AtomicBool::new(false),
        }
    }

    fn decompress(&self) -> Option<Bytes> {
        lz4_flex::decompress_size_prepended(&self.lz4_data)
            .ok()
            .map(Bytes::from)
    }

    fn is_acked(&self) -> bool {
        self.acked.load(Ordering::Acquire)
    }

    fn mark_acked(&self) {
        self.acked.store(true, Ordering::Release);
    }
}

type EntryKey = ([u8; 8], [u8; 32]);

/// Edge-side LZ4-compressed W-TinyLFU multi-base cache.
///
/// Stores skeletons compressed with `lz4_flex` and accounts cache weight by actual
/// compressed byte size, multiplying effective session capacity by 4x-6x on small VPSes.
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
        if let Some(pos) = q.iter().position(|h| *h == skel_sha256) {
            q.remove(pos);
        }
        q.push_front(skel_sha256);
        while q.len() > bucket_limit {
            q.pop_back();
        }
    }

    /// Mark a base skeleton as explicitly confirmed stored by Origin (`X-VG-Ack-Base`).
    pub fn mark_acked(&self, tenant_scope: [u8; 8], skel_sha256: [u8; 32]) {
        if let Some(entry) = self.entries.get(&(tenant_scope, skel_sha256)) {
            entry.mark_acked();
        }
    }

    /// Evict a base skeleton (e.g. after `409 missing-base`).
    pub fn evict(&self, tenant_scope: [u8; 8], skel_sha256: [u8; 32]) {
        self.entries.invalidate(&(tenant_scope, skel_sha256));
    }

    /// Select the best ACK'd base for `current_skel` using 2-stage fingerprint + exact LCP matching.
    pub fn select_best_base(
        &self,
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
            return None;
        }

        let cur_fp = PrefixFingerprint::compute(current_skel);
        let mut scored: Vec<(u32, usize, Arc<CompressedBase>)> = Vec::new();
        for (recency_idx, hash) in candidate_hashes.into_iter().enumerate() {
            if let Some(base) = self.entries.get(&(session.tenant_scope, hash))
                && base.is_acked()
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
}
