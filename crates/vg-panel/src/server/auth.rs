use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, KeyInit, Mac};
use parking_lot::Mutex;
use serde::Deserialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tracing::info;
use vg_proto::PanelConfig;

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
pub(super) struct LoginRateLimiter {
    buckets: Mutex<HashMap<String, AuthBucket>>,
}

impl LoginRateLimiter {
    fn new() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn check_allowed(&self, key: &str) -> Result<(), u64> {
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

    pub(super) fn record_failure(&self, key: &str) {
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

    pub(super) fn reset(&self, key: &str) {
        self.buckets.lock().remove(key);
    }
}

pub struct PanelState {
    pub db: Arc<PanelDb>,
    pub hub: Arc<ControlHub>,
    pub config: PanelConfig,
    pub session_secret: String,
    pub(super) auth_limiter: LoginRateLimiter,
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

    pub(super) fn verify_session_token(&self, token: &str) -> Option<String> {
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

    pub(super) fn require_admin(&self, headers: &HeaderMap) -> Result<String, Response> {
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

pub(super) fn client_ip_key(headers: &HeaderMap) -> String {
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

pub(super) fn rate_limited_response(retry_after_secs: u64) -> Response {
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
pub(super) struct LoginReq {
    username: String,
    password: String,
}

pub(super) async fn api_login(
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

pub(super) async fn api_logout(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    let mut resp = Json(serde_json::json!({ "ok": true })).into_response();
    let cookie = state.format_session_cookie("", 0, state.is_https_request(&headers));
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

#[derive(Deserialize)]
pub(super) struct ChangePasswordReq {
    old_password: String,
    new_password: String,
}

pub(super) async fn api_change_password(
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

pub(super) async fn api_me(State(state): State<Arc<PanelState>>, headers: HeaderMap) -> Response {
    match state.require_admin(&headers) {
        Ok(username) => Json(serde_json::json!({ "username": username })).into_response(),
        Err(resp) => resp,
    }
}
