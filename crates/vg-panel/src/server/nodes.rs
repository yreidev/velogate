use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::{ConnectInfo, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use ulid::Ulid;
use vg_proto::{
    BillingMode, NodeStatus, RegisterNodeRequest, UpgradePhase, UpgradeStatusPayload,
    is_valid_release_version,
};

use crate::db::{NodeRecord, UpdateNodeMeta, now_ms};
use crate::upgrade::{
    consume_host_upgrade_result, current_arch, current_libc, execute_host_rollback,
    execute_host_upgrade, fetch_latest_release, is_host_updater_ready,
};

use super::PanelState;
use super::auth::{client_ip_key, rate_limited_response};

pub(super) async fn api_node_register(
    State(state): State<Arc<PanelState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<RegisterNodeRequest>,
) -> Response {
    let peer_addr = peer.map(|Extension(ConnectInfo(addr))| addr);
    let ip_key = format!("reg:{}", client_ip_key(&headers, peer_addr));
    if let Err(retry_after) = state.auth_limiter.check_allowed(&ip_key) {
        return rate_limited_response(retry_after);
    }
    match state.db.register_node_with_bootstrap(&req) {
        Ok(res) => {
            state.auth_limiter.reset(&ip_key);
            Json(res).into_response()
        }
        Err(e) => {
            state.auth_limiter.record_failure(&ip_key);
            (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

pub(super) async fn api_overview(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let range = q.get("range").map(String::as_str).unwrap_or("24h");
    let group = q.get("group").map(String::as_str);
    let node_id = q.get("node_id").map(String::as_str);
    match state.db.query_overview_filtered(range, group, node_id) {
        Ok(mut res) => {
            reconcile_overview_online_state(&state, &mut res);
            Json(res).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

fn reconcile_overview_online_state(state: &PanelState, ov: &mut crate::db::OverviewResponse) {
    let mut online = 0usize;
    for row in &mut ov.leaderboard {
        if !state.hub.is_connected(&row.node_id) {
            row.status = NodeStatus::Offline;
        } else if row.status != NodeStatus::Offline {
            online += 1;
        }
    }
    ov.online_nodes = online;
}

#[derive(Serialize)]
struct NodeWithUpgrade {
    #[serde(flatten)]
    node: NodeRecord,
    upgrade_status: Option<UpgradeStatusPayload>,
}

pub(super) async fn api_nodes_list(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.list_nodes() {
        Ok(list) => {
            let enriched: Vec<NodeWithUpgrade> = list
                .into_iter()
                .map(|mut n| {
                    if !state.hub.is_connected(&n.id) {
                        n.status = NodeStatus::Offline;
                    }
                    let upgrade_status = state.hub.get_upgrade_status(&n.id);
                    NodeWithUpgrade {
                        node: n,
                        upgrade_status,
                    }
                })
                .collect();
            Json(serde_json::json!({ "nodes": enriched })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct CreateBootstrapReq {
    name: String,
    #[serde(default)]
    billing_mode: BillingMode,
    #[serde(default = "default_wan_iface")]
    wan_iface: String,
    #[serde(default = "default_port")]
    port: u16,
}

fn default_wan_iface() -> String {
    "eth0".into()
}
fn default_port() -> u16 {
    18080
}

#[derive(Serialize)]
struct OnboardingBundle {
    bootstrap_token: String,
    edge_toml: String,
    systemd_unit: String,
    nginx_snippet: String,
    start_cmd: String,
}

pub(super) async fn api_create_bootstrap(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<CreateBootstrapReq>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let token = match state
        .db
        .create_bootstrap_token(&req.name, req.billing_mode, 3600)
    {
        Ok(t) => t,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let hub_url = state
        .config
        .public_hub_url
        .clone()
        .unwrap_or_else(|| format!("http://{}", state.config.listen_addr));
    let origin_url = state
        .config
        .public_origin_url
        .clone()
        .unwrap_or_else(|| "https://origin.example.com:9443".into());
    let shared_secret = state
        .config
        .origin_shared_secret
        .clone()
        .unwrap_or_else(|| "REPLACE_WITH_ORIGIN_SHARED_SECRET".into());
    let bm_str = match req.billing_mode {
        BillingMode::OutOnly => "out_only",
        BillingMode::Bidirectional => "bidirectional",
    };

    let edge_toml = format!(
        r#"[node]
name = "{name}"
billing_mode = "{bm_str}"
wan_iface = "{iface}"
state_dir = "/var/lib/velogate"

[listen]
addr = "127.0.0.1:{port}"

[origin]
url = "{origin_url}"
shared_secret = "{shared_secret}"

[hub]
url = "{hub_url}"
bootstrap_token = "{token}"
rollup_interval_secs = 60

[limits]
base_cache_mb = 192
blob_index_entries = 500000
max_inflight_body_mb = 128
max_window_log = 22
compress_concurrency = 2
"#,
        name = req.name,
        iface = req.wan_iface,
        port = req.port,
    );

    let systemd_unit = format!(
        r#"[Unit]
Description=VeloGate Edge ({name})
After=network-online.target

[Service]
ExecStart=/usr/local/bin/velogate edge --config /etc/velogate/edge-{port}.toml
Restart=on-failure
LimitNOFILE=65535
MemoryMax=512M
CPUQuota=60%

[Install]
WantedBy=multi-user.target
"#,
        name = req.name,
        port = req.port,
    );

    let nginx_snippet = format!(
        r#"upstream velogate_edge {{
    server 127.0.0.1:{port};
    keepalive 128;
}}

location ~ ^/(v1|v1beta)(/|$) {{
    proxy_pass http://velogate_edge;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_buffering off;
    proxy_cache off;
    proxy_next_upstream off;
    gzip off;
    proxy_request_buffering on;
    client_body_buffer_size 8m;
    client_max_body_size 100m;
    proxy_read_timeout 900s;
    proxy_send_timeout 900s;
}}
"#,
        port = req.port,
    );

    let start_cmd = format!(
        "velogate edge --config /etc/velogate/edge-{}.toml",
        req.port
    );
    Json(OnboardingBundle {
        bootstrap_token: token,
        edge_toml,
        systemd_unit,
        nginx_snippet,
        start_cmd,
    })
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct NodeActionReq {
    action: String,
}

pub(super) async fn api_node_action(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<NodeActionReq>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let delivered = state.hub.send_node_action(&id, &req.action);
    let new_status = match req.action.as_str() {
        "bypass" => Some(NodeStatus::Bypass),
        "drain" => Some(NodeStatus::Draining),
        "resume" => Some(NodeStatus::Online),
        _ => None,
    };
    if let Some(st) = new_status
        && delivered
    {
        let _ = state.db.set_node_status(&id, st);
    }
    Json(serde_json::json!({ "ok": delivered, "action": req.action })).into_response()
}

pub(super) async fn api_update_node_meta(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(meta): Json<UpdateNodeMeta>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.update_node_meta(&id, &meta) {
        Ok(Some(mut node)) => {
            if !state.hub.is_connected(&node.id) {
                node.status = NodeStatus::Offline;
            }
            let upgrade_status = state.hub.get_upgrade_status(&node.id);
            Json(serde_json::json!({
                "node": NodeWithUpgrade { node, upgrade_status }
            }))
            .into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "node not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_delete_node(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    if state.hub.is_connected(&id) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "无法删除仍在线的节点，请先停止该节点服务待其离线后再删除"
            })),
        )
            .into_response();
    }
    match state.db.delete_node(&id) {
        Ok(true) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "node not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct TriggerUpgradeReq {
    target_version: String,
}

pub(super) async fn api_releases_latest(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    if let Some(res) = consume_host_upgrade_result(&state.data_dir) {
        state
            .alerts
            .on_upgrade_status(None, "源站与控制台 (Origin/Panel)", &res);
        *state.host_upgrade_status.write() = Some(res);
    }

    let force = q
        .get("force")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let now = now_ms();
    let cached = state.release_cache.read().clone();
    let cache_fresh = cached
        .as_ref()
        .is_some_and(|c| now.saturating_sub(c.checked_at_ms) < 10 * 60 * 1000);

    let (latest, check_error) = if !force && cache_fresh {
        (cached, None)
    } else {
        match fetch_latest_release(&state.config.release_source, &state.config.release_repo).await {
            Ok(info) => {
                *state.release_cache.write() = Some(info.clone());
                (Some(info), None)
            }
            Err(e) => (cached, Some(e.to_string())),
        }
    };

    Json(serde_json::json!({
        "panel_version": env!("CARGO_PKG_VERSION"),
        "panel_arch": current_arch(),
        "panel_libc": current_libc(),
        "panel_updater_ready": is_host_updater_ready(),
        "panel_upgrade_status": state.host_upgrade_status.read().clone(),
        "release_source": state.config.release_source,
        "release_repo": state.config.release_repo,
        "latest": latest,
        "check_error": check_error,
    }))
    .into_response()
}

pub(super) async fn api_node_upgrade(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<TriggerUpgradeReq>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let version = req.target_version.trim().to_string();
    if !is_valid_release_version(&version) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid target_version; expected vX.Y.Z" })),
        )
            .into_response();
    }
    let job_id = Ulid::generate().to_string();
    if !state
        .hub
        .send_node_upgrade(&id, job_id.clone(), version.clone())
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "node is offline or unreachable" })),
        )
            .into_response();
    }
    let status = UpgradeStatusPayload {
        job_id: job_id.clone(),
        target_version: version,
        phase: UpgradePhase::Downloading,
        message: "已下发远程升级指令，等待节点开始下载…".into(),
        ts_ms: now_ms(),
    };
    state.hub.set_upgrade_status(&id, status.clone());
    Json(serde_json::json!({ "ok": true, "job_id": job_id, "status": status })).into_response()
}

pub(super) async fn api_node_rollback(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let job_id = Ulid::generate().to_string();
    if !state.hub.send_node_rollback(&id, job_id.clone()) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "node is offline or unreachable" })),
        )
            .into_response();
    }
    let status = UpgradeStatusPayload {
        job_id: job_id.clone(),
        target_version: "prev".into(),
        phase: UpgradePhase::Switching,
        message: "已下发回滚指令，正在切回上一版本…".into(),
        ts_ms: now_ms(),
    };
    state.hub.set_upgrade_status(&id, status.clone());
    Json(serde_json::json!({ "ok": true, "job_id": job_id, "status": status })).into_response()
}

struct HostUpgradeGuard(Arc<std::sync::atomic::AtomicBool>);
impl Drop for HostUpgradeGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) async fn api_system_upgrade(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<TriggerUpgradeReq>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let version = req.target_version.trim().to_string();
    if !is_valid_release_version(&version) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid target_version; expected vX.Y.Z" })),
        )
            .into_response();
    }
    if !is_host_updater_ready() {
        return (
            StatusCode::PRECONDITION_FAILED,
            Json(serde_json::json!({ "error": "velogate-updater is not installed on this Origin/Panel host" })),
        )
            .into_response();
    }
    if state
        .host_upgrade_in_progress
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "an Origin/Panel upgrade is already in progress" })),
        )
            .into_response();
    }

    let job_id = Ulid::generate().to_string();
    let data_dir = state.data_dir.clone();
    let source = state.config.release_source.clone();
    let repo = state.config.release_repo.clone();
    let slot = Arc::clone(&state.host_upgrade_status);
    let flag = Arc::clone(&state.host_upgrade_in_progress);
    let job_for_task = job_id.clone();
    let ver_for_task = version.clone();
    tokio::spawn(async move {
        let _guard = HostUpgradeGuard(flag);
        execute_host_upgrade(data_dir, source, repo, job_for_task, ver_for_task, slot).await;
    });

    Json(serde_json::json!({
        "ok": true,
        "job_id": job_id,
        "target_version": version,
    }))
    .into_response()
}

pub(super) async fn api_system_rollback(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let job_id = Ulid::generate().to_string();
    match execute_host_rollback(&state.data_dir, &job_id, &state.host_upgrade_status) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "job_id": job_id })).into_response(),
        Err(e) => (
            StatusCode::PRECONDITION_FAILED,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_anomalies(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let node_id = q
        .get("node_id")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(100);
    match state.db.list_anomalies(node_id, limit) {
        Ok(events) => Json(serde_json::json!({ "events": events })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_prometheus_metrics(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = state.require_metrics_auth(&headers) {
        return r;
    }
    match state.db.query_overview("24h") {
        Ok(mut ov) => {
            reconcile_overview_online_state(&state, &mut ov);
            let t = ov.totals;
            let mut body = format!(
                "# HELP velogate_panel_nodes_total Total registered VeloGate nodes.\n\
                 # TYPE velogate_panel_nodes_total gauge\n\
                 velogate_panel_nodes_total {}\n\
                 # HELP velogate_panel_nodes_online Currently online VeloGate nodes.\n\
                 # TYPE velogate_panel_nodes_online gauge\n\
                 velogate_panel_nodes_online {}\n\
                 # HELP velogate_panel_alerts_24h Firing alert events over the trailing 24h window.\n\
                 # TYPE velogate_panel_alerts_24h gauge\n\
                 velogate_panel_alerts_24h {}\n\
                 # HELP velogate_panel_requests_24h Total requests recorded over the trailing 24h window.\n\
                 # TYPE velogate_panel_requests_24h gauge\n\
                 velogate_panel_requests_24h {}\n\
                 # HELP velogate_panel_raw_up_bytes_24h Raw outbound bytes over the trailing 24h window.\n\
                 # TYPE velogate_panel_raw_up_bytes_24h gauge\n\
                 velogate_panel_raw_up_bytes_24h {}\n\
                 # HELP velogate_panel_wire_up_bytes_24h Wire outbound bytes over the trailing 24h window.\n\
                 # TYPE velogate_panel_wire_up_bytes_24h gauge\n\
                 velogate_panel_wire_up_bytes_24h {}\n\
                 # HELP velogate_panel_blob_saved_bytes_24h Bytes saved by L1 blob deduplication over 24h.\n\
                 # TYPE velogate_panel_blob_saved_bytes_24h gauge\n\
                 velogate_panel_blob_saved_bytes_24h {}\n\
                 # HELP velogate_panel_raw_down_bytes_24h Raw downstream bytes over the trailing 24h window.\n\
                 # TYPE velogate_panel_raw_down_bytes_24h gauge\n\
                 velogate_panel_raw_down_bytes_24h {}\n\
                 # HELP velogate_panel_wire_down_bytes_24h Wire downstream bytes over the trailing 24h window.\n\
                 # TYPE velogate_panel_wire_down_bytes_24h gauge\n\
                 velogate_panel_wire_down_bytes_24h {}\n\
                 # HELP velogate_panel_client_out_bytes_24h Edge-to-client downstream bytes over 24h.\n\
                 # TYPE velogate_panel_client_out_bytes_24h gauge\n\
                 velogate_panel_client_out_bytes_24h {}\n\
                 # HELP velogate_panel_retry_409_24h Transparent 409 self-healing retries over 24h.\n\
                 # TYPE velogate_panel_retry_409_24h gauge\n\
                 velogate_panel_retry_409_24h {}\n\
                 # HELP velogate_panel_retrans_segs_24h Transport retransmission segments over 24h.\n\
                 # TYPE velogate_panel_retrans_segs_24h gauge\n\
                 velogate_panel_retrans_segs_24h {}\n",
                ov.total_nodes,
                ov.online_nodes,
                ov.recent_alerts_24h,
                t.req_count,
                t.raw_up_bytes,
                t.wire_up_bytes,
                t.blob_saved_bytes,
                t.raw_down_bytes,
                t.wire_down_bytes,
                t.client_out_bytes,
                t.retry_409_count,
                t.origin_retrans_segs,
            );
            if !ov.leaderboard.is_empty() {
                body.push_str(
                    "# HELP velogate_node_online Node online state (1=online/bypass/draining, 0=offline).\n\
                     # TYPE velogate_node_online gauge\n",
                );
                for row in &ov.leaderboard {
                    let node_lbl = escape_prom_label(&row.name);
                    let group_lbl = escape_prom_label(&row.group_name);
                    let up = if row.status == NodeStatus::Offline {
                        0
                    } else {
                        1
                    };
                    body.push_str(&format!(
                        "velogate_node_online{{node=\"{node_lbl}\",group=\"{group_lbl}\"}} {up}\n"
                    ));
                }
                body.push_str(
                    "# HELP velogate_node_saved_bytes_24h Total bytes saved per node over the trailing 24h window.\n\
                     # TYPE velogate_node_saved_bytes_24h gauge\n",
                );
                for row in &ov.leaderboard {
                    let node_lbl = escape_prom_label(&row.name);
                    let group_lbl = escape_prom_label(&row.group_name);
                    let saved = row
                        .raw_up_bytes
                        .saturating_add(row.raw_down_bytes)
                        .saturating_sub(row.wire_up_bytes.saturating_add(row.wire_down_bytes));
                    body.push_str(&format!(
                        "velogate_node_saved_bytes_24h{{node=\"{node_lbl}\",group=\"{group_lbl}\"}} {saved}\n"
                    ));
                }
            }
            (
                StatusCode::OK,
                [(
                    axum::http::header::CONTENT_TYPE,
                    "text/plain; version=0.0.4; charset=utf-8",
                )],
                body,
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

fn escape_prom_label(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}
