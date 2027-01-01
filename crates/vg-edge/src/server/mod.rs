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

        // Background capability refresh & ejected-origin health recovery loop
        let bg_state = Arc::clone(&state);
        let refresh_secs = state.config.origin.capability_refresh_secs.max(5);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(refresh_secs));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let pool = bg_state.pool.load();
                for target in pool.targets() {
                    let _ = target.probe_once().await;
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
        let pool = self.state.pool.load();
        info!(
            addr = %self.local_addr,
            origins = pool.targets().len(),
            primary_origin = %pool.primary().uri,
            billing_mode = ?self.state.config.node.billing_mode,
            role = ?self.state.config.mode.role,
            "VeloGate Edge listening"
        );

        loop {
            let (stream, peer) = self.listener.accept().await?;
            let _ = stream.set_nodelay(true);
            let state = Arc::clone(&self.state);

            tokio::spawn(async move {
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
    server.serve().await
}
