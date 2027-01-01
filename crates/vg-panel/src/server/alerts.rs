use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::alerts::validate_channel_config;
use crate::db::{AlertChannelKind, AlertChannelPublic, AlertRuleConfig};

use super::PanelState;

pub(super) async fn api_list_alert_channels(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.list_alert_channels() {
        Ok(list) => {
            let public_list: Vec<AlertChannelPublic> =
                list.into_iter().map(|c| c.to_public()).collect();
            Json(serde_json::json!({ "channels": public_list })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct CreateAlertChannelReq {
    name: String,
    kind: AlertChannelKind,
    #[serde(default = "default_enabled")]
    enabled: bool,
    #[serde(default)]
    target_url: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    chat_id: String,
}

fn default_enabled() -> bool {
    true
}

pub(super) async fn api_create_alert_channel(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(req): Json<CreateAlertChannelReq>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "渠道名称不能为空且不超过 64 个字符" })),
        )
            .into_response();
    }
    if let Err(e) = validate_channel_config(req.kind, &req.target_url, &req.secret, &req.chat_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    match state.db.create_alert_channel(
        name,
        req.kind,
        req.enabled,
        &req.target_url,
        &req.secret,
        &req.chat_id,
    ) {
        Ok(ch) => Json(serde_json::json!({ "channel": ch.to_public() })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct UpdateAlertChannelReq {
    name: String,
    kind: AlertChannelKind,
    enabled: bool,
    #[serde(default)]
    target_url: Option<String>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    clear_secret: bool,
    #[serde(default)]
    chat_id: String,
}

pub(super) async fn api_update_alert_channel(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateAlertChannelReq>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "渠道名称不能为空且不超过 64 个字符" })),
        )
            .into_response();
    }
    let existing = match state.db.get_alert_channel(&id) {
        Ok(Some(ch)) => ch,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "未找到对应告警渠道" })),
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
    let effective_url = req
        .target_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&existing.target_url);
    let effective_secret = if req.clear_secret {
        ""
    } else {
        req.secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.secret)
    };
    if let Err(e) = validate_channel_config(req.kind, effective_url, effective_secret, &req.chat_id)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    match state.db.update_alert_channel(
        &id,
        name,
        req.kind,
        req.enabled,
        req.target_url.as_deref(),
        req.secret.as_deref(),
        req.clear_secret,
        &req.chat_id,
    ) {
        Ok(Some(ch)) => Json(serde_json::json!({ "channel": ch.to_public() })).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "未找到对应告警渠道" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_delete_alert_channel(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.delete_alert_channel(&id) {
        Ok(true) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "未找到对应告警渠道" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_test_alert_channel(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let ch = match state.db.get_alert_channel(&id) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "未找到对应告警渠道" })),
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
    match state.alerts.send_test_channel(&ch).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": format!("测试推送失败：{e}") })),
        )
            .into_response(),
    }
}

pub(super) async fn api_get_alert_rules(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.get_alert_rules() {
        Ok(rules) => Json(serde_json::json!({ "rules": rules })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_put_alert_rules(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Json(rules): Json<AlertRuleConfig>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.save_alert_rules(rules) {
        Ok(saved) => Json(serde_json::json!({ "rules": saved })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_list_alert_events(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(100);
    match state.db.list_alert_events(limit) {
        Ok(events) => Json(serde_json::json!({ "events": events })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_clear_alert_events(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = state.require_admin(&headers) {
        return r;
    }
    match state.db.clear_alert_events() {
        Ok(deleted) => Json(serde_json::json!({ "ok": true, "deleted": deleted })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}
