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
}
