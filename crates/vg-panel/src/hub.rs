use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use dashmap::DashMap;
use tokio::sync::{broadcast, mpsc};
use vg_proto::{LiveTraceSample, PanelToNodeMsg, RuntimePolicySnapshot};

struct LiveChannel {
    tx: broadcast::Sender<LiveTraceSample>,
    viewers: AtomicUsize,
}

/// Manages active Edge/Origin WSS control channels and on-demand Live Inspector subscriptions.
///
/// Guarantees zero idle live-trace egress: `SubscribeLive { enabled: true }` is sent to an Edge
/// ONLY when at least one WebUI browser viewer is subscribed, and immediately disabled when the
/// last viewer disconnects.
pub struct ControlHub {
    nodes: DashMap<String, mpsc::Sender<PanelToNodeMsg>>,
    live_channels: DashMap<String, Arc<LiveChannel>>,
}

impl ControlHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            nodes: DashMap::new(),
            live_channels: DashMap::new(),
        })
    }

    pub fn register_connection(&self, node_id: &str, tx: mpsc::Sender<PanelToNodeMsg>) {
        self.nodes.insert(node_id.to_string(), tx.clone());
        // If a browser is already watching this node_id, re-arm live streaming immediately on reconnect.
        if let Some(ch) = self.live_channels.get(node_id)
            && ch.viewers.load(Ordering::Acquire) > 0
        {
            let _ = tx.try_send(PanelToNodeMsg::SubscribeLive {
                enabled: true,
                backfill: 50,
            });
        }
    }

    pub fn unregister_connection(&self, node_id: &str) {
        self.nodes.remove(node_id);
    }

    pub fn is_connected(&self, node_id: &str) -> bool {
        self.nodes.contains_key(node_id)
    }

    pub fn broadcast_policy(&self, snapshot: &RuntimePolicySnapshot) -> usize {
        let mut pushed = 0usize;
        for entry in self.nodes.iter() {
            if entry
                .value()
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
        if let Some(tx) = self.nodes.get(node_id) {
            tx.try_send(PanelToNodeMsg::NodeAction {
                action: action.to_string(),
            })
            .is_ok()
        } else {
            false
        }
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
    ) -> (broadcast::Receiver<LiveTraceSample>, LiveViewerGuard) {
        let ch = self
            .live_channels
            .entry(node_id.to_string())
            .or_insert_with(|| {
                let (tx, _) = broadcast::channel(512);
                Arc::new(LiveChannel {
                    tx,
                    viewers: AtomicUsize::new(0),
                })
            })
            .clone();

        let prev = ch.viewers.fetch_add(1, Ordering::AcqRel);
        if prev == 0
            && let Some(node_tx) = self.nodes.get(node_id)
        {
            let _ = node_tx.try_send(PanelToNodeMsg::SubscribeLive {
                enabled: true,
                backfill: 50,
            });
        }

        let rx = ch.tx.subscribe();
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
            nodes: DashMap::new(),
            live_channels: DashMap::new(),
        }
    }
}

pub struct LiveViewerGuard {
    hub: Arc<ControlHub>,
    node_id: String,
}

impl Drop for LiveViewerGuard {
    fn drop(&mut self) {
        if let Some(ch) = self.hub.live_channels.get(&self.node_id) {
            let prev = ch.viewers.fetch_sub(1, Ordering::AcqRel);
            if prev == 1
                && let Some(node_tx) = self.hub.nodes.get(&self.node_id)
            {
                let _ = node_tx.try_send(PanelToNodeMsg::SubscribeLive {
                    enabled: false,
                    backfill: 0,
                });
            }
        }
    }
}
