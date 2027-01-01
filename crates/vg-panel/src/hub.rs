use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use dashmap::DashMap;
use tokio::sync::{broadcast, mpsc};
use vg_proto::{LiveTraceSample, PanelToNodeMsg, RuntimePolicySnapshot, UpgradeStatusPayload};

struct LiveChannel {
    tx: broadcast::Sender<LiveTraceSample>,
    viewers: AtomicUsize,
}

struct NodeConn {
    conn_id: u64,
    tx: mpsc::Sender<PanelToNodeMsg>,
}

/// Manages active Edge/Origin WSS control channels and on-demand Live Inspector subscriptions.
///
/// Guarantees zero idle live-trace egress: `SubscribeLive { enabled: true }` is sent to an Edge
/// ONLY when at least one WebUI browser viewer is subscribed, and immediately disabled when the
/// last viewer disconnects. Each connection receives a monotonic `conn_id` so A/B slot switches
/// never let a draining old slot evict the newly connected active slot.
pub struct ControlHub {
    next_conn_id: AtomicU64,
    nodes: DashMap<String, NodeConn>,
    live_channels: DashMap<String, Arc<LiveChannel>>,
    upgrade_statuses: DashMap<String, UpgradeStatusPayload>,
}

impl ControlHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            next_conn_id: AtomicU64::new(1),
            nodes: DashMap::new(),
            live_channels: DashMap::new(),
            upgrade_statuses: DashMap::new(),
        })
    }

    pub fn register_connection(&self, node_id: &str, tx: mpsc::Sender<PanelToNodeMsg>) -> u64 {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::AcqRel);
        self.nodes.insert(
            node_id.to_string(),
            NodeConn {
                conn_id,
                tx: tx.clone(),
            },
        );
        // If a browser is already watching this node_id, re-arm live streaming immediately on reconnect.
        if let Some(ch) = self.live_channels.get(node_id)
            && ch.viewers.load(Ordering::Acquire) > 0
        {
            let _ = tx.try_send(PanelToNodeMsg::SubscribeLive {
                enabled: true,
                backfill: 50,
            });
        }
        conn_id
    }

    /// Unregister only if `conn_id` still matches the active slot for `node_id`.
    /// Returns `true` when this node truly went offline (not superseded by an A/B standby slot).
    pub fn unregister_connection(&self, node_id: &str, conn_id: u64) -> bool {
        self.nodes
            .remove_if(node_id, |_, v| v.conn_id == conn_id)
            .is_some()
    }

    pub fn is_connected(&self, node_id: &str) -> bool {
        self.nodes.contains_key(node_id)
    }

    pub fn broadcast_policy(&self, snapshot: &RuntimePolicySnapshot) -> usize {
        let mut pushed = 0usize;
        for entry in self.nodes.iter() {
            if entry
                .value()
                .tx
                .try_send(PanelToNodeMsg::ConfigSnapshot {
                    snapshot: snapshot.clone(),
                })
                .is_ok()
            {
                pushed += 1;
            }
        }
        pushed
    }

    pub fn send_node_action(&self, node_id: &str, action: &str) -> bool {
        if let Some(conn) = self.nodes.get(node_id) {
            conn.tx
                .try_send(PanelToNodeMsg::NodeAction {
                    action: action.to_string(),
                })
                .is_ok()
        } else {
            false
        }
    }

    pub fn send_node_upgrade(&self, node_id: &str, job_id: String, target_version: String) -> bool {
        if let Some(conn) = self.nodes.get(node_id) {
            conn.tx
                .try_send(PanelToNodeMsg::TriggerUpgrade {
                    job_id,
                    target_version,
                })
                .is_ok()
        } else {
            false
        }
    }

    pub fn send_node_rollback(&self, node_id: &str, job_id: String) -> bool {
        if let Some(conn) = self.nodes.get(node_id) {
            conn.tx
                .try_send(PanelToNodeMsg::TriggerRollback { job_id })
                .is_ok()
        } else {
            false
        }
    }

    pub fn set_upgrade_status(&self, node_id: &str, status: UpgradeStatusPayload) {
        self.upgrade_statuses.insert(node_id.to_string(), status);
    }

    pub fn get_upgrade_status(&self, node_id: &str) -> Option<UpgradeStatusPayload> {
        self.upgrade_statuses.get(node_id).map(|v| v.clone())
    }

    pub fn publish_live_trace(&self, node_id: &str, sample: LiveTraceSample) {
        if let Some(ch) = self.live_channels.get(node_id) {
            let _ = ch.tx.send(sample);
        }
    }

    /// Subscribe a browser Live Inspector client to a specific node.
    /// Returns a receiver + RAII guard that auto-unsubscribes the Edge when the last viewer leaves.
    pub fn subscribe_viewer(
        self: &Arc<Self>,
        node_id: &str,
        backfill: usize,
    ) -> (broadcast::Receiver<LiveTraceSample>, LiveViewerGuard) {
        let ch = self
            .live_channels
            .entry(node_id.to_string())
            .or_insert_with(|| {
                let (tx, _) = broadcast::channel(4096);
                Arc::new(LiveChannel {
                    tx,
                    viewers: AtomicUsize::new(0),
                })
            })
            .clone();

        // Subscribe BEFORE asking Edge for backfill so fast LAN/loopback responses are never dropped.
        let rx = ch.tx.subscribe();
        ch.viewers.fetch_add(1, Ordering::AcqRel);
        if let Some(node_conn) = self.nodes.get(node_id) {
            let _ = node_conn.tx.try_send(PanelToNodeMsg::SubscribeLive {
                enabled: true,
                backfill: backfill.clamp(1, 2000),
            });
        }

        let guard = LiveViewerGuard {
            hub: Arc::clone(self),
            node_id: node_id.to_string(),
        };
        (rx, guard)
    }
}

impl Default for ControlHub {
    fn default() -> Self {
        Self {
            next_conn_id: AtomicU64::new(1),
            nodes: DashMap::new(),
            live_channels: DashMap::new(),
            upgrade_statuses: DashMap::new(),
        }
    }
}

pub struct LiveViewerGuard {
    hub: Arc<ControlHub>,
    node_id: String,
}

impl Drop for LiveViewerGuard {
    fn drop(&mut self) {
        let mut should_prune = false;
        if let Some(ch) = self.hub.live_channels.get(&self.node_id) {
            let prev = ch.viewers.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                should_prune = true;
                if let Some(node_conn) = self.hub.nodes.get(&self.node_id) {
                    let _ = node_conn.tx.try_send(PanelToNodeMsg::SubscribeLive {
                        enabled: false,
                        backfill: 0,
                    });
                }
            }
        }
        if should_prune {
            self.hub
                .live_channels
                .remove_if(&self.node_id, |_, c| c.viewers.load(Ordering::Acquire) == 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ab_slot_switch_old_disconnect_does_not_evict_new_slot() {
        let hub = ControlHub::new();
        let (tx_old, _rx_old) = mpsc::channel(8);
        let (tx_new, mut rx_new) = mpsc::channel(8);

        let conn_old = hub.register_connection("node_ab", tx_old);
        let conn_new = hub.register_connection("node_ab", tx_new);
        assert_ne!(conn_old, conn_new);

        // Old draining slot exits 15s later: must NOT remove or mark offline the new active slot!
        assert!(!hub.unregister_connection("node_ab", conn_old));
        assert!(hub.is_connected("node_ab"));

        let pushed = hub.broadcast_policy(&RuntimePolicySnapshot::default());
        assert_eq!(pushed, 1);
        assert!(matches!(
            rx_new.try_recv(),
            Ok(PanelToNodeMsg::ConfigSnapshot { .. })
        ));

        // Only disconnecting the actual active slot marks the node offline.
        assert!(hub.unregister_connection("node_ab", conn_new));
        assert!(!hub.is_connected("node_ab"));
    }
}
