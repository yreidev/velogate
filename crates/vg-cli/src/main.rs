mod doctor;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing::info;
use tracing_subscriber::EnvFilter;
use vg_proto::{
    EdgeConfig, OriginConfig, PanelConfig, PanelStandaloneConfig, edge_config_schema_json,
    origin_config_schema_json, panel_config_schema_json,
};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Debug, Parser)]
#[command(
    name = "velogate",
    version,
    about = "Dual-end lossless bandwidth & transport optimization engine for AI API gateways"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run VeloGate Edge bypass proxy or local agent sender
    Edge {
        /// Path to edge.toml configuration file
        #[arg(short, long, env = "VG_EDGE_CONFIG")]
        config: PathBuf,
    },
    /// Run VeloGate Origin decode/verify/forward server
    Origin {
        /// Path to origin.toml configuration file
        #[arg(short, long, env = "VG_ORIGIN_CONFIG")]
        config: PathBuf,
        /// Enable embedded Panel control plane & WebUI
        #[arg(long, default_value_t = false)]
        with_panel: bool,
    },
    /// Run standalone Panel control plane & WebUI
    Panel {
        /// Path to panel.toml configuration file (optional; falls back to CLI flags)
        #[arg(short, long, env = "VG_PANEL_CONFIG")]
        config: Option<PathBuf>,
        /// Listen address when running without panel.toml
        #[arg(long, default_value = "127.0.0.1:9090")]
        listen: String,
        /// SQLite data directory when running without panel.toml
        #[arg(long, default_value = "/var/lib/velogate-hub")]
        data_dir: PathBuf,
        /// Initial admin password (only used on first boot)
        #[arg(long, env = "VG_PANEL_ADMIN_PASSWORD")]
        admin_password: Option<String>,
    },
    /// Run host kernel and network stack health diagnostics (BBR/fq/nofile/buffers)
    Doctor {
        /// Emit machine-readable JSON diagnostics
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Print battle-tested Nginx golden configuration snippet for Edge integration
    NginxSnippet {
        /// Active Edge loopback port (default: 18080; A/B standby uses 18081)
        #[arg(long, default_value_t = 18080)]
        port: u16,
        /// Location regex matching AI API routes
        #[arg(long, default_value = "^/(v1|v1beta)(/|$)")]
        location_regex: String,
    },
    /// Emit JSON Schema for TOML config files (edge | origin | panel)
    Schema {
        /// Config target (`edge`, `origin`, or `panel`)
        #[arg(long, default_value = "edge")]
        target: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Install aws-lc-rs as the process-wide rustls CryptoProvider before any TLS/WSS client
    // (required when transitive crates enable both `aws-lc-rs` and `ring` features).
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Commands::Edge { config } => {
            let cfg = EdgeConfig::from_toml_file(&config)?;
            info!(node = %cfg.node.name, listen = %cfg.listen.addr, "Starting VeloGate Edge");
            vg_edge::run_edge(cfg).await?;
        }
        Commands::Origin { config, with_panel } => {
            let cfg = OriginConfig::from_toml_file(&config)?;
            let run_embedded_panel = with_panel || cfg.panel.enabled;
            info!(
                node = %cfg.node.name,
                listen = %cfg.origin.listen_addr,
                with_panel = run_embedded_panel,
                "Starting VeloGate Origin"
            );
            if run_embedded_panel {
                let data_dir = cfg.node.data_dir.clone();
                let mut panel_cfg = cfg.panel.clone();
                if panel_cfg.origin_shared_secret.is_none() {
                    panel_cfg.origin_shared_secret = Some(cfg.origin.shared_secret.clone());
                }
                let origin_srv = vg_origin::OriginServer::bind(cfg).await?;
                let panel_srv = vg_panel::PanelServer::bind(data_dir, panel_cfg).await?;
                let (origin_tx, origin_rx) = tokio::sync::oneshot::channel::<()>();
                let (panel_tx, panel_rx) = tokio::sync::oneshot::channel::<()>();
                tokio::spawn(async move {
                    #[cfg(unix)]
                    {
                        use tokio::signal::unix::{SignalKind, signal};
                        if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                            tokio::select! {
                                _ = sigterm.recv() => {},
                                _ = tokio::signal::ctrl_c() => {},
                            }
                            let _ = origin_tx.send(());
                            let _ = panel_tx.send(());
                            return;
                        }
                    }
                    let _ = tokio::signal::ctrl_c().await;
                    let _ = origin_tx.send(());
                    let _ = panel_tx.send(());
                });
                tokio::try_join!(
                    origin_srv.serve_until(origin_rx),
                    panel_srv.serve_until(panel_rx),
                )?;
            } else {
                vg_origin::run_origin(cfg).await?;
            }
        }
        Commands::Panel {
            config,
            listen,
            data_dir,
            admin_password,
        } => {
            let (dir, panel_cfg) = if let Some(path) = config {
                let sc = PanelStandaloneConfig::from_toml_file(&path)?;
                (sc.data_dir, sc.panel)
            } else {
                (
                    data_dir,
                    PanelConfig {
                        enabled: true,
                        listen_addr: listen,
                        admin_password,
                        ..Default::default()
                    },
                )
            };
            info!(listen = %panel_cfg.listen_addr, data_dir = %dir.display(), "Starting VeloGate Panel");
            vg_panel::run_panel(dir, panel_cfg).await?;
        }
        Commands::Doctor { json } => {
            doctor::run_doctor(json)?;
        }
        Commands::NginxSnippet {
            port,
            location_regex,
        } => {
            print_nginx_snippet(port, &location_regex);
        }
        Commands::Schema { target } => {
            let json = match target.as_str() {
                "edge" => edge_config_schema_json()?,
                "origin" => origin_config_schema_json()?,
                "panel" => panel_config_schema_json()?,
                other => {
                    anyhow::bail!("unknown schema target '{other}'; expected edge|origin|panel")
                }
            };
            println!("{json}");
        }
    }

    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,hyper=warn,rustls=warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}

fn print_nginx_snippet(port: u16, location_regex: &str) {
    let standby = if port == 18080 { 18081 } else { 18080 };
    println!(
        r#"upstream velogate_edge {{
    # A/B 零中断热升级：拉起备用槽 {standby} 并检查 /healthz 后切换此处端口再 `nginx -s reload`
    server 127.0.0.1:{port};
    keepalive 128;
}}

location ~ {location_regex} {{
    proxy_pass http://velogate_edge;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;

    # 显式关闭缓冲、gzip、缓存与错误重试（防止面板全局配置缓存响应或重试 POST 导致双倍扣费）
    proxy_buffering off;
    proxy_cache off;
    proxy_next_upstream off;
    gzip off;

    # 放大上传缓冲避免 HTTP/2 默认 64KB 窗口拖慢大包上传
    proxy_request_buffering on;
    client_body_buffer_size 8m;
    client_max_body_size 100m;

    # 长推理与长 SSE 流式超时
    proxy_read_timeout 900s;
    proxy_send_timeout 900s;
}}"#
    );
}
