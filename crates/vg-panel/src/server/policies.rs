use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use vg_proto::{
    KeyOverrideRule, OverrideMode, RuntimePolicySnapshot, compute_sha256, decode_sha256_hex,
    encode_sha256_hex,
};

use super::PanelState;

pub(super) async fn api_get_policies(
    State(state): State<Arc<PanelState>>,
    headers: HeaderMap,
) -> Response {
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
pub(super) struct PutPolicyReq {
    summary: String,
    snapshot: RuntimePolicySnapshot,
}

pub(super) async fn api_put_policies(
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
pub(super) struct UpsertKeyOverrideReq {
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

pub(super) async fn api_upsert_key_override(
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
        let hex_str = h.trim().to_ascii_lowercase();
        if let Err(e) = decode_sha256_hex(&hex_str) {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": format!("invalid sha256 hash: {e}") })),
            )
                .into_response();
        }
        hex_str
    } else {
        let bare = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
            .unwrap_or(trimmed)
            .trim();
        encode_sha256_hex(&compute_sha256(bare.as_bytes()))
    };
    let label = if req.label.trim().is_empty() {
        let short: String = key_hash.chars().take(10).collect();
        format!("k:{short}")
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

pub(super) async fn api_delete_key_override(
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

pub(super) async fn api_rollback_policy(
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
