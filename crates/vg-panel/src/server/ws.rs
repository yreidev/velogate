use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tracing::{debug, warn};
use vg_proto::{NodeStatus, NodeToPanelMsg, PanelToNodeMsg};

use super::PanelState;

pub(super) async fn control_ws_handler(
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
