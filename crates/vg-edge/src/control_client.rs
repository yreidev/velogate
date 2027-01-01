use std::collections::VecDeque;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::header::{AUTHORIZATION, HeaderValue};
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tracing::{debug, info, warn};
use vg_proto::{
    AnomalyEventPayload, EdgeHubConfig, LiveTraceSample, MetricRollupPayload, NodeRole,
    NodeToPanelMsg, PanelToNodeMsg, RegisterNodeRequest, RegisterNodeResponse,
    RuntimePolicySnapshot, UpgradePhase, UpgradeStatusPayload,
};
use vg_sse::boxed_full;

use crate::http_client::build_origin_client;
use crate::server::EdgeState;
use crate::telemetry::now_unix_ms;
use crate::upgrade::{consume_upgrade_result, execute_remote_rollback, execute_remote_upgrade};

const MAX_PENDING_ROLLUPS: usize = 15;
const MAX_WS_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;

fn decode_ws_zstd_bounded(bin: &[u8]) -> Option<Vec<u8>> {
    if let Ok(dec) = zstd::stream::read::Decoder::new(bin) {
        let mut out = Vec::new();
        let mut limited = dec.take((MAX_WS_DECOMPRESSED_BYTES + 1) as u64);
        if limited.read_to_end(&mut out).is_ok() {
            if out.len() > MAX_WS_DECOMPRESSED_BYTES {
                warn!(
                    limit = MAX_WS_DECOMPRESSED_BYTES,
                    "Rejected oversized decompressed Panel WSS frame"
                );
                return None;
            }
            return Some(out);
        }
    }
    if bin.len() <= MAX_WS_DECOMPRESSED_BYTES {
        Some(bin.to_vec())
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedNodeCredential {
    node_id: String,
    node_token: String,
}

fn cred_path(state_dir: &std::path::Path) -> PathBuf {
    state_dir.join("node-credential.json")
}

pub fn policy_snapshot_path(state_dir: &std::path::Path) -> PathBuf {
    state_dir.join("policy-snapshot.json")
}

pub fn load_cached_policy(state_dir: &std::path::Path) -> Option<RuntimePolicySnapshot> {
    let raw = std::fs::read_to_string(policy_snapshot_path(state_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_cached_policy(state_dir: &std::path::Path, snap: &RuntimePolicySnapshot) {
    let _ = std::fs::create_dir_all(state_dir);
    if let Ok(json) = serde_json::to_string_pretty(snap) {
        let _ = std::fs::write(policy_snapshot_path(state_dir), json);
    }
}

/// Ensure process-level rustls CryptoProvider is initialized before `tokio-tungstenite`
/// connects over `wss://` (needed when transitive deps enable both `aws-lc-rs` and `ring`).
pub fn ensure_default_rustls_provider() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Spawn the background zero-leak WSS control agent connecting Edge -> Panel.
pub fn spawn_control_agent(state: Arc<EdgeState>, hub: EdgeHubConfig) {
    ensure_default_rustls_provider();
    let (live_tx, mut live_rx) = mpsc::channel::<LiveTraceSample>(256);
    let (anomaly_tx, mut anomaly_rx) = mpsc::channel::<AnomalyEventPayload>(128);
    let (upgrade_tx, mut upgrade_rx) = mpsc::channel::<UpgradeStatusPayload>(32);
    state.telemetry.attach_channels(live_tx, anomaly_tx);

    tokio::spawn(async move {
        let mut backoff = Duration::from_secs(2);
        let rollup_interval_secs = hub.rollup_interval_secs.max(5);
        let mut pending_rollups: VecDeque<MetricRollupPayload> = VecDeque::new();

        loop {
            let Some(cred) = ensure_credential(&state, &hub).await else {
                warn!(
                    hub_url = %hub.url,
                    backoff_s = backoff.as_secs(),
                    "Failed to register/load Edge node credential; retrying"
                );
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            };

            state.telemetry.set_node_id(cred.node_id.clone());

            let ws_req = match build_ws_request(&hub.url, &cred.node_id, &cred.node_token) {
                Ok(r) => r,
                Err(e) => {
                    warn!(hub = %hub.url, error = %e, "Failed constructing Panel WSS request");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
            };
            match tokio_tungstenite::connect_async(ws_req).await {
                Ok((ws_stream, _)) => {
                    info!(node_id = %cred.node_id, hub = %hub.url, "Connected to VeloGate Panel control WSS");

                    let (mut write, mut read) = ws_stream.split();

                    let hello = NodeToPanelMsg::Hello {
                        node_id: cred.node_id.clone(),
                        name: state.config.node.name.clone(),
                        role: NodeRole::Edge,
                        billing_mode: state.config.node.billing_mode,
                        status: state.current_node_status(),
                        synced_version: state.current_policy_version(),
                        stats: state.runtime_stats(),
                    };
                    if send_compressed_msg(&mut write, &hello).await.is_ok() {
                        backoff = Duration::from_secs(2);

                        // Report any completed/rolled-back host upgrade result left by velogate-updater.
                        if let Some(res) = consume_upgrade_result(&state.config.node.state_dir) {
                            let _ = send_compressed_msg(
                                &mut write,
                                &NodeToPanelMsg::UpgradeProgress { status: res },
                            )
                            .await;
                        }

                        // Replay any rollups buffered during transient Panel disconnect.
                        let mut replay_ok = true;
                        while let Some(mut queued) = pending_rollups.pop_front() {
                            queued.node_id = cred.node_id.clone();
                            let msg = NodeToPanelMsg::Rollup {
                                rollup: queued.clone(),
                            };
                            if send_compressed_msg(&mut write, &msg).await.is_err() {
                                pending_rollups.push_front(queued);
                                replay_ok = false;
                                break;
                            }
                        }

                        if replay_ok {
                            let mut hb_tick = tokio::time::interval(Duration::from_secs(15));
                            let mut rollup_tick =
                                tokio::time::interval(Duration::from_secs(rollup_interval_secs));
                            hb_tick.tick().await;
                            rollup_tick.tick().await;

                            loop {
                                tokio::select! {
                                    _ = hb_tick.tick() => {
                                        if let Some(res) = consume_upgrade_result(&state.config.node.state_dir) {
                                            let _ = send_compressed_msg(
                                                &mut write,
                                                &NodeToPanelMsg::UpgradeProgress { status: res },
                                            )
                                            .await;
                                        }
                                        let hb = NodeToPanelMsg::Heartbeat {
                                            node_id: cred.node_id.clone(),
                                            status: state.current_node_status(),
                                            synced_version: state.current_policy_version(),
                                            stats: state.runtime_stats(),
                                        };
                                        if send_compressed_msg(&mut write, &hb).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(status) = upgrade_rx.recv() => {
                                        let msg = NodeToPanelMsg::UpgradeProgress { status };
                                        if send_compressed_msg(&mut write, &msg).await.is_err() {
                                            break;
                                        }
                                    }
                                    _ = rollup_tick.tick() => {
                                        let (quic_l3, quic_retrans) =
                                            state.pool.load().drain_quic_rollup_deltas();
                                        let rollup = state.telemetry.flush_rollup_with_quic_deltas(
                                            rollup_interval_secs as i64,
                                            quic_l3,
                                            quic_retrans,
                                        );
                                        let msg = NodeToPanelMsg::Rollup {
                                            rollup: rollup.clone(),
                                        };
                                        if send_compressed_msg(&mut write, &msg).await.is_err() {
                                            if pending_rollups.len() >= MAX_PENDING_ROLLUPS {
                                                pending_rollups.pop_front();
                                            }
                                            pending_rollups.push_back(rollup);
                                            break;
                                        }
                                    }
                                    Some(ev) = anomaly_rx.recv() => {
                                        let msg = NodeToPanelMsg::Anomaly { event: ev };
                                        if send_compressed_msg(&mut write, &msg).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(sample) = live_rx.recv() => {
                                        if state.telemetry.is_live_subscribed() {
                                            let msg = NodeToPanelMsg::LiveTrace { sample: Box::new(sample) };
                                            if send_compressed_msg(&mut write, &msg).await.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                    _ = state.shutdown_flush.notified() => {
                                        let (quic_l3, quic_retrans) =
                                            state.pool.load().drain_quic_rollup_deltas();
                                        let rollup = state.telemetry.flush_rollup_with_quic_deltas(
                                            rollup_interval_secs as i64,
                                            quic_l3,
                                            quic_retrans,
                                        );
                                        if rollup.req_count > 0 || rollup.nic_tx_bytes > 0 || quic_l3 > 0 {
                                            let msg = NodeToPanelMsg::Rollup { rollup };
                                            let _ = send_compressed_msg(&mut write, &msg).await;
                                        }
                                        let _ = write.send(Message::Close(None)).await;
                                        state.flush_done.notify_waiters();
                                        return;
                                    }
                                    incoming = read.next() => {
                                        match incoming {
                                            Some(Ok(Message::Text(txt))) => {
                                                if let Ok(cmd) = serde_json::from_str::<PanelToNodeMsg>(&txt) {
                                                    handle_panel_cmd(&state, &mut write, &upgrade_tx, cmd).await;
                                                }
                                            }
                                            Some(Ok(Message::Binary(bin))) => {
                                                if let Some(decoded) = decode_ws_zstd_bounded(&bin)
                                                    && let Ok(cmd) = serde_json::from_slice::<PanelToNodeMsg>(&decoded)
                                                {
                                                    handle_panel_cmd(&state, &mut write, &upgrade_tx, cmd).await;
                                                }
                                            }
                                            Some(Ok(Message::Ping(p))) => {
                                                let _ = write.send(Message::Pong(p)).await;
                                            }
                                            Some(Ok(Message::Close(_))) | None => break,
                                            Some(Err(e)) => {
                                                debug!(error = %e, "Panel WSS read error");
                                                break;
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Always disable live trace streaming when Panel disconnects!
                    state.telemetry.set_live_subscribed(false);
                }
                Err(e) => {
                    warn!(hub = %hub.url, error = %e, "Panel WSS connect failed; retrying");
                }
            }

            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });
}

struct UpgradeGuard(Arc<EdgeState>);
impl Drop for UpgradeGuard {
    fn drop(&mut self) {
        self.0.upgrade_in_progress.store(false, Ordering::Release);
    }
}

async fn handle_panel_cmd<S>(
    state: &Arc<EdgeState>,
    write: &mut S,
    upgrade_tx: &mpsc::Sender<UpgradeStatusPayload>,
    cmd: PanelToNodeMsg,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    match cmd {
        PanelToNodeMsg::ConfigSnapshot { snapshot } => {
            info!(version = snapshot.version, summary = %snapshot.summary, "Applying hot policy snapshot from Panel");
            save_cached_policy(&state.config.node.state_dir, &snapshot);
            state.apply_runtime_policy(snapshot);
        }
        PanelToNodeMsg::NodeAction { action } => {
            info!(action = %action, "Applying node action from Panel");
            state.apply_node_action(&action);
        }
        PanelToNodeMsg::SubscribeLive { enabled, backfill } => {
            debug!(
                enabled,
                backfill, "Panel toggled Live Inspector subscription"
            );
            state.telemetry.set_live_subscribed(enabled);
            if enabled && backfill > 0 {
                let samples = state.telemetry.recent_traces(backfill);
                if !samples.is_empty() {
                    let msg = NodeToPanelMsg::LiveBackfill { samples };
                    let _ = send_compressed_msg(write, &msg).await;
                }
            }
        }
        PanelToNodeMsg::TriggerUpgrade {
            job_id,
            target_version,
        } => {
            if state
                .upgrade_in_progress
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                let _ = upgrade_tx.try_send(UpgradeStatusPayload {
                    job_id,
                    target_version,
                    phase: UpgradePhase::Failed,
                    message: "节点已有升级任务正在执行中，请稍候".into(),
                    ts_ms: now_unix_ms(),
                });
                return;
            }
            let st = Arc::clone(state);
            let tx = upgrade_tx.clone();
            tokio::spawn(async move {
                let _guard = UpgradeGuard(Arc::clone(&st));
                execute_remote_upgrade(st, job_id, target_version, tx).await;
            });
        }
        PanelToNodeMsg::TriggerRollback { job_id } => {
            if state
                .upgrade_in_progress
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                let _ = upgrade_tx.try_send(UpgradeStatusPayload {
                    job_id,
                    target_version: "prev".into(),
                    phase: UpgradePhase::Failed,
                    message: "节点已有升级或回滚任务正在执行中".into(),
                    ts_ms: now_unix_ms(),
                });
                return;
            }
            let st = Arc::clone(state);
            let tx = upgrade_tx.clone();
            tokio::spawn(async move {
                let _guard = UpgradeGuard(Arc::clone(&st));
                execute_remote_rollback(st, job_id, tx).await;
            });
        }
    }
}

/// Serialize `NodeToPanelMsg` and compress with Zstd level 1 into a Binary WSS frame
/// to minimize control-channel egress on expensive OUT-billed lines.
async fn send_compressed_msg<S>(write: &mut S, msg: &NodeToPanelMsg) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    let json = serde_json::to_vec(msg).map_err(|_| ())?;
    let payload = zstd::encode_all(&json[..], 1).unwrap_or(json);
    write
        .send(Message::Binary(Bytes::from(payload)))
        .await
        .map_err(|_| ())
}

async fn ensure_credential(
    state: &EdgeState,
    hub: &EdgeHubConfig,
) -> Option<PersistedNodeCredential> {
    if let Some(tok) = &hub.node_token
        && !tok.trim().is_empty()
    {
        return Some(PersistedNodeCredential {
            node_id: state.config.node.name.clone(),
            node_token: tok.trim().to_string(),
        });
    }

    let path = cred_path(&state.config.node.state_dir);
    if let Ok(raw) = std::fs::read_to_string(&path)
        && let Ok(cred) = serde_json::from_str::<PersistedNodeCredential>(&raw)
        && !cred.node_token.is_empty()
    {
        return Some(cred);
    }

    let bootstrap = hub.bootstrap_token.as_deref()?.trim();
    if bootstrap.is_empty() {
        return None;
    }

    let http_base = hub_http_base(&hub.url);
    let register_url = format!("{http_base}/api/nodes/register");
    let body = serde_json::to_vec(&RegisterNodeRequest {
        bootstrap_token: bootstrap.to_string(),
        name: state.config.node.name.clone(),
        role: NodeRole::Edge,
        billing_mode: state.config.node.billing_mode,
    })
    .ok()?;

    let client = build_origin_client();
    let req = Request::builder()
        .method(Method::POST)
        .uri(&register_url)
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(boxed_full(Bytes::from(body)))
        .ok()?;

    let resp = tokio::time::timeout(Duration::from_secs(10), client.request(req))
        .await
        .ok()?
        .ok()?;
    if resp.status() != StatusCode::OK {
        warn!(status = %resp.status(), url = %register_url, "Node bootstrap registration rejected");
        return None;
    }

    let resp_bytes = resp.into_body().collect().await.ok()?.to_bytes();
    let reg: RegisterNodeResponse = serde_json::from_slice(&resp_bytes).ok()?;
    save_cached_policy(&state.config.node.state_dir, &reg.policy);
    state.apply_runtime_policy(reg.policy);

    let cred = PersistedNodeCredential {
        node_id: reg.node_id,
        node_token: reg.node_token,
    };
    let _ = std::fs::create_dir_all(&state.config.node.state_dir);
    if let Ok(json) = serde_json::to_string_pretty(&cred) {
        let _ = std::fs::write(&path, json);
    }
    info!(node_id = %cred.node_id, "Registered Edge node with Panel and persisted credential");
    Some(cred)
}

fn hub_http_base(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/control/ws")
        .or_else(|| trimmed.strip_suffix("/control"))
        .unwrap_or(trimmed);
    if let Some(rest) = stripped.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = stripped.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        stripped.to_string()
    }
}

fn build_ws_url(url: &str, node_id: &str) -> String {
    let base = hub_http_base(url);
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base
    };
    format!("{ws_base}/control/ws?node_id={node_id}")
}

fn build_ws_request(
    url: &str,
    node_id: &str,
    token: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, String> {
    let ws_url = build_ws_url(url, node_id);
    let mut req = ws_url
        .into_client_request()
        .map_err(|e| format!("invalid ws url: {e}"))?;
    let hv = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|e| format!("invalid bearer token header: {e}"))?;
    req.headers_mut().insert(AUTHORIZATION, hv);
    Ok(req)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rustls_provider_supports_wss_client_builder() {
        ensure_default_rustls_provider();
        assert!(tokio_rustls::rustls::crypto::CryptoProvider::get_default().is_some());
        let req = build_ws_request("https://panel.example.com", "node_1", "tok_1").unwrap();
        assert_eq!(
            req.uri().to_string(),
            "wss://panel.example.com/control/ws?node_id=node_1"
        );
        assert_eq!(
            req.headers()
                .get(AUTHORIZATION)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer tok_1")
        );
    }
}
