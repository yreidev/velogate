use serde::{Deserialize, Serialize};

use crate::config::{BillingMode, EdgeLimitsConfig, OriginEndpointConfig, ReturnPolicyConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    Edge,
    Origin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    #[default]
    Online,
    Bypass,
    Draining,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideMode {
    #[default]
    Auto,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyOverrideRule {
    /// 64-char hex SHA-256 of the raw API key (never persisted in plaintext).
    pub key_hash: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub force_return_encoding: OverrideMode,
    #[serde(default)]
    pub force_delta: OverrideMode,
    #[serde(default)]
    pub note: String,
}

/// Versioned hot-reloadable policy snapshot pushed from Panel -> Edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimePolicySnapshot {
    pub version: i64,
    #[serde(default)]
    pub summary: String,
    pub min_compress_bytes: usize,
    pub max_window_log: u32,
    pub compress_concurrency: usize,
    pub compress_queue_timeout_ms: u64,
    pub gzip_level: u32,
    pub gzip_ua_whitelist: Vec<String>,
    #[serde(default)]
    pub key_overrides: Vec<KeyOverrideRule>,
    #[serde(default)]
    pub bypass_all: bool,
    #[serde(default)]
    pub draining: bool,
    /// M3 hot-configurable FastCDC, SSE micro-batching, static response dict, br/zstd whitelists & origin pool.
    #[serde(default = "default_true_pol")]
    pub fastcdc_enabled: bool,
    #[serde(default)]
    pub br_ua_whitelist: Vec<String>,
    #[serde(default)]
    pub zstd_ua_whitelist: Vec<String>,
    #[serde(default)]
    pub sse_batch_max_delay_ms: u32,
    #[serde(default = "default_sse_batch_bytes_pol")]
    pub sse_batch_max_bytes: usize,
    #[serde(default = "default_sse_keepalive_secs_pol")]
    pub sse_keepalive_min_interval_secs: u64,
    #[serde(default = "default_true_pol")]
    pub resp_dict_enabled: bool,
    #[serde(default)]
    pub origins: Vec<OriginEndpointConfig>,
}

fn default_true_pol() -> bool {
    true
}
fn default_sse_batch_bytes_pol() -> usize {
    1536
}
fn default_sse_keepalive_secs_pol() -> u64 {
    15
}

impl Default for RuntimePolicySnapshot {
    fn default() -> Self {
        let limits = EdgeLimitsConfig::default();
        let ret = ReturnPolicyConfig::default();
        Self {
            version: 1,
            summary: "Default M3 baseline policy".into(),
            min_compress_bytes: limits.min_compress_bytes,
            max_window_log: limits.max_window_log,
            compress_concurrency: limits.compress_concurrency,
            compress_queue_timeout_ms: limits.compress_queue_timeout_ms,
            gzip_level: ret.gzip_level,
            gzip_ua_whitelist: ret.gzip_ua_whitelist,
            key_overrides: Vec::new(),
            bypass_all: false,
            draining: false,
            fastcdc_enabled: limits.fastcdc_enabled,
            br_ua_whitelist: ret.br_ua_whitelist,
            zstd_ua_whitelist: ret.zstd_ua_whitelist,
            sse_batch_max_delay_ms: ret.sse_batch_max_delay_ms,
            sse_batch_max_bytes: ret.sse_batch_max_bytes,
            sse_keepalive_min_interval_secs: ret.sse_keepalive_min_interval_secs,
            resp_dict_enabled: ret.resp_dict_id.is_some(),
            origins: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuntimeNodeStats {
    pub rss_bytes: u64,
    pub base_cache_bytes: u64,
    pub base_cache_max_bytes: u64,
    pub base_cache_entries: u64,
    pub blob_index_entries: u64,
    pub blob_index_max_entries: u64,
    pub inflight_bytes: u64,
    pub protocol_compatible: bool,
    pub queue_bypasses: u64,
    pub rtt_ms: f64,
    /// Running VeloGate semantic version (e.g. `"0.3.0"`).
    #[serde(default)]
    pub version: String,
    /// Normalized CPU architecture (`"amd64"` / `"arm64"`).
    #[serde(default)]
    pub arch: String,
    /// Build C library (`"gnu"` / `"musl"`).
    #[serde(default)]
    pub libc: String,
    /// Active local listener port (e.g. `18080` / `18081` for Edge A/B slot, `9443` for Origin).
    #[serde(default)]
    pub listen_port: u16,
    /// Process uptime in seconds.
    #[serde(default)]
    pub uptime_secs: u64,
    /// Whether the minimal-privilege host updater helper (`velogate-updater`) is installed & armed.
    #[serde(default)]
    pub updater_ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradePhase {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Staging,
    Switching,
    Completed,
    RolledBack,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpgradeStatusPayload {
    pub job_id: String,
    pub target_version: String,
    pub phase: UpgradePhase,
    #[serde(default)]
    pub message: String,
    pub ts_ms: i64,
}

fn default_transport_label() -> String {
    "tcp".into()
}

/// Per-request or shared-connection Linux `TCP_INFO` / `quinn::Connection::stats()` card.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TcpConnCard {
    /// Transport protocol label: `"tcp"` (HTTP/1.1 or H2 `TCP_INFO`) or `"quic"` (`quinn::ConnectionStats`).
    #[serde(default = "default_transport_label")]
    pub transport: String,
    /// `"per_request"` for serial connections or `"conn_shared"` for multiplexed streams.
    pub scope: String,
    pub connection_reused: bool,
    pub tcp_out_bytes: u64,
    pub tcp_in_bytes: u64,
    pub segs_out: u64,
    pub segs_in: u64,
    pub data_segs_out: u64,
    pub pure_ack_est: u64,
    pub retrans_segs: u64,
    pub l3_out_est: u64,
    pub origin_link_up_bytes: u64,
    pub rtt_us: u32,
}

/// 6-stage millisecond timing waterfall for Live Inspector.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SixStageTimings {
    pub read_body_ms: f64,
    pub blob_scan_ms: f64,
    pub compress_ms: f64,
    pub origin_ttfb_ms: f64,
    pub return_stream_ms: f64,
    pub total_ms: f64,
}

/// Sanitized per-request diagnostic record (strictly zero prompt/body/raw-key content).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveTraceSample {
    pub req_id: String,
    pub node_id: String,
    pub ts_ms: i64,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub mode: String,
    pub return_encoding: String,
    pub raw_up_bytes: u64,
    pub blob_saved_bytes: u64,
    pub wire_up_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    /// Actual wire bytes delivered from Edge to downstream client (leg 4 of bidirectional billing).
    #[serde(default)]
    pub client_out_bytes: u64,
    pub retry_409: bool,
    pub retry_reason: Option<String>,
    pub key_fp: String,
    pub ua: String,
    pub conn_card: TcpConnCard,
    pub timings: SixStageTimings,
}

/// Pre-aggregated 60s billing & compression rollup (compressed with Zstd over WSS).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetricRollupPayload {
    pub node_id: String,
    pub bucket_ts: i64,
    pub bucket_sec: i64,
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub blob_saved_bytes: u64,
    pub wire_up_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    #[serde(default)]
    pub client_out_bytes: u64,
    #[serde(default)]
    pub steady_raw_up_bytes: u64,
    #[serde(default)]
    pub steady_wire_up_bytes: u64,
    pub nic_tx_bytes: u64,
    pub nic_rx_bytes: u64,
    pub origin_l3_out_est_bytes: u64,
    pub origin_retrans_segs: u64,
    pub retry_409_count: u64,
    pub delta_hits: u64,
    pub blob_hits: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyEventPayload {
    pub req_id: String,
    pub node_id: String,
    pub ts_ms: i64,
    pub event_type: String,
    pub path: String,
    pub key_fp: String,
    pub detail: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterNodeRequest {
    pub bootstrap_token: String,
    pub name: String,
    pub role: NodeRole,
    pub billing_mode: BillingMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterNodeResponse {
    pub node_id: String,
    pub node_token: String,
    pub policy: RuntimePolicySnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeToPanelMsg {
    Hello {
        node_id: String,
        name: String,
        role: NodeRole,
        billing_mode: BillingMode,
        status: NodeStatus,
        synced_version: i64,
        stats: RuntimeNodeStats,
    },
    Heartbeat {
        node_id: String,
        status: NodeStatus,
        synced_version: i64,
        stats: RuntimeNodeStats,
    },
    Rollup {
        rollup: MetricRollupPayload,
    },
    Anomaly {
        event: AnomalyEventPayload,
    },
    LiveTrace {
        sample: Box<LiveTraceSample>,
    },
    LiveBackfill {
        samples: Vec<LiveTraceSample>,
    },
    UpgradeProgress {
        status: UpgradeStatusPayload,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PanelToNodeMsg {
    ConfigSnapshot {
        snapshot: RuntimePolicySnapshot,
    },
    NodeAction {
        action: String,
    },
    SubscribeLive {
        enabled: bool,
        #[serde(default)]
        backfill: usize,
    },
    TriggerUpgrade {
        job_id: String,
        target_version: String,
    },
    TriggerRollback {
        job_id: String,
    },
}

/// Strictly validate a release tag (`vMAJOR.MINOR.PATCH` with optional prerelease suffix).
/// Blocks path traversal, query injection, and shell metacharacters.
pub fn is_valid_release_version(v: &str) -> bool {
    let s = v.trim();
    if s.len() < 6 || s.len() > 32 || !s.starts_with('v') {
        return false;
    }
    let body = &s[1..];
    let (core, pre) = match body.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (body, None),
    };
    let mut parts = core.split('.');
    let (Some(maj), Some(min), Some(pat), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let valid_num =
        |p: &str| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit());
    if !valid_num(maj) || !valid_num(min) || !valid_num(pat) {
        return false;
    }
    if let Some(p) = pre
        && (p.is_empty()
            || !p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
    {
        return false;
    }
    true
}

/// Strictly validate a repository slug (`owner/repo`).
pub fn is_valid_release_repo(repo: &str) -> bool {
    let s = repo.trim();
    if s.len() < 3 || s.len() > 100 || s.contains("..") {
        return false;
    }
    let Some((owner, name)) = s.split_once('/') else {
        return false;
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return false;
    }
    let ok_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    owner.bytes().all(ok_char) && name.bytes().all(ok_char)
}

/// Strictly allow only supported release providers (`"github"` or `"cnb"`).
pub fn is_valid_release_source(source: &str) -> bool {
    matches!(source.trim(), "github" | "cnb")
}

/// Compare two semantic versions (`"0.2.4"` vs `"v0.3.0"`).
pub fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    fn parse_triplet(s: &str) -> (u32, u32, u32, bool) {
        let trimmed = s.trim().trim_start_matches('v');
        let (core, is_pre) = match trimmed.split_once('-') {
            Some((c, _)) => (c, true),
            None => (trimmed, false),
        };
        let mut it = core.split('.');
        let maj = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let min = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let pat = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        (maj, min, pat, is_pre)
    }
    let (a1, a2, a3, a_pre) = parse_triplet(a);
    let (b1, b2, b3, b_pre) = parse_triplet(b);
    (a1, a2, a3, !a_pre).cmp(&(b1, b2, b3, !b_pre))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn release_version_and_repo_validators_block_injection() {
        assert!(is_valid_release_version("v0.3.0"));
        assert!(is_valid_release_version("v1.12.3-rc.1"));
        assert!(!is_valid_release_version("0.3.0"));
        assert!(!is_valid_release_version("v0.3.0;rm -rf /"));
        assert!(!is_valid_release_version("v0.3.0/../../etc"));
        assert!(!is_valid_release_version("v0.3"));

        assert!(is_valid_release_repo("yreidev/velogate"));
        assert!(is_valid_release_repo("June-Ink/velogate"));
        assert!(!is_valid_release_repo("yreidev/../evil"));
        assert!(!is_valid_release_repo("https://evil.com/x"));
        assert!(!is_valid_release_repo("a/b/c"));

        assert!(is_valid_release_source("github"));
        assert!(is_valid_release_source("cnb"));
        assert!(!is_valid_release_source("http"));

        assert_eq!(compare_semver("0.2.4", "v0.3.0"), Ordering::Less);
        assert_eq!(compare_semver("v0.3.0", "0.3.0"), Ordering::Equal);
        assert_eq!(compare_semver("v0.3.0-rc.1", "v0.3.0"), Ordering::Less);
        assert_eq!(compare_semver("v0.10.0", "v0.3.9"), Ordering::Greater);
    }
}
