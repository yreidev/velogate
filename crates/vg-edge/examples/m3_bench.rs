#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{ACCEPT_ENCODING, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use vg_edge::EdgeServer;
use vg_edge::http_client::build_origin_client;
use vg_origin::OriginServer;
use vg_proto::config::{
    EdgeLimitsConfig, EdgeModeConfig, EdgeNodeConfig, EdgeOriginLinkConfig, ListenConfig,
    OriginNodeConfig, OriginServerConfig, ReturnPolicyConfig,
};
use vg_proto::{BillingMode, EdgeConfig, EdgeRole, OriginConfig, OriginTransportMode};
use vg_sse::{BoxedBody, SseError, boxed_full};

const SECRET: &str = "vg-m3-bench-secret";

fn make_shared_system_prompt(bytes_target: usize) -> String {
    let mut s = String::with_capacity(bytes_target + 1024);
    let mut i = 0u64;
    while s.len() < bytes_target {
        let h = i
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        s.push_str(&format!(
            "{{\"tool\":\"tool_{i:04}\",\"schema_hash\":\"{:016x}{:016x}\",\"doc\":\"VeloGate FastCDC shared MCP system tool entry {i}\"}},\n",
            h,
            h.rotate_left(23) ^ 0x517c_c1b7_2722_0a95
        ));
        i += 1;
    }
    s
}

async fn start_sse_bench_gw() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<Incoming>| async move {
                    let path = req.uri().path().to_string();
                    let _ = req.into_body().collect().await;
                    if path == "/v1/sse-burst" {
                        let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, SseError>>(128);
                        tokio::spawn(async move {
                            for i in 0..80 {
                                let msg = format!(
                                    "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"word_{i} \"}}}}\n\n"
                                );
                                let _ = tx.send(Ok(Frame::data(Bytes::from(msg)))).await;
                                if i % 10 == 5 {
                                    let _ = tx
                                        .send(Ok(Frame::data(Bytes::from_static(
                                            b": keep-alive\n\n",
                                        ))))
                                        .await;
                                }
                                tokio::time::sleep(Duration::from_millis(2)).await;
                            }
                            let _ = tx
                                .send(Ok(Frame::data(Bytes::from_static(b"data: [DONE]\n\n"))))
                                .await;
                        });
                        let stream = futures_util::stream::unfold(rx, |mut rx| async {
                            rx.recv().await.map(|item| (item, rx))
                        });
                        let body: BoxedBody = StreamBody::new(stream).boxed();
                        return Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "text/event-stream")
                                .body(body)
                                .unwrap(),
                        );
                    }
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_TYPE, "text/event-stream")
                            .body(boxed_full(Bytes::from_static(b"data: [DONE]\n\n")))
                            .unwrap(),
                    )
                });
                let _ = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    addr
}

#[tokio::main]
async fn main() {
    let gw_addr = start_sse_bench_gw().await;
    let origin_cfg = OriginConfig {
        node: OriginNodeConfig {
            name: "m3-bench-origin".into(),
            data_dir: std::env::temp_dir().join("vg-m3-bench-origin"),
        },
        origin: OriginServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            default_upstream: format!("http://{gw_addr}"),
            shared_secret: SECRET.into(),
            tls_cert_path: None,
            tls_key_path: None,
            base_cache_mb: 256,
            blob_cache_mb: 256,
            chunk_cache_mb: 256,
            quic_listen_addr: Some("127.0.0.1:0".into()),
            max_decompressed_mb: 64,
            decompress_concurrency: 8,
            auth_max_skew_secs: 120,
            request_timeout_secs: 60,
            routes: vec![],
        },
        panel: Default::default(),
    };
    let origin = OriginServer::bind(origin_cfg).await.unwrap();
    let origin_http = origin.local_addr;
    let origin_quic = origin.quic_local_addr.unwrap();
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let client = build_origin_client();
    let shared_sys = make_shared_system_prompt(180 * 1024);

    // =========================================================================
    // Bench 1: 10 Brand-New Sessions Cold-Start FastCDC (180 KiB shared system/tools)
    // =========================================================================
    {
        let edge_cfg = EdgeConfig {
            node: EdgeNodeConfig {
                name: "m3-bench-cdc".into(),
                billing_mode: BillingMode::OutOnly,
                wan_iface: "lo".into(),
                state_dir: std::env::temp_dir().join("vg-m3-bench-edge-cdc"),
            },
            listen: ListenConfig {
                addr: "127.0.0.1:0".into(),
            },
            mode: EdgeModeConfig {
                role: EdgeRole::ServerProxy,
            },
            origin: EdgeOriginLinkConfig {
                url: format!("http://{origin_http}"),
                shared_secret: SECRET.into(),
                id: Some("m3-origin".into()),
                capability_refresh_secs: 60,
                request_timeout_secs: 60,
                transport: OriginTransportMode::OriginLinkQuic,
                quic_addr: Some(origin_quic.to_string()),
                fail_threshold: 2,
                cooldown_secs: 15,
            },
            origins: Vec::new(),
            hub: None,
            limits: EdgeLimitsConfig {
                base_cache_mb: 64,
                fastcdc_enabled: true,
                ..Default::default()
            },
            return_policy: ReturnPolicyConfig::default(),
            upgrade: Default::default(),
        };
        let edge = EdgeServer::bind(edge_cfg).await.unwrap();
        let edge_addr = edge.local_addr;
        let state = Arc::clone(&edge.state);
        tokio::spawn(async move {
            let _ = edge.serve().await;
        });

        let mut cold_turn1_raw = 0u64;
        let mut cold_turn1_wire = 0u64;
        let t0 = Instant::now();
        for s in 0..10 {
            let wire_before = state.metrics.wire_up_bytes.load(Ordering::Relaxed);
            let body = Bytes::from(format!(
                "{{\"system\":[{shared_sys}],\"messages\":[{{\"role\":\"user\",\"content\":\"New session #{s} initial prompt\"}}]}}"
            ));
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("http://{edge_addr}/v1/messages"))
                .header(CONTENT_TYPE, "application/json")
                .header(AUTHORIZATION, "Bearer sk-m3-bench-tenant")
                .header("x-claude-code-session-id", format!("brand-new-sess-{s}"))
                .body(boxed_full(body.clone()))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = resp.into_body().collect().await.unwrap();
            let wire_delta = state.metrics.wire_up_bytes.load(Ordering::Relaxed) - wire_before;
            if s > 0 {
                cold_turn1_raw += body.len() as u64;
                cold_turn1_wire += wire_delta;
            }
        }
        let elapsed = t0.elapsed();
        let ratio = cold_turn1_raw as f64 / cold_turn1_wire.max(1) as f64;
        println!(
            "[M3 Bench 1] 9 Brand-New Sessions Turn-1 Cold-Start over QUIC origin-link + FastCDC:\n  raw={:.2} MiB -> wire={:.2} KiB ({:.1}x, saved {:.2}%) in {:.1} ms",
            cold_turn1_raw as f64 / (1024.0 * 1024.0),
            cold_turn1_wire as f64 / 1024.0,
            ratio,
            (1.0 - cold_turn1_wire as f64 / cold_turn1_raw as f64) * 100.0,
            elapsed.as_secs_f64() * 1000.0
        );
    }

    // =========================================================================
    // Bench 2: SSE Micro-Batching (80 rapid token deltas + heartbeats, 0ms vs 15ms)
    // =========================================================================
    for delay_ms in [0u32, 15u32] {
        let edge_cfg = EdgeConfig {
            node: EdgeNodeConfig {
                name: format!("m3-bench-sse-{delay_ms}"),
                billing_mode: BillingMode::OutOnly,
                wan_iface: "lo".into(),
                state_dir: std::env::temp_dir().join(format!("vg-m3-bench-sse-{delay_ms}")),
            },
            listen: ListenConfig {
                addr: "127.0.0.1:0".into(),
            },
            mode: EdgeModeConfig {
                role: EdgeRole::ServerProxy,
            },
            origin: EdgeOriginLinkConfig {
                url: format!("http://{origin_http}"),
                shared_secret: SECRET.into(),
                id: Some("m3-origin".into()),
                capability_refresh_secs: 60,
                request_timeout_secs: 60,
                transport: OriginTransportMode::Http1,
                quic_addr: None,
                fail_threshold: 2,
                cooldown_secs: 15,
            },
            origins: Vec::new(),
            hub: None,
            limits: EdgeLimitsConfig::default(),
            return_policy: ReturnPolicyConfig {
                sse_batch_max_delay_ms: delay_ms,
                sse_batch_max_bytes: 1536,
                ..Default::default()
            },
            upgrade: Default::default(),
        };
        let edge = EdgeServer::bind(edge_cfg).await.unwrap();
        let edge_addr = edge.local_addr;
        tokio::spawn(async move {
            let _ = edge.serve().await;
        });

        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{edge_addr}/v1/sse-burst"))
            .header(CONTENT_TYPE, "application/json")
            .header(USER_AGENT, "claude-cli/3.0")
            .header(ACCEPT_ENCODING, "gzip")
            .body(boxed_full(Bytes::from_static(b"{\"stream\":true}")))
            .unwrap();
        let resp = client.request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut body = resp.into_body();
        let mut frames = 0usize;
        let mut wire_bytes = 0usize;
        while let Some(res) = body.frame().await {
            if let Ok(frame) = res
                && let Ok(data) = frame.into_data()
            {
                frames += 1;
                wire_bytes += data.len();
            }
        }
        println!(
            "[M3 Bench 2] SSE 80-token burst (gzip:1, batch={}ms): outbound_chunks={}, wire_bytes={} B",
            delay_ms, frames, wire_bytes
        );
    }
}
