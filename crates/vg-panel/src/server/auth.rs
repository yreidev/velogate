use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, KeyInit, Mac};
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tracing::{info, warn};
use vg_proto::{PanelConfig, UpgradeStatusPayload, compute_sha256};

use crate::alerts::AlertEngine;
use crate::db::{PanelDb, now_ms, random_hex};
use crate::hub::ControlHub;
use crate::upgrade::{ReleaseInfo, consume_host_upgrade_result};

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
            // First drop expired entries while preserving ALL active lockouts.
            map.retain(|_, b| {
                b.locked_until.is_some_and(|u| u > now)
                    || b.failures
                        .back()
                        .is_some_and(|t| now.duration_since(*t) <= AUTH_FAIL_WINDOW)
            });
            // If still full, evict unlocked entries first so spoofed floods NEVER wipe active lockouts.
            if map.len() >= 4096 {
                map.retain(|_, b| b.locked_until.is_some_and(|u| u > now));
            }
            // If 4,096 distinct IPs are simultaneously locked, evict only the soonest-expiring lockout.
            if map.len() >= 4096
                && let Some(evict_key) = map
                    .iter()
                    .min_by_key(|(_, b)| b.locked_until)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&evict_key);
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
    pub alerts: Arc<AlertEngine>,
    pub config: PanelConfig,
    pub data_dir: PathBuf,
    secret_path: PathBuf,
    session_secret: RwLock<String>,
    /// Explicitly logged-out session tokens (`SHA-256(token) -> exp_ms`) blocked prior to TTL expiry.
    revoked_sessions: Mutex<HashMap<[u8; 32], i64>>,
    pub(super) release_cache: RwLock<Option<ReleaseInfo>>,
    pub(super) host_upgrade_status: Arc<RwLock<Option<UpgradeStatusPayload>>>,
    pub(super) host_upgrade_in_progress: Arc<AtomicBool>,
    pub(super) auth_limiter: LoginRateLimiter,
}

fn write_secret_file(path: &std::path::Path, secret: &str) {
    if let Err(e) = std::fs::write(path, secret) {
        warn!(path = %path.display(), error = %e, "Failed persisting panel session secret");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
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

        // Persist a stable 0600 session HMAC key inside data_dir so browser sessions survive restarts.
        let secret_path = data_dir.join(".panel-session-key");
        let session_secret = if let Ok(s) = std::fs::read_to_string(&secret_path)
            && !s.trim().is_empty()
        {
            s.trim().to_string()
        } else {
            let s = random_hex(32);
            write_secret_file(&secret_path, &s);
            s
        };

        let hub = ControlHub::new();
        let alerts = AlertEngine::new(Arc::clone(&db), Arc::clone(&hub));
        let initial_host_upgrade = consume_host_upgrade_result(&data_dir);
        if let Some(ref res) = initial_host_upgrade {
            alerts.on_upgrade_status(None, "源站与控制台 (Origin/Panel)", res);
        }
        Ok(Arc::new(Self {
            db,
            hub,
            alerts,
            config,
            data_dir,
            secret_path,
            session_secret: RwLock::new(session_secret),
            revoked_sessions: Mutex::new(HashMap::new()),
            release_cache: RwLock::new(None),
            host_upgrade_status: Arc::new(RwLock::new(initial_host_upgrade)),
            host_upgrade_in_progress: Arc::new(AtomicBool::new(false)),
            auth_limiter: LoginRateLimiter::new(),
        }))
    }

    /// Rotate the session HMAC key (and persist with 0600 permissions) so all previously
    /// issued 7-day tokens/cookies are immediately revoked on password change.
    pub(super) fn rotate_session_secret(&self) {
        let fresh = random_hex(32);
        write_secret_file(&self.secret_path, &fresh);
        *self.session_secret.write() = fresh;
        self.revoked_sessions.lock().clear();
    }

    /// Revoke a single session token immediately on logout so stolen cookies cannot be replayed.
    pub(super) fn revoke_session_token(&self, token: &str) {
        let trimmed = token.trim();
        let Some((rest, _sig)) = trimmed.rsplit_once(':') else {
            return;
        };
        let user_exp = rest.rsplit_once(":jti_").map_or(rest, |(ue, _)| ue);
        let Some((_user, exp_s)) = user_exp.rsplit_once(':') else {
            return;
        };
        let Ok(exp_ms) = exp_s.parse::<i64>() else {
            return;
        };
        let now = now_ms();
        if exp_ms <= now {
            return;
        }
        let hash = compute_sha256(trimmed.as_bytes());
        let mut map = self.revoked_sessions.lock();
        if map.len() >= 4096 {
            map.retain(|_, &mut e| e > now);
            if map.len() >= 16_384
                && let Some(oldest) = map.iter().min_by_key(|(_, e)| **e).map(|(k, _)| *k)
            {
                map.remove(&oldest);
            }
        }
        map.insert(hash, exp_ms);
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
        let jti = random_hex(8);
        let payload = format!("{username}:{exp}:jti_{jti}");
        let secret = self.session_secret.read();
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac key");
        mac.update(payload.as_bytes());
        let sig = hex::encode(mac.finalize().into_bytes());
        format!("{payload}:{sig}")
    }

    pub(super) fn verify_session_token(&self, token: &str) -> Option<String> {
        // Supports both v0.2.4 `{username}:{exp}:jti_{nonce}:{sig}` and legacy `{username}:{exp}:{sig}`.
        let trimmed = token.trim();
        let (payload, sig_hex) = trimmed.rsplit_once(':')?;
        let user_exp = payload.rsplit_once(":jti_").map_or(payload, |(ue, _)| ue);
        let (user, exp_s) = user_exp.rsplit_once(':')?;
        if user.is_empty() {
            return None;
        }
        let exp: i64 = exp_s.parse().ok()?;
        if now_ms() > exp {
            return None;
        }
        let mut provided = [0u8; 32];
        if sig_hex.len() != 64 || hex::decode_to_slice(sig_hex, &mut provided).is_err() {
            return None;
        }
        let secret = self.session_secret.read();
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac key");
        mac.update(payload.as_bytes());
        let expected = mac.finalize().into_bytes();
        if bool::from(provided.ct_eq(expected.as_slice())) {
            let hash = compute_sha256(trimmed.as_bytes());
            if self.revoked_sessions.lock().contains_key(&hash) {
                return None;
            }
            Some(user.to_string())
        } else {
            None
        }
    }

    /// Authenticate Prometheus `GET /metrics` via dedicated read-only `metrics_token`
    /// (constant-time Bearer match) OR fall back to standard admin session auth.
    pub(super) fn require_metrics_auth(&self, headers: &HeaderMap) -> Result<(), Response> {
        if let Some(ref configured) = self.config.metrics_token {
            let expected = configured.trim();
            if !expected.is_empty()
                && let Some(auth) = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                && let Some(bearer) = auth
                    .strip_prefix("Bearer ")
                    .or_else(|| auth.strip_prefix("bearer "))
            {
                let got = bearer.trim();
                if got.len() == expected.len()
                    && bool::from(got.as_bytes().ct_eq(expected.as_bytes()))
                {
                    return Ok(());
                }
            }
        }
        self.require_admin(headers).map(|_| ())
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

/// Derive the rate-limiter client IP key safely:
/// - For non-loopback direct TCP peers, ALWAYS use the real socket peer IP (ignores all spoofed headers).
/// - For local reverse-proxy peers (`127.0.0.1` / `::1`), trust `X-Real-IP` or the rightmost
///   `X-Forwarded-For` hop added by local Nginx; NEVER trust unvalidated `CF-Connecting-IP`.
pub(super) fn client_ip_key(headers: &HeaderMap, peer_addr: Option<SocketAddr>) -> String {
    if let Some(addr) = peer_addr
        && !addr.ip().is_loopback()
    {
        return addr.ip().to_string();
    }
    if let Some(ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_string();
    }
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit(',').map(str::trim).find(|p| !p.is_empty()))
    {
        return xff.to_string();
    }
    peer_addr
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "direct".into())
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
    #[serde(default)]
    username: Option<String>,
    password: String,
}

pub(super) async fn api_login(
    State(state): State<Arc<PanelState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> Response {
    let peer_addr = peer.map(|Extension(ConnectInfo(addr))| addr);
    let ip_key = format!("login:{}", client_ip_key(&headers, peer_addr));
    if let Err(retry_after) = state.auth_limiter.check_allowed(&ip_key) {
        return rate_limited_response(retry_after);
    }

    let db = Arc::clone(&state.db);
    let explicit_user = req
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let pass = req.password.clone();
    let authed_user = tokio::task::spawn_blocking(move || match explicit_user {
        Some(u) => db.verify_admin_login(&u, &pass).then_some(u),
        None => db.verify_single_admin_password(&pass),
    })
    .await
    .ok()
    .flatten();

    let Some(username) = authed_user else {
        state.auth_limiter.record_failure(&ip_key);
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "invalid credentials" })),
        )
            .into_response();
    };

    state.auth_limiter.reset(&ip_key);
    let token = state.sign_session_token(&username);
    let cookie = state.format_session_cookie(&token, 604800, state.is_https_request(&headers));
    let profile = state.db.get_admin_profile(&username);
    let mut resp = Json(serde_json::json!({
        "username": profile.username,
        "display_name": profile.display_name,
        "avatar_url": profile.avatar_url,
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
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(bearer) = auth.strip_prefix("Bearer ")
    {
        state.revoke_session_token(bearer);
    }
    if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_hdr.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k == SESSION_COOKIE
            {
                state.revoke_session_token(v);
            }
        }
    }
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
            // Immediately revoke all pre-existing 7-day sessions across browsers/devices.
            state.rotate_session_secret();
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
        Ok(username) => Json(state.db.get_admin_profile(&username)).into_response(),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
pub(super) struct UpdateProfileReq {
    display_name: Option<String>,
    avatar_url: Option<String>,
}

pub(super) async fn api_update_profile(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateProfileReq>,
) -> Response {
    let username = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    match state.db.update_admin_profile(
        &username,
        req.display_name.as_deref(),
        req.avatar_url.as_deref(),
    ) {
        Ok(profile) => Json(profile).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) const MAX_AVATAR_UPLOAD_BYTES: usize = 5 * 1024 * 1024;
const AVATAR_OUTPUT_SIZE: u32 = 256;
const AVATAR_FILENAME: &str = "admin-avatar.png";

/// Validate magic bytes, enforce decompression-bomb pixel/memory caps, center-crop to 1:1,
/// Lanczos3 resize to 256x256, and re-encode as fresh PNG (stripping all EXIF/GPS metadata).
pub(super) fn process_avatar_image(raw: &[u8]) -> anyhow::Result<Vec<u8>> {
    if raw.is_empty() {
        anyhow::bail!("uploaded image is empty");
    }
    if raw.len() > MAX_AVATAR_UPLOAD_BYTES {
        anyhow::bail!("uploaded image exceeds 5 MiB limit");
    }
    let mut reader = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|e| anyhow::anyhow!("failed to inspect image header: {e}"))?;
    let Some(fmt) = reader.format() else {
        anyhow::bail!("unsupported image format (use PNG, JPEG, WebP, or GIF)");
    };
    if !matches!(
        fmt,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif
    ) {
        anyhow::bail!("unsupported image format (use PNG, JPEG, WebP, or GIF)");
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);

    let decoded = reader
        .decode()
        .map_err(|e| anyhow::anyhow!("failed to decode uploaded image: {e}"))?;
    let square =
        decoded.resize_to_fill(AVATAR_OUTPUT_SIZE, AVATAR_OUTPUT_SIZE, FilterType::Lanczos3);
    let mut out = Vec::with_capacity(32 * 1024);
    square
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| anyhow::anyhow!("failed to encode processed avatar: {e}"))?;
    Ok(out)
}

pub(super) async fn api_upload_avatar(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let username = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };

    let processed = match tokio::task::spawn_blocking(move || process_avatar_image(&body)).await {
        Ok(Ok(png)) => png,
        Ok(Err(e)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let hash_tag = hex::encode(&compute_sha256(&processed)[..6]);
    let avatar_path = state.data_dir.join(AVATAR_FILENAME);
    let tmp_path = state
        .data_dir
        .join(format!("{AVATAR_FILENAME}.tmp-{}", random_hex(4)));

    if let Err(e) = tokio::fs::write(&tmp_path, &processed).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("failed writing avatar: {e}") })),
        )
            .into_response();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(e) = tokio::fs::rename(&tmp_path, &avatar_path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("failed saving avatar: {e}") })),
        )
            .into_response();
    }

    let avatar_url = format!("/api/auth/avatar?v={hash_tag}");
    match state
        .db
        .update_admin_profile(&username, None, Some(&avatar_url))
    {
        Ok(profile) => Json(profile).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_get_avatar(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = state.require_admin(&headers) {
        return resp;
    }
    let avatar_path = state.data_dir.join(AVATAR_FILENAME);
    match tokio::fs::read(&avatar_path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=31536000, immutable"),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(super) async fn api_delete_avatar(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    let username = match state.require_admin(&headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let avatar_path = state.data_dir.join(AVATAR_FILENAME);
    let _ = tokio::fs::remove_file(&avatar_path).await;
    match state.db.update_admin_profile(&username, None, Some("")) {
        Ok(profile) => Json(profile).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn client_ip_key_ignores_spoofed_cf_header_and_uses_rightmost_xff() {
        let mut h = HeaderMap::new();
        h.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.1.1.1, 203.0.113.5"),
        );

        // Behind local loopback Nginx: ignores CF-Connecting-IP and uses rightmost XFF hop.
        let local_proxy = Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 43210));
        assert_eq!(client_ip_key(&h, local_proxy), "203.0.113.5");

        // When X-Real-IP is set by local Nginx, prefers it over spoofed CF-Connecting-IP.
        h.insert("x-real-ip", HeaderValue::from_static("198.51.100.7"));
        assert_eq!(client_ip_key(&h, local_proxy), "198.51.100.7");

        // Direct non-loopback peer: ignores ALL forwarding headers completely.
        let direct_peer = Some(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 44)),
            55555,
        ));
        assert_eq!(client_ip_key(&h, direct_peer), "192.0.2.44");
    }

    #[test]
    fn rate_limiter_preserves_active_lockouts_under_spoof_flood() {
        let limiter = LoginRateLimiter::new();
        for _ in 0..AUTH_MAX_FAILURES {
            limiter.record_failure("login:attacker");
        }
        assert!(limiter.check_allowed("login:attacker").is_err());

        // Flood 5,000 unique single-failure keys (previously triggered `map.clear()`!).
        for i in 0..5_000 {
            limiter.record_failure(&format!("login:flood-{i}"));
        }
        assert!(
            limiter.check_allowed("login:attacker").is_err(),
            "flooding unique keys must NEVER clear existing lockouts"
        );
    }

    #[test]
    fn rotating_session_secret_revokes_previous_tokens() {
        let dir = std::env::temp_dir().join(format!("vg-auth-rot-{}", random_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let state = PanelState::new(dir.clone(), PanelConfig::default()).unwrap();
        let old_tok = state.sign_session_token("admin:ops");
        assert_eq!(
            state.verify_session_token(&old_tok).as_deref(),
            Some("admin:ops")
        );

        state.rotate_session_secret();
        assert!(state.verify_session_token(&old_tok).is_none());
        let new_tok = state.sign_session_token("admin:ops");
        assert_eq!(
            state.verify_session_token(&new_tok).as_deref(),
            Some("admin:ops")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logout_revokes_single_token_and_metrics_token_allows_readonly_scrape() {
        let dir = std::env::temp_dir().join(format!("vg-auth-logout-{}", random_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = PanelConfig {
            metrics_token: Some("prom-readonly-secret-01".into()),
            ..Default::default()
        };
        let state = PanelState::new(dir.clone(), cfg).unwrap();

        let tok_a = state.sign_session_token("admin");
        let tok_b = state.sign_session_token("admin");
        state.revoke_session_token(&tok_a);
        assert!(
            state.verify_session_token(&tok_a).is_none(),
            "revoked token must be rejected immediately"
        );
        assert_eq!(
            state.verify_session_token(&tok_b).as_deref(),
            Some("admin"),
            "other active sessions must stay valid"
        );

        let mut metrics_hdrs = HeaderMap::new();
        metrics_hdrs.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer prom-readonly-secret-01"),
        );
        assert!(
            state.require_metrics_auth(&metrics_hdrs).is_ok(),
            "dedicated read-only metrics_token must authorize /metrics"
        );
        assert!(
            state.require_admin(&metrics_hdrs).is_err(),
            "read-only metrics_token must NEVER grant admin API access"
        );

        let mut bad_hdrs = HeaderMap::new();
        bad_hdrs.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer wrong-metrics-token"),
        );
        assert!(state.require_metrics_auth(&bad_hdrs).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_avatar_processor_center_crops_resizes_and_rejects_non_images() {
        // Generate a synthetic non-square 400x200 RGB PNG
        let src = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(400, 200, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 128])
        }));
        let mut raw_png = Vec::new();
        src.write_to(&mut Cursor::new(&mut raw_png), ImageFormat::Png)
            .unwrap();

        let processed = process_avatar_image(&raw_png).unwrap();
        let out_img = ImageReader::new(Cursor::new(&processed))
            .with_guessed_format()
            .unwrap();
        assert_eq!(out_img.format(), Some(ImageFormat::Png));
        let decoded = out_img.decode().unwrap();
        assert_eq!(decoded.width(), AVATAR_OUTPUT_SIZE);
        assert_eq!(decoded.height(), AVATAR_OUTPUT_SIZE);

        // Reject SVG / garbage payloads
        assert!(process_avatar_image(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>").is_err());
        assert!(process_avatar_image(b"not an image").is_err());
        assert!(process_avatar_image(b"").is_err());
    }
}
