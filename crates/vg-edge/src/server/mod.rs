mod compress;
mod forward;
mod pipeline;
mod response;
mod state;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use http::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tracing::{debug, info};
use vg_proto::EdgeConfig;

use crate::control_client::spawn_control_agent;

use self::pipeline::handle_request;

pub use self::state::{ActivePolicy, EdgeMetrics, EdgeState};

pub struct EdgeServer {
    pub local_addr: SocketAddr,
    pub state: Arc<EdgeState>,
    listener: TcpListener,
}

impl EdgeServer {
    pub async fn bind(config: EdgeConfig) -> anyhow::Result<Self> {
        let state = EdgeState::new(config)?;
        state.pool.load().probe_all().await;

        // Background capability refresh, ejected-origin recovery & QUIC UDP auto-recovery loop
        let bg_state = Arc::clone(&state);
        let refresh_secs = state.config.origin.capability_refresh_secs.max(5);
        let tick_secs = refresh_secs.min(15);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(tick_secs));
            ticker.tick().await;
            let mut elapsed_secs = 0u64;
            loop {
                ticker.tick().await;
                elapsed_secs = elapsed_secs.saturating_add(tick_secs);
                let full_refresh = elapsed_secs >= refresh_secs;
                if full_refresh {
                    elapsed_secs = 0;
                }
                let pool = bg_state.pool.load();
                for target in pool.targets() {
                    if full_refresh || !target.is_healthy() || target.is_quic_recovery_due() {
                        let _ = target.probe_once().await;
                    }
                }
            }
        });

        if let Some(hub) = state.config.hub.clone() {
            spawn_control_agent(Arc::clone(&state), hub);
        }

        let listener = TcpListener::bind(&state.config.listen.addr)
            .await
            .with_context(|| format!("failed to bind edge on {}", state.config.listen.addr))?;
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
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> anyhow::Result<()> {
        let pool = self.state.pool.load();
        info!(
            addr = %self.local_addr,
            origins = pool.targets().len(),
            primary_origin = %pool.primary().uri,
            billing_mode = ?self.state.config.node.billing_mode,
            role = ?self.state.config.mode.role,
            "VeloGate Edge listening"
        );

        let mut conn_tasks = tokio::task::JoinSet::new();

        loop {
            let accept_res = tokio::select! {
                _ = &mut shutdown => {
                    // Mark Draining immediately so `/healthz` returns 503, stop accepting new
                    // sockets, drain in-flight requests/SSE streams, and flush final Rollup!
                    self.state
                        .local_draining_override
                        .store(true, std::sync::atomic::Ordering::Release);
                    info!("VeloGate Edge received shutdown signal; draining active requests");
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                    while self.state.metrics.active_inflight.load(std::sync::atomic::Ordering::Acquire) > 0
                        && tokio::time::Instant::now() < deadline
                    {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    if self.state.config.hub.is_some() {
                        let done = self.state.flush_done.notified();
                        self.state.shutdown_flush.notify_waiters();
                        let _ = tokio::time::timeout(Duration::from_secs(2), done).await;
                    }
                    conn_tasks.abort_all();
                    info!("VeloGate Edge graceful drain complete");
                    return Ok(());
                }
                res = self.listener.accept() => res,
            };
            let (stream, peer) = accept_res?;
            let _ = stream.set_nodelay(true);
            let state = Arc::clone(&self.state);

            while conn_tasks.try_join_next().is_some() {}
            conn_tasks.spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let st = Arc::clone(&state);
                    async move { Ok::<_, std::convert::Infallible>(handle_request(st, req).await) }
                });
                let res = http1::Builder::new()
                    .keep_alive(true)
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(30))
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
                if let Err(e) = res {
                    debug!(%peer, error = %e, "Edge client connection closed");
                }
            });
        }
    }
}

pub async fn run_edge(config: EdgeConfig) -> anyhow::Result<()> {
    let server = EdgeServer::bind(config).await?;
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
