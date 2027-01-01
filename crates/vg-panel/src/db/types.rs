use serde::{Deserialize, Serialize};
use vg_proto::{BillingMode, NodeRole, NodeStatus, RuntimeNodeStats, RuntimePolicySnapshot};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub group_name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub unit_price_per_gib: Option<f64>,
    pub role: NodeRole,
    pub billing_mode: BillingMode,
    pub status: NodeStatus,
    pub synced_version: i64,
    pub last_heartbeat_ms: i64,
    pub runtime_stats: RuntimeNodeStats,
}

impl NodeRecord {
    pub fn effective_name(&self) -> &str {
        if self.display_name.trim().is_empty() {
            &self.name
        } else {
            self.display_name.trim()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateNodeMeta {
    pub display_name: String,
    pub group_name: String,
    pub tags: Vec<String>,
    pub note: String,
    pub unit_price_per_gib: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyVersionRecord {
    pub version: i64,
    pub summary: String,
    pub snapshot: RuntimePolicySnapshot,
    pub created_by: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverviewTotals {
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub blob_saved_bytes: u64,
    pub wire_up_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    pub client_out_bytes: u64,
    pub steady_raw_up_bytes: u64,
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
pub struct OverviewPoint {
    pub bucket_ts: i64,
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub wire_up_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    pub client_out_bytes: u64,
    pub nic_tx_bytes: u64,
    pub nic_rx_bytes: u64,
    pub origin_l3_out_est_bytes: u64,
    pub retry_409_count: u64,
    #[serde(default)]
    pub origin_retrans_segs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeEfficiencyRow {
    pub node_id: String,
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub group_name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub unit_price_per_gib: Option<f64>,
    pub billing_mode: BillingMode,
    pub status: NodeStatus,
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub wire_up_bytes: u64,
    pub blob_saved_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    pub client_out_bytes: u64,
    pub steady_raw_up_bytes: u64,
    pub steady_wire_up_bytes: u64,
    pub origin_l3_out_est_bytes: u64,
    pub nic_tx_bytes: u64,
    pub retry_409_count: u64,
    pub origin_retrans_segs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverviewResponse {
    pub range: String,
    #[serde(default)]
    pub active_group: Option<String>,
    #[serde(default)]
    pub active_node_id: Option<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    pub totals: OverviewTotals,
    #[serde(default)]
    pub prev_totals: OverviewTotals,
    pub series: Vec<OverviewPoint>,
    pub leaderboard: Vec<NodeEfficiencyRow>,
    pub online_nodes: usize,
    pub total_nodes: usize,
    #[serde(default)]
    pub recent_alerts_24h: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MaintenanceReport {
    pub compacted_hourly_rows: usize,
    pub deleted_fine_rows: usize,
    pub deleted_hourly_rows: usize,
    pub deleted_anomalies: usize,
    pub deleted_alert_events: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertChannelKind {
    Webhook,
    Telegram,
    Feishu,
    Dingtalk,
    Wecom,
    Bark,
}

impl AlertChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Telegram => "telegram",
            Self::Feishu => "feishu",
            Self::Dingtalk => "dingtalk",
            Self::Wecom => "wecom",
            Self::Bark => "bark",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "webhook" => Some(Self::Webhook),
            "telegram" => Some(Self::Telegram),
            "feishu" => Some(Self::Feishu),
            "dingtalk" => Some(Self::Dingtalk),
            "wecom" => Some(Self::Wecom),
            "bark" => Some(Self::Bark),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertChannel {
    pub id: String,
    pub name: String,
    pub kind: AlertChannelKind,
    pub enabled: bool,
    pub target_url: String,
    pub secret: String,
    pub chat_id: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Secret-masked channel view returned to WebUI clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertChannelPublic {
    pub id: String,
    pub name: String,
    pub kind: AlertChannelKind,
    pub enabled: bool,
    pub target_preview: String,
    pub has_secret: bool,
    pub chat_id: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl AlertChannel {
    pub fn to_public(&self) -> AlertChannelPublic {
        AlertChannelPublic {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            enabled: self.enabled,
            target_preview: mask_url_preview(&self.target_url),
            has_secret: !self.secret.trim().is_empty(),
            chat_id: self.chat_id.clone(),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }
}

pub fn mask_url_preview(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_query = trimmed.split('?').next().unwrap_or(trimmed);
    let has_query = trimmed.contains('?');
    let mut parts: Vec<&str> = without_query.split('/').collect();
    if parts.len() > 3
        && let Some(last) = parts.last_mut()
        && last.len() > 8
    {
        let tail: String = last
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let masked = format!("****{tail}");
        parts.pop();
        let base = parts.join("/");
        return if has_query {
            format!("{base}/{masked}?****")
        } else {
            format!("{base}/{masked}")
        };
    }
    if has_query {
        format!("{without_query}?****")
    } else {
        without_query.to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRuleConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default = "default_true")]
    pub node_offline_enabled: bool,
    #[serde(default = "default_offline_grace_secs")]
    pub node_offline_grace_secs: u64,
    #[serde(default = "default_true")]
    pub node_recovery_enabled: bool,
    #[serde(default = "default_true")]
    pub high_409_enabled: bool,
    #[serde(default = "default_high_409_threshold")]
    pub high_409_threshold: u64,
    #[serde(default = "default_true")]
    pub high_retrans_enabled: bool,
    #[serde(default = "default_high_retrans_threshold")]
    pub high_retrans_threshold: u64,
    #[serde(default = "default_true")]
    pub high_rss_enabled: bool,
    #[serde(default = "default_high_rss_mb")]
    pub high_rss_mb: u64,
    #[serde(default = "default_true")]
    pub upgrade_failure_enabled: bool,
    #[serde(default)]
    pub upgrade_success_enabled: bool,
}

fn default_true() -> bool {
    true
}
fn default_cooldown_secs() -> u64 {
    300
}
fn default_offline_grace_secs() -> u64 {
    30
}
fn default_high_409_threshold() -> u64 {
    10
}
fn default_high_retrans_threshold() -> u64 {
    25
}
fn default_high_rss_mb() -> u64 {
    420
}

impl Default for AlertRuleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cooldown_secs: default_cooldown_secs(),
            node_offline_enabled: true,
            node_offline_grace_secs: default_offline_grace_secs(),
            node_recovery_enabled: true,
            high_409_enabled: true,
            high_409_threshold: default_high_409_threshold(),
            high_retrans_enabled: true,
            high_retrans_threshold: default_high_retrans_threshold(),
            high_rss_enabled: true,
            high_rss_mb: default_high_rss_mb(),
            upgrade_failure_enabled: true,
            upgrade_success_enabled: false,
        }
    }
}

impl AlertRuleConfig {
    pub fn sanitize(mut self) -> Self {
        self.cooldown_secs = self.cooldown_secs.clamp(30, 86_400);
        self.node_offline_grace_secs = self.node_offline_grace_secs.clamp(5, 600);
        self.high_409_threshold = self.high_409_threshold.clamp(1, 100_000);
        self.high_retrans_threshold = self.high_retrans_threshold.clamp(1, 100_000);
        self.high_rss_mb = self.high_rss_mb.clamp(64, 65_536);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertEventRecord {
    pub id: String,
    pub rule_key: String,
    pub severity: String,
    pub state: String,
    pub node_id: String,
    pub node_name: String,
    pub group_name: String,
    pub title: String,
    pub message: String,
    pub delivered_channels: u32,
    pub failed_channels: u32,
    pub last_error: String,
    pub ts_ms: i64,
}
