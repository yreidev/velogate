use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing::info;
use tracing_subscriber::EnvFilter;
use vg_proto::{EdgeConfig, OriginConfig};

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
        /// Enable embedded Panel control plane & WebUI (M2)
        #[arg(long, default_value_t = false)]
        with_panel: bool,
    },
    /// Run standalone Panel control plane & WebUI (M2)
    Panel {
        /// Path to panel configuration file
        #[arg(short, long)]
        config: Option<PathBuf>,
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
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Commands::Edge { config } => {
            let cfg = EdgeConfig::from_toml_file(&config)?;
            info!(node = %cfg.node.name, listen = %cfg.listen.addr, "Starting VeloGate Edge");
            vg_edge::run_edge(cfg).await?;
        }
        Commands::Origin { config, with_panel } => {
            if with_panel {
                info!("{}", vg_panel::not_yet_implemented());
            }
            let cfg = OriginConfig::from_toml_file(&config)?;
            info!(node = %cfg.node.name, listen = %cfg.origin.listen_addr, "Starting VeloGate Origin");
            vg_origin::run_origin(cfg).await?;
        }
        Commands::Panel { .. } => {
            println!("{}", vg_panel::not_yet_implemented());
        }
        Commands::NginxSnippet {
            port,
            location_regex,
        } => {
            print_nginx_snippet(port, &location_regex);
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
