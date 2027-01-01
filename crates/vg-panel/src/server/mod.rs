mod alerts;
mod auth;
mod nodes;
mod policies;
mod ws;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::DefaultBodyLimit;
use axum::http::Uri;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use tokio::net::TcpListener;
use tracing::{info, warn};
use vg_proto::PanelConfig;

use crate::assets::serve_static;
use crate::db::now_ms;

use self::alerts::{
    api_clear_alert_events, api_create_alert_channel, api_delete_alert_channel,
    api_get_alert_rules, api_list_alert_channels, api_list_alert_events, api_put_alert_rules,
    api_test_alert_channel, api_update_alert_channel,
};
use self::auth::{
    MAX_AVATAR_UPLOAD_BYTES, api_change_password, api_delete_avatar, api_get_avatar, api_login,
    api_logout, api_me, api_update_profile, api_upload_avatar,
};
use self::nodes::{
    api_anomalies, api_create_bootstrap, api_delete_node, api_node_action, api_node_register,
    api_node_rollback, api_node_upgrade, api_nodes_list, api_overview, api_prometheus_metrics,
    api_releases_latest, api_system_rollback, api_system_upgrade, api_update_node_meta,
};
use self::policies::{
    api_delete_key_override, api_get_policies, api_put_policies, api_rollback_policy,
    api_upsert_key_override,
};
use self::ws::{control_ws_handler, live_ws_handler};

pub use self::auth::PanelState;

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
        let (_tx, rx) = tokio::sync::oneshot::channel::<()>();
        self.serve_until(rx).await
    }

    pub async fn serve_until(
        self,
        shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> anyhow::Result<()> {
        // Spawn periodic SQLite WAL maintenance (hourly downsampling >7d + retention pruning).
        let maint_db = Arc::clone(&self.state.db);
        let maint_handle = tokio::spawn(async move {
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

        let db_for_checkpoint = Arc::clone(&self.state.db);
        let app = build_router(Arc::clone(&self.state));
        info!(addr = %self.local_addr, "VeloGate Panel listening");
        axum::serve(
            self.listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown.await;
            info!("VeloGate Panel received shutdown signal; draining active requests");
        })
        .await?;
        maint_handle.abort();
        let _ = tokio::task::spawn_blocking(move || db_for_checkpoint.checkpoint_wal()).await;
        info!("VeloGate Panel SQLite WAL checkpointed; shutdown complete");
        Ok(())
    }
}

pub async fn run_panel(data_dir: PathBuf, config: PanelConfig) -> anyhow::Result<()> {
    let server = PanelServer::bind(data_dir, config).await?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = sigterm.recv() => {},
                    _ = tokio::signal::ctrl_c() => {},
                }
                let _ = tx.send(());
                return;
            }
        }
        let _ = tokio::signal::ctrl_c().await;
        let _ = tx.send(());
    });
    server.serve_until(rx).await
}

pub fn build_router(state: Arc<PanelState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(api_prometheus_metrics))
        .route("/api/auth/login", post(api_login))
        .route("/api/auth/logout", post(api_logout))
        .route("/api/auth/me", get(api_me))
        .route("/api/auth/profile", patch(api_update_profile))
        .route(
            "/api/auth/avatar",
            get(api_get_avatar)
                .post(api_upload_avatar)
                .delete(api_delete_avatar)
                .layer(DefaultBodyLimit::max(MAX_AVATAR_UPLOAD_BYTES)),
        )
        .route("/api/auth/change-password", post(api_change_password))
        .route("/api/nodes/register", post(api_node_register))
        .route("/control/ws", get(control_ws_handler))
        .route("/api/overview", get(api_overview))
        .route("/api/nodes", get(api_nodes_list))
        .route(
            "/api/nodes/{id}",
            patch(api_update_node_meta).delete(api_delete_node),
        )
        .route("/api/nodes/bootstrap-token", post(api_create_bootstrap))
        .route("/api/nodes/{id}/action", post(api_node_action))
        .route("/api/nodes/{id}/upgrade", post(api_node_upgrade))
        .route("/api/nodes/{id}/rollback", post(api_node_rollback))
        .route("/api/releases/latest", get(api_releases_latest))
        .route("/api/system/upgrade", post(api_system_upgrade))
        .route("/api/system/rollback", post(api_system_rollback))
        .route(
            "/api/alerts/channels",
            get(api_list_alert_channels).post(api_create_alert_channel),
        )
        .route(
            "/api/alerts/channels/{id}",
            put(api_update_alert_channel).delete(api_delete_alert_channel),
        )
        .route(
            "/api/alerts/channels/{id}/test",
            post(api_test_alert_channel),
        )
        .route(
            "/api/alerts/rules",
            get(api_get_alert_rules).put(api_put_alert_rules),
        )
        .route(
            "/api/alerts/events",
            get(api_list_alert_events).delete(api_clear_alert_events),
        )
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
