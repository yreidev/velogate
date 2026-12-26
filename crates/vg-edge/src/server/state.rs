use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use arc_swap::ArcSwap;
use http::HeaderMap;
use tracing::warn;
use vg_cache::{EdgeBaseCache, EdgeBlobIndex, EdgeChunkIndex};
use vg_codec::{InflightBudget, ZstdPool};
use vg_proto::config::ReturnPolicyConfig;
use vg_proto::{
    EdgeConfig, NodeStatus, OverrideMode, RESP_DICT_SSE_V1, RuntimeNodeStats,
    RuntimePolicySnapshot, compute_sha256, decode_sha256_hex,
};
use vg_sse::ReturnPolicyEngine;

use crate::caps::CapabilityTracker;
use crate::control_client::load_cached_policy;
use crate::origin_pool::OriginPool;
use crate::telemetry::{EdgeTelemetry, read_self_rss_bytes};

#[derive(Debug, Default)]
pub struct EdgeMetrics {
    pub requests_total: AtomicU64,
    pub passthrough_total: AtomicU64,
    pub compressed_total: AtomicU64,
    pub delta_hits: AtomicU64,
    pub cdc_hits: AtomicU64,
    pub blob_strip_hits: AtomicU64,
    pub retry_409_total: AtomicU64,
    pub fallback_415_total: AtomicU64,
    pub queue_bypass_total: AtomicU64,
    pub origin_failover_total: AtomicU64,
    pub raw_up_bytes: AtomicU64,
    pub wire_up_bytes: AtomicU64,
    pub active_inflight: AtomicU64,
}

/// Hot-swappable runtime policy (atomic swap via `ArcSwap` on Panel push).
pub struct ActivePolicy {
    pub version: i64,
    pub min_compress_bytes: usize,
    pub fastcdc_enabled: bool,
    pub return_policy: ReturnPolicyEngine,
    pub force_delta_off_hashes: HashSet<[u8; 32]>,
    pub bypass_all: bool,
    pub draining: bool,
}

impl ActivePolicy {
    fn from_edge_config(cfg: &EdgeConfig) -> anyhow::Result<Self> {
        let return_policy = ReturnPolicyEngine::from_config(&cfg.return_policy)?;
        Ok(Self {
            version: 0,
            min_compress_bytes: cfg.limits.min_compress_bytes,
            fastcdc_enabled: cfg.limits.fastcdc_enabled,
            return_policy,
            force_delta_off_hashes: HashSet::new(),
            bypass_all: false,
            draining: false,
        })
    }

    fn from_snapshot(snap: &RuntimePolicySnapshot, base_cfg: &EdgeConfig) -> anyhow::Result<Self> {
        let mut kill_keys = base_cfg.return_policy.kill_switch_keys.clone();
        let mut force_delta_off_hashes = HashSet::new();

        for ov in &snap.key_overrides {
            if ov.force_return_encoding == OverrideMode::Off {
                kill_keys.push(format!("sha256:{}", ov.key_hash));
            }
            if ov.force_delta == OverrideMode::Off
                && let Ok(h) = decode_sha256_hex(&ov.key_hash)
            {
                force_delta_off_hashes.insert(h);
            }
        }

        let ret_cfg = ReturnPolicyConfig {
            gzip_ua_whitelist: snap.gzip_ua_whitelist.clone(),
            br_ua_whitelist: snap.br_ua_whitelist.clone(),
            zstd_ua_whitelist: snap.zstd_ua_whitelist.clone(),
            kill_switch_keys: kill_keys,
            gzip_level: snap.gzip_level,
            br_level: base_cfg.return_policy.br_level,
            sse_batch_max_delay_ms: snap.sse_batch_max_delay_ms,
            sse_batch_max_bytes: snap.sse_batch_max_bytes,
            sse_keepalive_min_interval_secs: snap.sse_keepalive_min_interval_secs,
            resp_dict_id: if snap.resp_dict_enabled {
                Some(RESP_DICT_SSE_V1.to_string())
            } else {
                None
            },
        };
        let return_policy = ReturnPolicyEngine::from_config(&ret_cfg)?;

        Ok(Self {
            version: snap.version,
            min_compress_bytes: snap.min_compress_bytes,
            fastcdc_enabled: snap.fastcdc_enabled,
            return_policy,
            force_delta_off_hashes,
            bypass_all: snap.bypass_all,
            draining: snap.draining,
        })
    }

    pub(super) fn is_delta_disabled(&self, headers: &HeaderMap) -> bool {
        if self.force_delta_off_hashes.is_empty() {
            return false;
        }
        for header_name in [
            http::header::AUTHORIZATION.as_str(),
            "x-api-key",
            "x-goog-api-key",
        ] {
            if let Some(val) = headers.get(header_name)
                && let Ok(s) = val.to_str()
            {
                let trimmed = s.trim();
                let bare = trimmed
                    .strip_prefix("Bearer ")
                    .or_else(|| trimmed.strip_prefix("bearer "))
                    .unwrap_or(trimmed)
                    .trim();
                if self
                    .force_delta_off_hashes
                    .contains(&compute_sha256(bare.as_bytes()))
                    || self
                        .force_delta_off_hashes
                        .contains(&compute_sha256(trimmed.as_bytes()))
                {
                    return true;
                }
            }
        }
        false
    }
}

pub struct EdgeState {
    pub config: EdgeConfig,
    pub pool: ArcSwap<OriginPool>,
    pub base_cache: Arc<EdgeBaseCache>,
    pub blob_index: Arc<EdgeBlobIndex>,
    pub chunk_index: Arc<EdgeChunkIndex>,
    pub zstd_pool: Arc<ZstdPool>,
    pub inflight_budget: Arc<InflightBudget>,
    pub active_policy: ArcSwap<ActivePolicy>,
    pub local_bypass_override: AtomicBool,
    pub local_draining_override: AtomicBool,
    /// Primary Origin capability tracker (kept for backward compatibility with M1/M2 inspection).
    pub caps: Arc<CapabilityTracker>,
    pub metrics: Arc<EdgeMetrics>,
    pub telemetry: Arc<EdgeTelemetry>,
}

impl EdgeState {
    pub fn new(config: EdgeConfig) -> anyhow::Result<Arc<Self>> {
        let base_cache = EdgeBaseCache::new(
            config.limits.base_cache_mb.max(1) * 1024 * 1024,
            config.limits.max_bases_per_session,
        );
        let blob_index = EdgeBlobIndex::new(config.limits.blob_index_entries);
        let chunk_index = EdgeChunkIndex::new(config.limits.chunk_index_entries);
        let zstd_pool = ZstdPool::new(
            config.limits.compress_concurrency.max(1),
            1,
            config.limits.max_window_log,
            config.limits.compress_queue_timeout_ms,
        );
        let inflight_budget =
            InflightBudget::new(config.limits.max_inflight_body_mb.max(1) * 1024 * 1024);

        let initial_policy = load_cached_policy(&config.node.state_dir)
            .and_then(|snap| ActivePolicy::from_snapshot(&snap, &config).ok())
            .unwrap_or(ActivePolicy::from_edge_config(&config)?);

        let pool = OriginPool::from_config(
            &config,
            Arc::clone(&base_cache),
            Arc::clone(&blob_index),
            Arc::clone(&chunk_index),
        )?;
        let caps = Arc::clone(&pool.primary().caps);
        let telemetry = EdgeTelemetry::new(config.node.name.clone(), config.node.wan_iface.clone());

        Ok(Arc::new(Self {
            config,
            pool: ArcSwap::from_pointee(pool),
            base_cache,
            blob_index,
            chunk_index,
            zstd_pool,
            inflight_budget,
            active_policy: ArcSwap::from_pointee(initial_policy),
            local_bypass_override: AtomicBool::new(false),
            local_draining_override: AtomicBool::new(false),
            caps,
            metrics: Arc::new(EdgeMetrics::default()),
            telemetry,
        }))
    }

    pub fn apply_runtime_policy(&self, snap: RuntimePolicySnapshot) {
        if !snap.origins.is_empty() {
            match OriginPool::from_endpoints(
                &snap.origins,
                &self.config.node.name,
                &self.config.origin.shared_secret,
                self.config.origin.fail_threshold,
                self.config.origin.cooldown_secs,
                Arc::clone(&self.base_cache),
                Arc::clone(&self.blob_index),
                Arc::clone(&self.chunk_index),
            ) {
                Ok(new_pool) => {
                    let new_pool = Arc::new(new_pool);
                    let probe_pool = Arc::clone(&new_pool);
                    self.pool.store(new_pool);
                    tokio::spawn(async move {
                        probe_pool.probe_all().await;
                    });
                }
                Err(e) => {
                    warn!(error = %e, "Failed to rebuild multi-origin pool from hot snapshot");
                }
            }
        }

        match ActivePolicy::from_snapshot(&snap, &self.config) {
            Ok(active) => {
                self.active_policy.store(Arc::new(active));
            }
            Err(e) => {
                warn!(error = %e, "Failed to compile pushed RuntimePolicySnapshot");
            }
        }
    }

    pub fn apply_node_action(&self, action: &str) {
        match action {
            "bypass" => {
                self.local_bypass_override.store(true, Ordering::Release);
            }
            "drain" => {
                self.local_draining_override.store(true, Ordering::Release);
            }
            "resume" => {
                self.local_bypass_override.store(false, Ordering::Release);
                self.local_draining_override.store(false, Ordering::Release);
            }
            _ => {}
        }
    }

    pub fn current_policy_version(&self) -> i64 {
        self.active_policy.load().version
    }

    pub fn current_node_status(&self) -> NodeStatus {
        let pol = self.active_policy.load();
        if self.local_draining_override.load(Ordering::Acquire) || pol.draining {
            NodeStatus::Draining
        } else if self.local_bypass_override.load(Ordering::Acquire) || pol.bypass_all {
            NodeStatus::Bypass
        } else {
            NodeStatus::Online
        }
    }

    pub fn runtime_stats(&self) -> RuntimeNodeStats {
        let pool = self.pool.load();
        RuntimeNodeStats {
            rss_bytes: read_self_rss_bytes(),
            base_cache_bytes: self.base_cache.weighted_size(),
            base_cache_max_bytes: (self.config.limits.base_cache_mb.max(1) * 1024 * 1024) as u64,
            base_cache_entries: self.base_cache.entry_count(),
            blob_index_entries: self.blob_index.entry_count(),
            blob_index_max_entries: self.config.limits.blob_index_entries,
            inflight_bytes: self.inflight_budget.used_bytes() as u64,
            protocol_compatible: pool.any_compatible(),
            queue_bypasses: self.metrics.queue_bypass_total.load(Ordering::Relaxed),
            rtt_ms: self.telemetry.last_rtt_ms(),
        }
    }
}
