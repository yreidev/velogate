use serde::{Deserialize, Serialize};
use vg_proto::{BillingMode, NodeRole, NodeStatus, RuntimeNodeStats, RuntimePolicySnapshot};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRecord {
    pub id: String,
    pub name: String,
    pub role: NodeRole,
    pub billing_mode: BillingMode,
    pub status: NodeStatus,
    pub synced_version: i64,
    pub last_heartbeat_ms: i64,
    pub runtime_stats: RuntimeNodeStats,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeEfficiencyRow {
    pub node_id: String,
    pub name: String,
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
    pub totals: OverviewTotals,
    pub series: Vec<OverviewPoint>,
    pub leaderboard: Vec<NodeEfficiencyRow>,
    pub online_nodes: usize,
    pub total_nodes: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MaintenanceReport {
    pub compacted_hourly_rows: usize,
    pub deleted_fine_rows: usize,
    pub deleted_hourly_rows: usize,
    pub deleted_anomalies: usize,
}
