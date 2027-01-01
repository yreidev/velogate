#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use vg_edge::EdgeServer;
use vg_edge::http_client::build_origin_client;
use vg_origin::OriginServer;
use vg_proto::config::{
    EdgeLimitsConfig, EdgeModeConfig, EdgeNodeConfig, EdgeOriginLinkConfig, ListenConfig,
    OriginNodeConfig, OriginServerConfig, ReturnPolicyConfig,
};
use vg_proto::{BillingMode, EdgeConfig, EdgeRole, OriginConfig};
use vg_sse::boxed_full;

const SECRET: &str = "vg-bench-secret";

fn pseudo_base64(len: usize, seed: u64, escaped_slash: bool) -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(len + 1024);
    let mut st = seed;
    while s.len() < len {
        st = st
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let ch = ALPHA[((st >> 32) as usize) & 63];
        if escaped_slash && ch == b'/' {
            s.push_str("\\/");
        } else {
            s.push(ch as char);
        }
    }
    s
}

async fn start_noop_gw() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<Incoming>| async move {
                    let _ = req.into_body().collect().await;
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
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

async fn start_pair(
    gw_addr: std::net::SocketAddr,
    edge_base_cache_mb: usize,
) -> (std::net::SocketAddr, Arc<vg_edge::EdgeState>) {
    let origin_cfg = OriginConfig {
        node: OriginNodeConfig {
            name: "bench-origin".into(),
            data_dir: std::env::temp_dir().join("vg-bench-origin"),
        },
        origin: OriginServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            default_upstream: format!("http://{gw_addr}"),
            shared_secret: SECRET.into(),
            tls_cert_path: None,
            tls_key_path: None,
            base_cache_mb: 512,
            blob_cache_mb: 512,
            chunk_cache_mb: 256,
            quic_listen_addr: None,
            max_decompressed_mb: 64,
            decompress_concurrency: 8,
            auth_max_skew_secs: 120,
            request_timeout_secs: 60,
            routes: vec![],
        },
        panel: Default::default(),
    };
    let origin = OriginServer::bind(origin_cfg).await.unwrap();
    let origin_addr = origin.local_addr;
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "bench-edge".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-bench-edge"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_addr}"),
            shared_secret: SECRET.into(),
            id: Some("bench-origin".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 60,
            transport: Default::default(),
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig {
            base_cache_mb: edge_base_cache_mb,
            compress_concurrency: 4,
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
    (edge_addr, state)
}

#[tokio::main]
async fn main() {
    let gw_addr = start_noop_gw().await;

    // =========================================================================
    // Bench 1: 40-turn Pure-Text Coding Agent (256 KiB base, +4 KiB / turn)
    // =========================================================================
    {
        let (edge_addr, state) = start_pair(gw_addr, 128).await;
        let client = build_origin_client();
        let mut ctx = String::with_capacity(512 * 1024);
        let mut i = 0usize;
        while ctx.len() < 256 * 1024 {
            ctx.push_str(&format!(
                "{{\"role\":\"assistant\",\"content\":\"code_block_{i}: fn handler_{i}(x: u64) -> u64 {{ x.wrapping_mul(0x{i:04x}) }}\"}}\n"
            ));
            i += 1;
        }

        let mut latencies_ms = Vec::with_capacity(40);
        let mut last_turn_wire = 0u64;
        let mut last_turn_raw = 0u64;

        for turn in 0..40 {
            let start_wire = state.metrics.wire_up_bytes.load(Ordering::Relaxed);
            for j in 0..45 {
                ctx.push_str(&format!(
                    "{{\"role\":\"tool\",\"content\":\"turn {turn} step {j} diff output line with realistic tokens and symbols\"}}\n"
                ));
            }
            let body = Bytes::from(ctx.clone());
            last_turn_raw = body.len() as u64;

            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("http://{edge_addr}/v1/messages"))
                .header(CONTENT_TYPE, "application/json")
                .header(AUTHORIZATION, "Bearer sk-bench-text")
                .header("x-claude-code-session-id", "coding-agent-40t")
                .body(boxed_full(body))
                .unwrap();
            let t0 = Instant::now();
            let resp = client.request(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = resp.into_body().collect().await.unwrap();
            latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            last_turn_wire = state.metrics.wire_up_bytes.load(Ordering::Relaxed) - start_wire;
        }

        latencies_ms.sort_by(|a, b| a.total_cmp(b));
        let p50 = latencies_ms[latencies_ms.len() / 2];
        let p95 = latencies_ms[(latencies_ms.len() * 95) / 100];
        let raw = state.metrics.raw_up_bytes.load(Ordering::Relaxed);
        let wire = state.metrics.wire_up_bytes.load(Ordering::Relaxed);
        let ratio = raw as f64 / wire.max(1) as f64;
        let saved_pct = (1.0 - wire as f64 / raw as f64) * 100.0;

        println!("=== Bench 1: 40-Turn Coding Agent (256 KiB + 4 KiB/turn) ===");
        println!(
            "  Total raw: {:.2} MiB -> wire: {:.2} KiB ({ratio:.1}x, saved {saved_pct:.2}%)",
            raw as f64 / (1024.0 * 1024.0),
            wire as f64 / 1024.0
        );
        println!(
            "  Turn 40: {:.1} KiB -> {} B ({:.1}x)",
            last_turn_raw as f64 / 1024.0,
            last_turn_wire,
            last_turn_raw as f64 / last_turn_wire.max(1) as f64
        );
        println!(
            "  Delta hits: {}/39, 409 retries: {}, Latency p50={p50:.2}ms p95={p95:.2}ms",
            state.metrics.delta_hits.load(Ordering::Relaxed),
            state.metrics.retry_409_total.load(Ordering::Relaxed)
        );
    }

    // =========================================================================
    // Bench 2: 20-Turn Multimodal Agent (3x 1.5 MiB Base64 attachments)
    // =========================================================================
    {
        let (edge_addr, state) = start_pair(gw_addr, 128).await;
        let client = build_origin_client();
        let img1 = pseudo_base64(1_500_000, 101, true);
        let img2 = pseudo_base64(1_500_000, 202, false);
        let img3 = pseudo_base64(1_500_000, 303, true);

        let mut msgs = Vec::new();
        let mut steady_wire_total = 0u64;
        let mut steady_raw_total = 0u64;

        for turn in 0..20 {
            if turn == 0 {
                msgs.push(format!(
                    r#"{{"role":"user","img":"data:image\/png;base64,{img1}"}}"#
                ));
            } else if turn == 4 {
                msgs.push(format!(r#"{{"role":"user","img":"{img2}"}}"#));
            } else if turn == 9 {
                msgs.push(format!(
                    r#"{{"role":"user","img":"data:image\/jpeg;base64,{img3}"}}"#
                ));
            }
            msgs.push(format!(
                r#"{{"role":"user","text":"multimodal turn {turn}: analyze UI layout diff and write rust patch #{turn}"}}"#
            ));
            let body = Bytes::from(format!("{{\"messages\":[{}]}}", msgs.join(",")));
            let body_len = body.len() as u64;
            let before_wire = state.metrics.wire_up_bytes.load(Ordering::Relaxed);

            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("http://{edge_addr}/v1/messages"))
                .header(CONTENT_TYPE, "application/json")
                .header(AUTHORIZATION, "Bearer sk-bench-mm")
                .header("x-session-id", "mm-20t")
                .body(boxed_full(body))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = resp.into_body().collect().await.unwrap();

            let turn_wire = state.metrics.wire_up_bytes.load(Ordering::Relaxed) - before_wire;
            if !matches!(turn, 0 | 4 | 9) {
                steady_raw_total += body_len;
                steady_wire_total += turn_wire;
            }
        }

        let raw = state.metrics.raw_up_bytes.load(Ordering::Relaxed);
        let wire = state.metrics.wire_up_bytes.load(Ordering::Relaxed);
        println!("\n=== Bench 2: 20-Turn Multimodal Agent (3x 1.5 MiB Images) ===");
        println!(
            "  Total raw: {:.2} MiB -> wire: {:.2} MiB ({:.1}x overall incl. first uploads)",
            raw as f64 / (1024.0 * 1024.0),
            wire as f64 / (1024.0 * 1024.0),
            raw as f64 / wire.max(1) as f64
        );
        println!(
            "  Steady-state (17 cached-image turns): {:.2} MiB -> {:.2} KiB ({:.0}x!!)",
            steady_raw_total as f64 / (1024.0 * 1024.0),
            steady_wire_total as f64 / 1024.0,
            steady_raw_total as f64 / steady_wire_total.max(1) as f64
        );
        println!(
            "  Edge BaseCache LZ4 weighted RAM: {:.1} KiB (zero image plaintext on Edge!)",
            state.base_cache.weighted_size() as f64 / 1024.0
        );
    }

    // =========================================================================
    // Bench 3: 500 Distinct Concurrent Tenant Sessions (128 KiB each = 64 MiB raw)
    // =========================================================================
    {
        let (edge_addr, state) = start_pair(gw_addr, 32).await;
        let client = build_origin_client();
        let shared_template: String = (0..1800)
            .map(|i| format!("line_{i:04}: structured json prompt history content for agent; "))
            .collect();

        // Wave 1: 500 distinct tenants x 128 KiB -> primes Edge LZ4 BaseCache
        let mut handles = Vec::with_capacity(500);
        for tid in 0..500usize {
            let client = client.clone();
            let tpl = shared_template.clone();
            handles.push(tokio::spawn(async move {
                let b1 = Bytes::from(format!(r#"{{"tenant":{tid},"body":"{tpl}","turn":1}}"#));
                let mut h = HeaderMap::new();
                h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                h.insert(
                    AUTHORIZATION,
                    HeaderValue::from_str(&format!("Bearer sk-tenant-{tid}")).unwrap(),
                );
                h.insert(
                    "x-session-id",
                    HeaderValue::from_str(&format!("sess-{tid}")).unwrap(),
                );

                let mut req1 = Request::builder()
                    .method(Method::POST)
                    .uri(format!("http://{edge_addr}/v1/messages"))
                    .body(boxed_full(b1))
                    .unwrap();
                *req1.headers_mut() = h.clone();
                let r1 = client.request(req1).await.unwrap();
                assert_eq!(r1.status(), StatusCode::OK);
                let _ = r1.into_body().collect().await.unwrap();

                let b2 = Bytes::from(format!(
                    r#"{{"tenant":{tid},"body":"{tpl}","turn":2,"extra":"second turn prompt"}}"#
                ));
                let mut req2 = Request::builder()
                    .method(Method::POST)
                    .uri(format!("http://{edge_addr}/v1/messages"))
                    .body(boxed_full(b2))
                    .unwrap();
                *req2.headers_mut() = h;
                let r2 = client.request(req2).await.unwrap();
                assert_eq!(r2.status(), StatusCode::OK);
                let _ = r2.into_body().collect().await.unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let raw_bases_mb = (500.0 * 2.0 * shared_template.len() as f64) / (1024.0 * 1024.0);
        let lz4_mb = state.base_cache.weighted_size() as f64 / (1024.0 * 1024.0);
        println!("\n=== Bench 3: 500 Concurrent Tenant Sessions (32 MiB Edge BaseCache Cap) ===");
        println!(
            "  Delta hits: {}/500, 409 retries: {}, queue bypasses: {}",
            state.metrics.delta_hits.load(Ordering::Relaxed),
            state.metrics.retry_409_total.load(Ordering::Relaxed),
            state.metrics.queue_bypass_total.load(Ordering::Relaxed)
        );
        println!(
            "  Raw skeletons (~{raw_bases_mb:.1} MiB) -> LZ4 BaseCache weighted RAM: {lz4_mb:.2} MiB ({:.1}x RAM savings!)",
            raw_bases_mb / lz4_mb.max(0.01)
        );
    }
}
