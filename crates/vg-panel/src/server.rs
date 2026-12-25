use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tower_http::cors::{Any, CorsLayer};
use tracing::{debug, info, warn};
use vg_proto::{
    BillingMode, KeyOverrideRule, NodeStatus, NodeToPanelMsg, OverrideMode, PanelConfig,
    PanelToNodeMsg, RegisterNodeRequest, RuntimePolicySnapshot, compute_sha256, encode_sha256_hex,
};

use crate::assets::serve_static;
use crate::db::{PanelDb, now_ms, random_hex};
use crate::hub::ControlHub;

type HmacSha256 = Hmac<Sha256>;
const SESSION_COOKIE: &str = "vg_session";
const SESSION_TTL_MS: i64 = 7 * 24 * 3600 * 1000;

pub struct PanelState {
    pub db: Arc<PanelDb>,
    pub hub: Arc<ControlHub>,
    pub config: PanelConfig,
    pub session_secret: String,
}

impl PanelState {
    pub fn new(data_dir: PathBuf, config: PanelConfig) -> anyhow::Result<Arc<Self>> {
        let (db, generated_pwd) = PanelDb::open(
            &data_dir,
            &config.admin_username,
            config.admin_password.as_deref(),
        )?;

        if let Some(pwd) = generated_pwd {
            info!(
                username = %config.admin_username,
                password = %pwd,
                "Generated initial VeloGate Panel admin password (save this now)"
            );
        }

        // Persist a stable session HMAC key inside data_dir so browser sessions survive restarts.
        let secret_path = data_dir.join(".panel-session-key");
        let session_secret = if let Ok(s) = std::fs::read_to_string(&secret_path) {
            s.trim().to_string()
        } else {
            let s = random_hex(32);
            let _ = std::fs::write(&secret_path, &s);
            s
        };

        Ok(Arc::new(Self {
            db,
            hub: ControlHub::new(),
            config,
            session_secret,
        }))
    }

    fn sign_session_token(&self, username: &str) -> String {
        let exp = now_ms() + SESSION_TTL_MS;
        let payload = format!("{username}:{exp}");
        let mut mac = HmacSha256::new_from_slice(self.session_secret.as_bytes()).expect("hmac key");
        mac.update(payload.as_bytes());
        let sig = hex::encode(mac.finalize().into_bytes());
        format!("{username}:{exp}:{sig}")
    }

    fn verify_session_token(&self, token: &str) -> Option<String> {
        let mut parts = token.trim().splitn(3, ':');
        let user = parts.next()?;
        let exp_s = parts.next()?;
        let sig_hex = parts.next()?;
        let exp: i64 = exp_s.parse().ok()?;
        if now_ms() > exp {
            return None;
        }
        let mut provided = [0u8; 32];
        if sig_hex.len() != 64 || hex::decode_to_slice(sig_hex, &mut provided).is_err() {
            return None;
        }
        let payload = format!("{user}:{exp}");
        let mut mac = HmacSha256::new_from_slice(self.session_secret.as_bytes()).expect("hmac key");
        mac.update(payload.as_bytes());
        let expected = mac.finalize().into_bytes();
        if bool::from(provided.ct_eq(expected.as_slice())) {
            Some(user.to_string())
        } else {
            None
        }
    }

    fn require_admin(&self, headers: &HeaderMap) -> Result<String, Response> {
        if let Some(auth) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            && let Some(bearer) = auth.strip_prefix("Bearer ")
            && let Some(user) = self.verify_session_token(bearer)
        {
            return Ok(user);
        }
        if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
            for part in cookie_hdr.split(';') {
                if let Some((k, v)) = part.trim().split_once('=')
                    && k == SESSION_COOKIE
                    && let Some(user) = self.verify_session_token(v)
                {
                    return Ok(user);
                }
            }
        }
        Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        )
            .into_response())
    }
}

pub struct PanelServer {
    pub local_addr: SocketAddr,
    pub state: Arc<PanelState>,
    listener: TcpListener,
}

impl PanelServer {
    pub async fn bind(data_dir: PathBuf, config: PanelConfig) -> anyhow::Result<Self> {
        let listen_addr = config.listen_addr.clone();
        let state = PanelState::new(data_dir, config)?;
        let listener = TcpListener::bind(&listen_addr)
            .await
            .with_context(|| format!("failed to bind panel on {listen_addr}"))?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            local_addr,
            state,
            listener,
        })
    }

    pub async fn serve(self) -> anyhow::Result<()> {
        let app = build_router(Arc::clone(&self.state));
        info!(addr = %self.local_addr, "VeloGate Panel listening");
        axum::serve(self.listener, app).await?;
        Ok(())
    }
}

pub async fn run_panel(data_dir: PathBuf, config: PanelConfig) -> anyhow::Result<()> {
    let server = PanelServer::bind(data_dir, config).await?;
    server.serve().await
}

pub fn build_router(state: Arc<PanelState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/auth/login", post(api_login))
        .route("/api/auth/logout", post(api_logout))
        .route("/api/auth/me", get(api_me))
        .route("/api/nodes/register", post(api_node_register))
        .route("/control/ws", get(control_ws_handler))
        .route("/api/overview", get(api_overview))
        .route("/api/nodes", get(api_nodes_list))
        .route("/api/nodes/bootstrap-token", post(api_create_bootstrap))
        .route("/api/nodes/{id}/action", post(api_node_action))
        .route("/api/anomalies", get(api_anomalies))
        .route("/api/live/ws", get(live_ws_handler))
        .route("/api/policies", get(api_get_policies).put(api_put_policies))
        .route("/api/policies/key-override", post(api_upsert_key_override))
        .route(
            "/api/policies/key-override/{key_hash}",
            delete(api_delete_key_override),
        )
        .route(
            "/api/policies/rollback/{version}",
            post(api_rollback_policy),
        )
        .fallback(static_fallback)
        .layer(cors)
        .with_state(state)
}

async fn healthz() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok", "role": "panel" }))
}

async fn static_fallback(uri: Uri) -> Response {
    serve_static(uri.path())
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

async fn api_login(State(state): State<Arc<PanelState>>, Json(req): Json<LoginReq>) -> Response {
    if !state.db.verify_admin_login(&req.username, &req.password) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "invalid credentials" })),
        )
            .into_response();
    }
    let token = state.sign_session_token(&req.username);
    let cookie =
        format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800");
    let mut resp = Json(serde_json::json!({
        "username": req.username,
        "token": token
    }))
    .into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

async fn api_logout() -> Response {
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    if let Ok(hv) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"
    )) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

async fn api_me(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    match state.require_admin(&headers) {
        Ok(username) => Json(serde_json::json!({ "username": username })).into_response(),
        Err(resp) => resp,
    }
}

async fn api_node_register(
    State(state): State<Arc<PanelState>>,
    Json(req): Json<RegisterNodeRequest>,
) -> Response {
    match state.db.register_node_with_bootstrap(&req) {
        Ok(res) => Json(res).into_response(),
        Err(e) => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn control_ws_handler(
    ws: WebSocketUpgrade,
    Query(q): Query<HashMap<String, String>>,
    State(state): State<Arc<PanelState>>,
) -> Response {
    let node_id = q.get("node_id").cloned().unwrap_or_default();
    let token = q.get("token").cloned().unwrap_or_default();
    if node_id.is_empty() || !state.db.verify_node_token(&node_id, &token) {
        return (StatusCode::UNAUTHORIZED, "invalid node credentials").into_response();
    }
    ws.on_upgrade(move |socket| handle_node_control_ws(state, node_id, socket))
}

async fn handle_node_control_ws(state: Arc<PanelState>, node_id: String, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<PanelToNodeMsg>(64);
    state.hub.register_connection(&node_id, cmd_tx.clone());

    // Push latest policy immediately upon connect so node converges fast.
    if let Ok(latest) = state.db.latest_policy() {
        let _ = cmd_tx.try_send(PanelToNodeMsg::ConfigSnapshot { snapshot: latest });
    }

    let writer_task = tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            if let Ok(txt) = serde_json::to_string(&cmd)
                && ws_tx.send(Message::Text(txt.into())).await.is_err()
            {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        let parsed: Option<NodeToPanelMsg> = match msg {
            Message::Binary(bin) => {
                let raw = zstd::decode_all(&bin[..]).unwrap_or_else(|_| bin.to_vec());
                serde_json::from_slice(&raw).ok()
            }
            Message::Text(txt) => serde_json::from_str(&txt).ok(),
            Message::Close(_) => break,
            _ => None,
        };

        let Some(event) = parsed else {
            continue;
        };

        match event {
            NodeToPanelMsg::Hello {
                name,
                role,
                billing_mode,
                status,
                synced_version,
                stats,
                ..
            } => {
                let _ = state.db.upsert_node_hello(
                    &node_id,
                    &name,
                    role,
                    billing_mode,
                    status,
                    synced_version,
                    &stats,
                );
            }
            NodeToPanelMsg::Heartbeat {
                status,
                synced_version,
                stats,
                ..
            } => {
                let _ = state
                    .db
                    .update_node_heartbeat(&node_id, status, synced_version, &stats);
            }
            NodeToPanelMsg::Rollup { mut rollup } => {
                rollup.node_id = node_id.clone();
                if let Err(e) = state.db.upsert_rollup(&rollup) {
                    warn!(node_id = %node_id, error = %e, "Failed to persist metric rollup");
                }
            }
            NodeToPanelMsg::Anomaly { mut event } => {
                event.node_id = node_id.clone();
                let _ = state.db.insert_anomaly(&event);
            }
            NodeToPanelMsg::LiveTrace { mut sample } => {
                sample.node_id = node_id.clone();
                state.hub.publish_live_trace(&node_id, *sample);
            }
            NodeToPanelMsg::LiveBackfill { samples } => {
                for mut s in samples {
                    s.node_id = node_id.clone();
                    state.hub.publish_live_trace(&node_id, s);
                }
            }
        }
    }

    writer_task.abort();
    state.hub.unregister_connection(&node_id);
    let _ = state.db.set_node_status(&node_id, NodeStatus::Offline);
    debug!(node_id = %node_id, "Edge node disconnected from Panel control WSS");
}

async fn live_ws_handler(
    ws: WebSocketUpgrade,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    State(state): State<Arc<PanelState>>,
) -> Response {
    // Allow auth via cookie, Authorization header, or `?token=` query param for WebSocket browsers.
    let authed = state.require_admin(&headers).is_ok()
        || q.get("token")
            .and_then(|t| state.verify_session_token(t))
            .is_some();
    if !authed {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let node_id = q.get("node_id").cloned().unwrap_or_default();
    if node_id.is_empty() {
        return (StatusCode::BAD_REQUEST, "missing node_id").into_response();
    }
    ws.on_upgrade(move |socket| handle_browser_live_ws(state, node_id, socket))
}

async fn handle_browser_live_ws(state: Arc<PanelState>, node_id: String, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut rx, _viewer_guard) = state.hub.subscribe_viewer(&node_id);

    let send_task = tokio::spawn(async move {
        while let Ok(sample) = rx.recv().await {
            if let Ok(txt) = serde_json::to_string(&sample)
                && ws_tx.send(Message::Text(txt.into())).await.is_err()
            {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
    // Dropping `_viewer_guard` immediately turns off Edge live streaming if this was the last viewer!
}

async fn api_overview(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let range = q.get("range").map(String::as_str).unwrap_or("24h");
    match state.db.query_overview(range) {
        Ok(res) => Json(res).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_nodes_list(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.list_nodes() {
        Ok(mut list) => {
            for n in &mut list {
                if !state.hub.is_connected(&n.id) {
                    n.status = NodeStatus::Offline;
                }
            }
            Json(serde_json::json!({ "nodes": list })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct CreateBootstrapReq {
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

async fn api_create_bootstrap(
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
struct NodeActionReq {
    action: String,
}

async fn api_node_action(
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

async fn api_anomalies(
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

async fn api_get_policies(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match (state.db.latest_policy(), state.db.list_policy_versions(20)) {
        (Ok(current), Ok(history)) => {
            Json(serde_json::json!({ "current": current, "history": history })).into_response()
        }
        (Err(e), _) | (_, Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PutPolicyReq {
    summary: String,
    snapshot: RuntimePolicySnapshot,
}

async fn api_put_policies(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<PutPolicyReq>,
) -> Response {
    let user = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.save_new_policy(&req.summary, req.snapshot, &user) {
        Ok(saved) => {
            let pushed = state.hub.broadcast_policy(&saved);
            Json(serde_json::json!({ "snapshot": saved, "pushed_nodes": pushed })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct UpsertKeyOverrideReq {
    /// Accepts either a raw API key (`sk-...`) or pre-hashed `sha256:<64hex>`.
    key_input: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    force_return_encoding: OverrideMode,
    #[serde(default)]
    force_delta: OverrideMode,
    #[serde(default)]
    note: String,
}

async fn api_upsert_key_override(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<UpsertKeyOverrideReq>,
) -> Response {
    let user = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let trimmed = req.key_input.trim();
    if trimmed.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "key_input is required" })),
        )
            .into_response();
    }
    let key_hash = if let Some(h) = trimmed.strip_prefix("sha256:") {
        h.trim().to_ascii_lowercase()
    } else {
        let bare = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
            .unwrap_or(trimmed)
            .trim();
        encode_sha256_hex(&compute_sha256(bare.as_bytes()))
    };
    let label = if req.label.trim().is_empty() {
        format!("k:{}", &key_hash[..10.min(key_hash.len())])
    } else {
        req.label.trim().to_string()
    };
    let rule = KeyOverrideRule {
        key_hash,
        label,
        force_return_encoding: req.force_return_encoding,
        force_delta: req.force_delta,
        note: req.note,
    };
    match state.db.upsert_key_override(rule, &user) {
        Ok(saved) => {
            let pushed = state.hub.broadcast_policy(&saved);
            Json(serde_json::json!({ "snapshot": saved, "pushed_nodes": pushed })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_delete_key_override(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(key_hash): Path<String>,
) -> Response {
    let user = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.delete_key_override(&key_hash, &user) {
        Ok(saved) => {
            let pushed = state.hub.broadcast_policy(&saved);
            Json(serde_json::json!({ "snapshot": saved, "pushed_nodes": pushed })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_rollback_policy(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(version): Path<i64>,
) -> Response {
    let user = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.rollback_policy(version, &user) {
        Ok(saved) => {
            let pushed = state.hub.broadcast_policy(&saved);
            Json(serde_json::json!({ "snapshot": saved, "pushed_nodes": pushed })).into_response()
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}
