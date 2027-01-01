use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use vg_proto::{NodeStatus, NodeToPanelMsg, PanelToNodeMsg};

use super::PanelState;

const MAX_CONTROL_WS_BYTES: usize = 4 * 1024 * 1024;
const MAX_BROWSER_WS_BYTES: usize = 64 * 1024;

/// Strictly bounded Zstd decompression for control-plane WebSocket binary frames
/// (blocks decompression bombs from triggering OOM kills).
fn decode_ws_zstd_bounded(bin: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    if let Ok(dec) = zstd::stream::read::Decoder::new(bin) {
        let mut out = Vec::new();
        let mut limited = dec.take((max_bytes + 1) as u64);
        if limited.read_to_end(&mut out).is_ok() {
            if out.len() > max_bytes {
                warn!(
                    limit = max_bytes,
                    "Rejected oversized decompressed /control/ws frame (decompression bomb guard)"
                );
                return None;
            }
            return Some(out);
        }
    }
    if bin.len() <= max_bytes {
        Some(bin.to_vec())
    } else {
        None
    }
}

pub(super) async fn control_ws_handler(
    ws: WebSocketUpgrade,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    State(state): State<Arc<PanelState>>,
) -> Response {
    let node_id = q.get("node_id").cloned().unwrap_or_default();
    // Prefer `Authorization: Bearer <node_token>` header (keeps node credentials out of Nginx
    // access logs); retain `?token=` fallback for rolling upgrades from older Edge builds.
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| q.get("token").cloned())
        .unwrap_or_default();
    if node_id.is_empty() || !state.db.verify_node_token(&node_id, &token) {
        return (StatusCode::UNAUTHORIZED, "invalid node credentials").into_response();
    }
    ws.max_message_size(MAX_CONTROL_WS_BYTES)
        .on_upgrade(move |socket| handle_node_control_ws(state, node_id, socket))
}

async fn handle_node_control_ws(state: Arc<PanelState>, node_id: String, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<PanelToNodeMsg>(64);
    let conn_id = state.hub.register_connection(&node_id, cmd_tx.clone());
    state.alerts.on_node_connected(&node_id);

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
            Message::Binary(bin) => decode_ws_zstd_bounded(&bin, MAX_CONTROL_WS_BYTES)
                .and_then(|raw| serde_json::from_slice(&raw).ok()),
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
                state.alerts.on_heartbeat(&node_id, &stats);
            }
            NodeToPanelMsg::Rollup { mut rollup } => {
                rollup.node_id = node_id.clone();
                if let Err(e) = state.db.upsert_rollup(&rollup) {
                    warn!(node_id = %node_id, error = %e, "Failed to persist metric rollup");
                }
                state.alerts.on_rollup(&node_id, &rollup);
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
            NodeToPanelMsg::UpgradeProgress { status } => {
                state
                    .alerts
                    .on_upgrade_status(Some(&node_id), &node_id, &status);
                state.hub.set_upgrade_status(&node_id, status);
            }
        }
    }

    writer_task.abort();
    if state.hub.unregister_connection(&node_id, conn_id) {
        let _ = state.db.set_node_status(&node_id, NodeStatus::Offline);
        state.alerts.on_node_disconnected(&node_id);
        debug!(node_id = %node_id, conn_id, "Edge node disconnected from Panel control WSS");
    } else {
        debug!(node_id = %node_id, conn_id, "Superseded Edge WSS slot closed; active slot remains online");
    }
}

pub(super) async fn live_ws_handler(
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
    ws.max_message_size(MAX_BROWSER_WS_BYTES)
        .on_upgrade(move |socket| handle_browser_live_ws(state, node_id, backfill, socket))
}

async fn handle_browser_live_ws(
    state: Arc<PanelState>,
    node_id: String,
    backfill: usize,
    socket: WebSocket,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut rx, _viewer_guard) = state.hub.subscribe_viewer(&node_id, backfill);

    let send_loop = async {
        loop {
            match rx.recv().await {
                Ok(sample) => {
                    if let Ok(txt) = serde_json::to_string(&sample)
                        && ws_tx.send(Message::Text(txt.into())).await.is_err()
                    {
                        break;
                    }
                }
                Err(RecvError::Lagged(skipped)) => {
                    debug!(node_id = %node_id, skipped, "Live Inspector viewer lagged; continuing stream");
                    continue;
                }
                Err(RecvError::Closed) => break,
            }
        }
    };

    let recv_loop = async {
        while let Some(res) = ws_rx.next().await {
            match res {
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
    };

    // Exit as soon as EITHER half closes so `_viewer_guard` drops immediately (zero-leak guarantee).
    tokio::select! {
        _ = send_loop => {}
        _ = recv_loop => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_zstd_decoder_rejects_decompression_bomb() {
        let bomb_plain = vec![0u8; MAX_CONTROL_WS_BYTES + 128 * 1024];
        let compressed = zstd::encode_all(&bomb_plain[..], 3).unwrap();
        assert!(compressed.len() < 4096, "bomb should compress tiny");
        assert!(
            decode_ws_zstd_bounded(&compressed, MAX_CONTROL_WS_BYTES).is_none(),
            "decompression bomb exceeding cap must be rejected"
        );

        let small_plain = br#"{"type":"heartbeat"}"#;
        let small_zstd = zstd::encode_all(&small_plain[..], 1).unwrap();
        assert_eq!(
            decode_ws_zstd_bounded(&small_zstd, MAX_CONTROL_WS_BYTES).as_deref(),
            Some(&small_plain[..])
        );
    }
}
