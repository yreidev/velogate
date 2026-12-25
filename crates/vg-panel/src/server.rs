use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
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
const AUTH_FAIL_WINDOW: Duration = Duration::from_secs(600);
const AUTH_LOCKOUT_DURATION: Duration = Duration::from_secs(300);
const AUTH_MAX_FAILURES: usize = 8;

struct AuthBucket {
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

/// Sliding-window per-client-IP rate limiter checked BEFORE Argon2id password verification
/// to stop brute-force attacks and Argon2 CPU exhaustion DoS on public Panel domains.
struct LoginRateLimiter {
    buckets: Mutex<HashMap<String, AuthBucket>>,
}

impl LoginRateLimiter {
    fn new() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn check_allowed(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.buckets.lock();
        if let Some(bucket) = map.get_mut(key) {
            if let Some(until) = bucket.locked_until {
                if now < until {
                    return Err((until - now).as_secs().max(1));
                }
                bucket.locked_until = None;
                bucket.failures.clear();
            }
            while let Some(&front) = bucket.failures.front() {
                if now.duration_since(front) > AUTH_FAIL_WINDOW {
                    bucket.failures.pop_front();
                } else {
                    break;
                }
            }
        }
        Ok(())
    }

    fn record_failure(&self, key: &str) {
        let now = Instant::now();
        let mut map = self.buckets.lock();
        if map.len() >= 4096 && !map.contains_key(key) {
            map.retain(|_, b| {
                b.locked_until.is_some_and(|u| u > now)
                    || b.failures
                        .back()
                        .is_some_and(|t| now.duration_since(*t) <= AUTH_FAIL_WINDOW)
            });
            if map.len() >= 4096 {
                map.clear();
            }
        }
        let bucket = map.entry(key.to_string()).or_insert_with(|| AuthBucket {
            failures: VecDeque::new(),
            locked_until: None,
        });
        while let Some(&front) = bucket.failures.front() {
            if now.duration_since(front) > AUTH_FAIL_WINDOW {
                bucket.failures.pop_front();
            } else {
                break;
            }
        }
        bucket.failures.push_back(now);
        if bucket.failures.len() >= AUTH_MAX_FAILURES {
            bucket.locked_until = Some(now + AUTH_LOCKOUT_DURATION);
        }
    }

    fn reset(&self, key: &str) {
        self.buckets.lock().remove(key);
    }
}

pub struct PanelState {
    pub db: Arc<PanelDb>,
    pub hub: Arc<ControlHub>,
    pub config: PanelConfig,
    pub session_secret: String,
    auth_limiter: LoginRateLimiter,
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
            auth_limiter: LoginRateLimiter::new(),
        }))
    }

    fn is_https_request(&self, headers: &HeaderMap) -> bool {
        if let Some(proto) = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            && proto
                .split(',')
                .next()
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
        {
            return true;
        }
        self.config
            .public_hub_url
            .as_deref()
            .is_some_and(|u| u.trim().starts_with("https://"))
    }

    fn format_session_cookie(&self, token: &str, max_age: u64, secure: bool) -> String {
        if secure {
            format!(
                "{SESSION_COOKIE}={token}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={max_age}"
            )
        } else {
            format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}")
        }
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
        // Spawn periodic SQLite WAL maintenance (hourly downsampling >7d + retention pruning).
        let maint_db = Arc::clone(&self.state.db);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(3600));
            loop {
                ticker.tick().await;
                let db_ref = Arc::clone(&maint_db);
                let now_secs = now_ms() / 1000;
                match tokio::task::spawn_blocking(move || {
                    db_ref.run_maintenance(now_secs, 7 * 86400, 365 * 86400, 30 * 86400)
                })
                .await
                {
                    Ok(Ok(rep))
                        if rep.deleted_fine_rows > 0
                            || rep.deleted_hourly_rows > 0
                            || rep.deleted_anomalies > 0 =>
                    {
                        info!(
                            compacted_hours = rep.compacted_hourly_rows,
                            deleted_fine = rep.deleted_fine_rows,
                            deleted_hourly = rep.deleted_hourly_rows,
                            deleted_anomalies = rep.deleted_anomalies,
                            "SQLite maintenance compacted & pruned historical rollups"
                        );
                    }
                    Ok(Err(e)) => warn!(error = %e, "SQLite periodic maintenance failed"),
                    _ => {}
                }
            }
        });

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
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/auth/login", post(api_login))
        .route("/api/auth/logout", post(api_logout))
        .route("/api/auth/me", get(api_me))
        .route("/api/auth/change-password", post(api_change_password))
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
        .with_state(state)
}

async fn healthz() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok", "role": "panel" }))
}

async fn static_fallback(uri: Uri) -> Response {
    serve_static(uri.path())
}

fn client_ip_key(headers: &HeaderMap) -> String {
    if let Some(ip) = headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_string();
    }
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return xff.to_string();
    }
    "direct".into()
}

fn rate_limited_response(retry_after_secs: u64) -> Response {
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({
            "error": format!("too many failed attempts; retry in {retry_after_secs}s")
        })),
    )
        .into_response();
    if let Ok(hv) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, hv);
    }
    resp
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

async fn api_login(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> Response {
    let ip_key = format!("login:{}", client_ip_key(&headers));
    if let Err(retry_after) = state.auth_limiter.check_allowed(&ip_key) {
        return rate_limited_response(retry_after);
    }

    let db = Arc::clone(&state.db);
    let user = req.username.clone();
    let pass = req.password.clone();
    let ok = tokio::task::spawn_blocking(move || db.verify_admin_login(&user, &pass))
        .await
        .unwrap_or(false);

    if !ok {
        state.auth_limiter.record_failure(&ip_key);
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "invalid credentials" })),
        )
            .into_response();
    }

    state.auth_limiter.reset(&ip_key);
    let token = state.sign_session_token(&req.username);
    let cookie = state.format_session_cookie(&token, 604800, state.is_https_request(&headers));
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

async fn api_logout(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    let cookie = state.format_session_cookie("", 0, state.is_https_request(&headers));
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

#[derive(Deserialize)]
struct ChangePasswordReq {
    old_password: String,
    new_password: String,
}

async fn api_change_password(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<ChangePasswordReq>,
) -> Response {
    let username = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let db = Arc::clone(&state.db);
    let user_clone = username.clone();
    let res = tokio::task::spawn_blocking(move || {
        db.change_admin_password(&user_clone, &req.old_password, &req.new_password)
    })
    .await;

    match res {
        Ok(Ok(())) => {
            let token = state.sign_session_token(&username);
            let cookie =
                state.format_session_cookie(&token, 604800, state.is_https_request(&headers));
            let mut resp = Json(serde_json::json!({ "ok": true, "token": token })).into_response();
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, hv);
            }
            resp
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_me(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    match state.require_admin(&headers) {
        Ok(username) => Json(serde_json::json!({ "username": username })).into_response(),
        Err(resp) => resp,
    }
}

async fn api_node_register(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<RegisterNodeRequest>,
) -> Response {
    let ip_key = format!("reg:{}", client_ip_key(&headers));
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
    let conn_id = state.hub.register_connection(&node_id, cmd_tx.clone());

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
    if state.hub.unregister_connection(&node_id, conn_id) {
        let _ = state.db.set_node_status(&node_id, NodeStatus::Offline);
        debug!(node_id = %node_id, conn_id, "Edge node disconnected from Panel control WSS");
    } else {
        debug!(node_id = %node_id, conn_id, "Superseded Edge WSS slot closed; active slot remains online");
    }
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
    let backfill = q
        .get("backfill")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 2000);
    ws.on_upgrade(move |socket| handle_browser_live_ws(state, node_id, backfill, socket))
}

async fn handle_browser_live_ws(
    state: Arc<PanelState>,
    node_id: String,
    backfill: usize,
    socket: WebSocket,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut rx, _viewer_guard) = state.hub.subscribe_viewer(&node_id, backfill);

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
