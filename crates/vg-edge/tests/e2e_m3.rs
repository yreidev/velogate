#![allow(clippy::unwrap_used)]

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::header::{ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, USER_AGENT};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use vg_edge::EdgeServer;
use vg_edge::http_client::build_origin_client;
use vg_origin::OriginServer;
use vg_proto::config::{
    EdgeLimitsConfig, EdgeModeConfig, EdgeNodeConfig, EdgeOriginLinkConfig, ListenConfig,
    OriginNodeConfig, OriginServerConfig, ReturnPolicyConfig,
};
use vg_proto::{
    BillingMode, EdgeConfig, EdgeRole, OriginConfig, OriginEndpointConfig, OriginTransportMode,
};
use vg_sse::{BoxedBody, SseError, boxed_full};

const SECRET: &str = "vg-m3-e2e-secret-9876543210";

async fn start_echo_gw(recorded: Arc<Mutex<Vec<Bytes>>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&recorded);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let rec = Arc::clone(&rec);
                    async move {
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        rec.lock().push(body.clone());
                        let sse = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"M3 verified ok\"}}\n\ndata: [DONE]\n\n";
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "text/event-stream")
                                .body(boxed_full(Bytes::from_static(sse)))
                                .unwrap(),
                        )
                    }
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

async fn start_bursty_sse_gw() -> SocketAddr {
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
                    let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, SseError>>(64);
                    tokio::spawn(async move {
                        let _ = tx
                            .send(Ok(Frame::data(Bytes::from_static(
                                b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n",
                            ))))
                            .await;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        for i in 0..12 {
                            let msg = format!(
                                "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"tok-{i} \"}}}}\n\n"
                            );
                            let _ = tx.send(Ok(Frame::data(Bytes::from(msg)))).await;
                        }
                        for _ in 0..4 {
                            let _ = tx
                                .send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n"))))
                                .await;
                        }
                        tokio::time::sleep(Duration::from_millis(35)).await;
                        let _ = tx
                            .send(Ok(Frame::data(Bytes::from_static(b"data: [DONE]\n\n"))))
                            .await;
                    });
                    let stream = futures_util::stream::unfold(rx, |mut rx| async {
                        rx.recv().await.map(|item| (item, rx))
                    });
                    let body: BoxedBody = StreamBody::new(stream).boxed();
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_TYPE, "text/event-stream")
                            .body(body)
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

fn make_origin_cfg(gw_addr: SocketAddr, with_quic: bool) -> OriginConfig {
    OriginConfig {
        node: OriginNodeConfig {
            name: "origin-m3".into(),
            data_dir: std::env::temp_dir().join("vg-m3-origin"),
        },
        origin: OriginServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            default_upstream: format!("http://{gw_addr}"),
            shared_secret: SECRET.into(),
            tls_cert_path: None,
            tls_key_path: None,
            base_cache_mb: 32,
            blob_cache_mb: 32,
            chunk_cache_mb: 32,
            quic_listen_addr: with_quic.then(|| "127.0.0.1:0".into()),
            max_decompressed_mb: 32,
            decompress_concurrency: 4,
            auth_max_skew_secs: 120,
            request_timeout_secs: 30,
            routes: vec![],
        },
        panel: Default::default(),
    }
}

fn shared_system_tools_prompt() -> String {
    let mut s = String::with_capacity(180 * 1024);
    for i in 0..1600 {
        // Pseudo-random deterministic text so plain Zstd alone cannot collapse it trivially,
        // highlighting FastCDC chunk dedup across brand-new sessions!
        let h = (i as u64)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        s.push_str(&format!(
            "{{\"tool\":\"mcp_op_{i:04}\",\"sig\":\"{:016x}{:016x}\",\"desc\":\"Deterministic schema spec #{i} for VeloGate FastCDC\"}},\n",
            h,
            h.rotate_left(29) ^ 0x9e37_79b9_7f4a_7c15
        ));
    }
    s
}

#[tokio::test]
async fn e2e_m3_fastcdc_cold_start_shared_prompt_and_missing_chunk_409() {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let gw_addr = start_echo_gw(Arc::clone(&recorded)).await;

    let origin = OriginServer::bind(make_origin_cfg(gw_addr, false))
        .await
        .unwrap();
    let origin_addr = origin.local_addr;
    let origin_state = Arc::clone(&origin.state);
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-cdc".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-edge-cdc"),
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
            id: Some("origin-m3".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::Http1,
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig {
            base_cache_mb: 32,
            min_compress_bytes: 4 * 1024,
            fastcdc_enabled: true,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
    };
    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();
    let shared = shared_system_tools_prompt();

    // Session A Turn 1: seeds OriginChunkCache via x-vg-cdc+zstd
    let body_a = Bytes::from(format!(
        "{{\"system\":[{shared}],\"messages\":[{{\"role\":\"user\",\"content\":\"Session A cold start\"}}]}}"
    ));
    let req_a = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-m3-cdc-tenant")
        .header("x-claude-code-session-id", "sess-a-001")
        .body(boxed_full(body_a.clone()))
        .unwrap();
    let resp_a = client.request(req_a).await.unwrap();
    assert_eq!(resp_a.status(), StatusCode::OK);
    let _ = resp_a.into_body().collect().await.unwrap();
    assert_eq!(recorded.lock().last().unwrap(), &body_a);
    assert!(
        origin_state.chunk_cache.entry_count() >= 5,
        "OriginChunkCache must store FastCDC chunks after Turn 1"
    );
    assert!(
        edge_state.chunk_index.entry_count() >= 5,
        "EdgeChunkIndex must record acked chunk hashes after Turn 1"
    );

    let wire_before_b = edge_state.metrics.wire_up_bytes.load(Ordering::Relaxed);

    // Brand-new Session B Turn 1 (completely different session_id, zero BaseCache overlap!)
    // Must hit FastCDC chunks on its VERY FIRST TURN!
    let body_b = Bytes::from(format!(
        "{{\"system\":[{shared}],\"messages\":[{{\"role\":\"user\",\"content\":\"Brand-new Session B Turn 1\"}}]}}"
    ));
    let req_b = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-m3-cdc-tenant")
        .header("x-claude-code-session-id", "sess-b-brand-new-999")
        .body(boxed_full(body_b.clone()))
        .unwrap();
    let resp_b = client.request(req_b).await.unwrap();
    assert_eq!(resp_b.status(), StatusCode::OK);
    let _ = resp_b.into_body().collect().await.unwrap();
    assert_eq!(recorded.lock().last().unwrap(), &body_b);

    let wire_b = edge_state.metrics.wire_up_bytes.load(Ordering::Relaxed) - wire_before_b;
    assert!(
        wire_b * 20 < body_b.len() as u64,
        "expected >20x cold-start Turn 1 savings via FastCDC on new session B, got {} -> {} B",
        body_b.len(),
        wire_b
    );
}

#[tokio::test]
async fn e2e_m3_sse_microbatch_brotli_and_static_zstd_dict() {
    let gw_addr = start_bursty_sse_gw().await;
    let origin = OriginServer::bind(make_origin_cfg(gw_addr, false))
        .await
        .unwrap();
    let origin_addr = origin.local_addr;
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-sse".into(),
            billing_mode: BillingMode::Bidirectional,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-edge-sse"),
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
            id: Some("origin-m3".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::Http1,
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig::default(),
        return_policy: ReturnPolicyConfig {
            br_ua_whitelist: vec!["*verified-br-sdk*".into()],
            sse_batch_max_delay_ms: 25,
            sse_batch_max_bytes: 2048,
            sse_keepalive_min_interval_secs: 15,
            ..Default::default()
        },
    };
    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();

    // 1. Verified Brotli UA -> receives streaming Brotli + coalesced SSE frames!
    let req_br = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, "verified-br-sdk/4.0")
        .header(ACCEPT_ENCODING, "br, gzip")
        .body(boxed_full(Bytes::from_static(b"{\"stream\":true}")))
        .unwrap();
    let resp_br = client.request(req_br).await.unwrap();
    assert_eq!(resp_br.status(), StatusCode::OK);
    assert_eq!(
        resp_br
            .headers()
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("br")
    );
    let br_bytes = resp_br.into_body().collect().await.unwrap().to_bytes();
    let mut decoded_br = Vec::new();
    brotli::Decompressor::new(&br_bytes[..], 4096)
        .read_to_end(&mut decoded_br)
        .unwrap();
    let text_br = String::from_utf8(decoded_br).unwrap();
    assert!(text_br.contains("message_start"));
    assert!(text_br.contains("tok-11"));
    assert!(text_br.contains("[DONE]"));
    assert_eq!(
        text_br.matches(": keep-alive").count(),
        1,
        "4 rapid keepalive comments must be throttled to 1"
    );

    // 2. Unwhitelisted UA on Bidirectional Edge -> Origin sends zstd:1;dict=sse-v1,
    //    Edge transparently stream-decompresses using sse-v1 dict back to plaintext!
    let req_plain = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, "custom-plain-client/1.0")
        .body(boxed_full(Bytes::from_static(b"{\"stream\":true}")))
        .unwrap();
    let resp_plain = client.request(req_plain).await.unwrap();
    assert_eq!(resp_plain.status(), StatusCode::OK);
    assert!(resp_plain.headers().get(CONTENT_ENCODING).is_none());
    let plain_bytes = resp_plain.into_body().collect().await.unwrap().to_bytes();
    let text_plain = String::from_utf8(plain_bytes.to_vec()).unwrap();
    assert!(text_plain.contains("tok-0"));
    assert!(text_plain.contains("tok-11"));
    assert!(text_plain.contains("[DONE]"));
}

#[tokio::test]
async fn e2e_m3_origin_link_quic_and_h2_tunnels() {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let gw_addr = start_echo_gw(Arc::clone(&recorded)).await;

    let origin = OriginServer::bind(make_origin_cfg(gw_addr, true))
        .await
        .unwrap();
    let origin_http_addr = origin.local_addr;
    let origin_quic_addr = origin.quic_local_addr.expect("QUIC listener bound");
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    // A. Edge over persistent QUIC `origin-link` tunnel
    let quic_edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-quic".into(),
            billing_mode: BillingMode::Bidirectional,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-edge-quic"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_http_addr}"),
            shared_secret: SECRET.into(),
            id: Some("origin-quic".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::OriginLinkQuic,
            quic_addr: Some(origin_quic_addr.to_string()),
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig {
            base_cache_mb: 32,
            min_compress_bytes: 4 * 1024,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
    };
    let q_edge = EdgeServer::bind(quic_edge_cfg).await.unwrap();
    let q_addr = q_edge.local_addr;
    let q_state = Arc::clone(&q_edge.state);
    tokio::spawn(async move {
        let _ = q_edge.serve().await;
    });

    let client = build_origin_client();
    let base_text = "QUIC origin-link multi-turn lossless delta verification payload. ".repeat(450);
    for turn in 1..=3 {
        let body = Bytes::from(format!(
            "{{\"messages\":[{{\"role\":\"user\",\"content\":\"{base_text} turn-{turn}\"}}]}}"
        ));
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{q_addr}/v1/messages"))
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, "Bearer sk-quic-tunnel-user-123456")
            .header(USER_AGENT, "claude-code/3.0")
            .header("x-claude-code-session-id", "sess-quic-01")
            .body(boxed_full(body.clone()))
            .unwrap();
        let resp = client.request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let rbytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(
            std::str::from_utf8(&rbytes)
                .unwrap()
                .contains("M3 verified ok")
        );
        assert_eq!(recorded.lock().last().unwrap(), &body);
    }
    assert!(
        q_state.metrics.delta_hits.load(Ordering::Relaxed) >= 2,
        "expected Prefix Delta hits over QUIC origin-link"
    );
    let traces = q_state.telemetry.recent_traces(5);
    assert!(
        traces.iter().any(|t| t.conn_card.scope == "conn_shared"),
        "multiplexed QUIC traces must be labeled scope=conn_shared"
    );

    // B. Edge over persistent HTTP/2 (`origin_link_h2`) tunnel
    let h2_edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-h2".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-edge-h2"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_http_addr}"),
            shared_secret: SECRET.into(),
            id: Some("origin-h2".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::OriginLinkH2,
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig {
            base_cache_mb: 32,
            min_compress_bytes: 4 * 1024,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
    };
    let h2_edge = EdgeServer::bind(h2_edge_cfg).await.unwrap();
    let h2_addr = h2_edge.local_addr;
    tokio::spawn(async move {
        let _ = h2_edge.serve().await;
    });

    let body_h2 = Bytes::from(format!("{{\"h2\":\"{base_text}\"}}"));
    let req_h2 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{h2_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-h2-user")
        .body(boxed_full(body_h2.clone()))
        .unwrap();
    let resp_h2 = client.request(req_h2).await.unwrap();
    let status_h2 = resp_h2.status();
    let resp_h2_body = resp_h2.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status_h2,
        StatusCode::OK,
        "H2 origin-link returned {status_h2}: {}",
        String::from_utf8_lossy(&resp_h2_body)
    );
    assert_eq!(recorded.lock().last().unwrap(), &body_h2);
}

#[tokio::test]
async fn e2e_m3_multi_origin_consistent_hash_and_automatic_failover() {
    let gw1_hits = Arc::new(AtomicUsize::new(0));
    let gw2_hits = Arc::new(AtomicUsize::new(0));

    async fn start_counting_gw(hits: Arc<AtomicUsize>, tag: &'static str) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let hits = Arc::clone(&hits);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let hits = Arc::clone(&hits);
                        async move {
                            let _ = req.into_body().collect().await;
                            hits.fetch_add(1, Ordering::Relaxed);
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header(CONTENT_TYPE, "text/plain")
                                    .body(boxed_full(Bytes::from_static(tag.as_bytes())))
                                    .unwrap(),
                            )
                        }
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

    let gw1 = start_counting_gw(Arc::clone(&gw1_hits), "from-origin-1").await;
    let gw2 = start_counting_gw(Arc::clone(&gw2_hits), "from-origin-2").await;

    let o1 = OriginServer::bind(make_origin_cfg(gw1, false))
        .await
        .unwrap();
    let o1_addr = o1.local_addr;
    let (o1_kill_tx, o1_kill_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _ = o1.serve_until(o1_kill_rx).await;
    });

    let o2 = OriginServer::bind(make_origin_cfg(gw2, false))
        .await
        .unwrap();
    let o2_addr = o2.local_addr;
    let (o2_kill_tx, o2_kill_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _ = o2.serve_until(o2_kill_rx).await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-pool".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-edge-pool"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{o1_addr}"),
            shared_secret: SECRET.into(),
            id: Some("origin-1".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 15,
            transport: OriginTransportMode::Http1,
            quic_addr: None,
            fail_threshold: 1,
            cooldown_secs: 30,
        },
        origins: vec![
            OriginEndpointConfig {
                id: "origin-1".into(),
                url: format!("http://{o1_addr}"),
                shared_secret: SECRET.into(),
                weight: 100,
                transport: OriginTransportMode::Http1,
                quic_addr: None,
            },
            OriginEndpointConfig {
                id: "origin-2".into(),
                url: format!("http://{o2_addr}"),
                shared_secret: SECRET.into(),
                weight: 100,
                transport: OriginTransportMode::Http1,
                quic_addr: None,
            },
        ],
        hub: None,
        limits: EdgeLimitsConfig {
            base_cache_mb: 16,
            min_compress_bytes: 4 * 1024,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
    };

    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();
    let payload = Bytes::from("Multi-origin sticky failover test payload. ".repeat(400));

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer sk-pool-test"),
    );
    headers.insert(
        "x-claude-code-session-id",
        HeaderValue::from_static("sess-pool-sticky-007"),
    );

    let send_once = || {
        let mut req_b = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{edge_addr}/v1/messages"));
        if let Some(h) = req_b.headers_mut() {
            *h = headers.clone();
        }
        let req = req_b.body(boxed_full(payload.clone())).unwrap();
        let c = client.clone();
        async move {
            let resp = c.request(req).await.unwrap();
            let status = resp.status();
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(body.to_vec()).unwrap())
        }
    };

    // 1. First 2 requests stick to the exact same primary Origin via HRW consistent hashing
    let (s1, tag1) = send_once().await;
    let (s2, tag2) = send_once().await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(
        tag1, tag2,
        "consistent hash must keep session sticky to one origin"
    );

    // 2. Kill the active Origin (listener + all live Keep-Alive sockets)!
    // Next request must transparently fail over to the healthy peer with 0 client errors!
    if tag1 == "from-origin-1" {
        let _ = o1_kill_tx.send(());
    } else {
        let _ = o2_kill_tx.send(());
    }
    tokio::time::sleep(Duration::from_millis(80)).await;

    let (s3, tag3) = send_once().await;
    assert_eq!(
        s3,
        StatusCode::OK,
        "failover to surviving Origin must succeed with zero client error"
    );
    assert_ne!(tag3, tag1, "must have failed over to the surviving Origin");
    assert!(
        edge_state
            .metrics
            .origin_failover_total
            .load(Ordering::Relaxed)
            >= 1,
        "failover counter must increment"
    );

    // 3. Subsequent request directly routes to surviving Origin without re-hitting dead Origin!
    let failovers_before = edge_state
        .metrics
        .origin_failover_total
        .load(Ordering::Relaxed);
    let (s4, tag4) = send_once().await;
    assert_eq!(s4, StatusCode::OK);
    assert_eq!(tag4, tag3);
    assert_eq!(
        edge_state
            .metrics
            .origin_failover_total
            .load(Ordering::Relaxed),
        failovers_before,
        "ejected Origin must stay ejected during cooldown"
    );
}

#[tokio::test]
async fn e2e_m3_bidirectional_zstd_to_gzip_transcode_and_passthrough_raw_down_bytes() {
    let gw_addr = start_bursty_sse_gw().await;

    let origin = OriginServer::bind(make_origin_cfg(gw_addr, true))
        .await
        .unwrap();
    let origin_http_addr = origin.local_addr;
    let origin_quic_addr = origin.quic_local_addr.expect("QUIC listener bound");
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    // 1. Bidirectional Edge over QUIC + gzip-whitelisted UA (`codex-cli/1.0`) + `Accept-Encoding: gzip`
    //    -> Origin sends `zstd(sse-v1)` (~6x IN savings), Edge stream-transcodes to `gzip` (`Z_SYNC_FLUSH`),
    //       and LiveTrace accurately reports `zstd(sse-v1)->gzip` + exact plaintext `raw_down_bytes`!
    let bi_edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-bi-transcode".into(),
            billing_mode: BillingMode::Bidirectional,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-bi-transcode"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_http_addr}"),
            shared_secret: SECRET.into(),
            id: Some("origin-bi-quic".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::OriginLinkQuic,
            quic_addr: Some(origin_quic_addr.to_string()),
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig::default(),
        return_policy: ReturnPolicyConfig {
            sse_batch_max_delay_ms: 15,
            sse_batch_max_bytes: 1536,
            resp_dict_id: Some("sse-v1".into()),
            ..Default::default()
        },
    };
    let bi_edge = EdgeServer::bind(bi_edge_cfg).await.unwrap();
    let bi_addr = bi_edge.local_addr;
    let bi_state = Arc::clone(&bi_edge.state);
    tokio::spawn(async move {
        let _ = bi_edge.serve().await;
    });

    let client = build_origin_client();
    let req_bi = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{bi_addr}/v1/responses"))
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, "codex-cli/1.0")
        .header(ACCEPT_ENCODING, "gzip")
        .body(boxed_full(Bytes::from_static(b"{\"stream\":true}")))
        .unwrap();
    let resp_bi = client.request(req_bi).await.unwrap();
    assert_eq!(resp_bi.status(), StatusCode::OK);
    assert_eq!(
        resp_bi
            .headers()
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let gz_bytes = resp_bi.into_body().collect().await.unwrap().to_bytes();
    let mut plain_bi = Vec::new();
    flate2::read::GzDecoder::new(&gz_bytes[..])
        .read_to_end(&mut plain_bi)
        .unwrap();
    let text_bi = String::from_utf8(plain_bi.clone()).unwrap();
    assert!(text_bi.contains("message_start"));
    assert!(text_bi.contains("tok-11"));
    assert!(text_bi.contains("[DONE]"));

    let bi_traces = bi_state.telemetry.recent_traces(5);
    let bi_trace = bi_traces.first().expect("live trace emitted");
    assert_eq!(bi_trace.return_encoding, "zstd(sse-v1)->gzip");
    assert_eq!(
        bi_trace.conn_card.transport, "quic",
        "QUIC origin-link trace must report transport=quic"
    );
    assert!(
        bi_trace.conn_card.tcp_out_bytes > 0 && bi_trace.conn_card.segs_out > 0,
        "QUIC trace must capture real non-zero quinn UDP TX bytes & datagrams: {:?}",
        bi_trace.conn_card
    );
    assert!(
        bi_trace.conn_card.l3_out_est >= bi_trace.conn_card.tcp_out_bytes,
        "QUIC L3 OUT estimate must include IP+UDP header overhead"
    );
    assert_eq!(
        bi_trace.client_out_bytes,
        gz_bytes.len() as u64,
        "leg 4 client_out_bytes must match exact gzipped wire bytes delivered to client"
    );
    assert_eq!(
        bi_trace.raw_down_bytes,
        plain_bi.len() as u64,
        "transcode mode must record exact plaintext SSE bytes"
    );
    assert!(
        bi_trace.wire_down_bytes < bi_trace.raw_down_bytes,
        "Origin->Edge zstd(sse-v1) wire bytes ({}) must be smaller than raw plaintext ({})",
        bi_trace.wire_down_bytes,
        bi_trace.raw_down_bytes
    );

    // 2. OutOnly Edge over HTTP/1.1 + gzip Passthrough -> Origin sends HTTP trailer `x-vg-raw-down-bytes`,
    //    Edge strips it from client response and records true pre-compression `raw_down_bytes`!
    let out_edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-out-passthrough".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-out-passthrough"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_http_addr}"),
            shared_secret: SECRET.into(),
            id: Some("origin-http1".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::Http1,
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig::default(),
        return_policy: ReturnPolicyConfig {
            sse_batch_max_delay_ms: 15,
            sse_batch_max_bytes: 1536,
            ..Default::default()
        },
    };
    let out_edge = EdgeServer::bind(out_edge_cfg).await.unwrap();
    let out_addr = out_edge.local_addr;
    let out_state = Arc::clone(&out_edge.state);
    tokio::spawn(async move {
        let _ = out_edge.serve().await;
    });

    let req_out = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{out_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, "claude-cli/2.0")
        .header(ACCEPT_ENCODING, "gzip")
        .body(boxed_full(Bytes::from_static(b"{\"stream\":true}")))
        .unwrap();
    let resp_out = client.request(req_out).await.unwrap();
    assert_eq!(resp_out.status(), StatusCode::OK);
    assert_eq!(
        resp_out
            .headers()
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert!(
        resp_out.headers().get("x-vg-raw-down-bytes").is_none(),
        "internal x-vg-raw-down-bytes header must never leak to client"
    );
    let collected = resp_out.into_body().collect().await.unwrap();
    assert!(
        collected
            .trailers()
            .and_then(|t| t.get("x-vg-raw-down-bytes"))
            .is_none(),
        "internal x-vg-raw-down-bytes trailer must be stripped before reaching client"
    );
    let gz_out_bytes = collected.to_bytes();
    let mut plain_out = Vec::new();
    flate2::read::GzDecoder::new(&gz_out_bytes[..])
        .read_to_end(&mut plain_out)
        .unwrap();
    let text_out = String::from_utf8(plain_out.clone()).unwrap();
    assert!(text_out.contains("message_start"));
    assert!(text_out.contains("[DONE]"));

    let out_traces = out_state.telemetry.recent_traces(5);
    let out_trace = out_traces.first().expect("passthrough trace emitted");
    assert_eq!(out_trace.return_encoding, "gzip");
    assert_eq!(out_trace.conn_card.transport, "tcp");
    assert_eq!(out_trace.client_out_bytes, gz_out_bytes.len() as u64);
    assert_eq!(
        out_trace.raw_down_bytes,
        plain_out.len() as u64,
        "passthrough gzip mode must report true pre-compression plaintext bytes via trailer"
    );
    assert_eq!(out_trace.wire_down_bytes, gz_out_bytes.len() as u64);
    assert!(
        out_trace.raw_down_bytes > out_trace.wire_down_bytes,
        "pre-compression raw_down_bytes ({}) must exceed gzipped wire_down_bytes ({})",
        out_trace.raw_down_bytes,
        out_trace.wire_down_bytes
    );
}

#[tokio::test]
async fn e2e_m3_quic_origin_restart_zero_502_auto_reconnect() {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let gw_addr = start_echo_gw(Arc::clone(&recorded)).await;

    // 1. Start Origin #1 on ephemeral TCP & UDP ports
    let origin1 = OriginServer::bind(make_origin_cfg(gw_addr, true))
        .await
        .unwrap();
    let origin_http_addr = origin1.local_addr;
    let origin_quic_addr = origin1.quic_local_addr.expect("QUIC listener bound");
    let (stop1_tx, stop1_rx) = tokio::sync::oneshot::channel();
    let origin1_task = tokio::spawn(async move {
        let _ = origin1.serve_until(stop1_rx).await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-m3-quic-restart".into(),
            billing_mode: BillingMode::Bidirectional,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-m3-edge-quic-restart"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_http_addr}"),
            shared_secret: SECRET.into(),
            id: Some("origin-restart-test".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 15,
            transport: OriginTransportMode::OriginLinkQuic,
            quic_addr: Some(origin_quic_addr.to_string()),
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig {
            base_cache_mb: 16,
            min_compress_bytes: 1024,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
    };
    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();
    let payload = Bytes::from("QUIC Origin restart zero-502 verification payload. ".repeat(120));

    // Request #1 establishes live QUIC session with Origin #1
    let req1 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-quic-restart")
        .body(boxed_full(payload.clone()))
        .unwrap();
    let r1 = client.request(req1).await.unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let _ = r1.into_body().collect().await.unwrap();

    // 2. Gracefully stop Origin #1 (sends QUIC CONNECTION_CLOSE) and restart Origin #2 on exact same ports
    let _ = stop1_tx.send(());
    let _ = origin1_task.await;

    let mut cfg2 = make_origin_cfg(gw_addr, true);
    cfg2.origin.listen_addr = origin_http_addr.to_string();
    cfg2.origin.quic_listen_addr = Some(origin_quic_addr.to_string());
    let mut origin2 = None;
    for attempt in 0..20 {
        match OriginServer::bind(cfg2.clone()).await {
            Ok(srv) => {
                origin2 = Some(srv);
                break;
            }
            Err(_) if attempt < 19 => {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(err) => panic!("failed to re-bind restarted Origin after retries: {err:#}"),
        }
    }
    let origin2 = origin2.unwrap();
    tokio::spawn(async move {
        let _ = origin2.serve().await;
    });

    // 3. Immediately send Request #2 -> MUST return 200 OK with ZERO 502!
    let req2 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-quic-restart")
        .body(boxed_full(payload.clone()))
        .unwrap();
    let r2 = client.request(req2).await.unwrap();
    assert_eq!(
        r2.status(),
        StatusCode::OK,
        "First request immediately after Origin QUIC restart must auto-reconnect with zero 502"
    );
    let b2 = r2.into_body().collect().await.unwrap().to_bytes();
    assert!(std::str::from_utf8(&b2).unwrap().contains("M3 verified ok"));

    // 4. Request #3 reuses the fresh QUIC tunnel cleanly with real quinn stats
    let req3 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-quic-restart")
        .body(boxed_full(payload))
        .unwrap();
    let r3 = client.request(req3).await.unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let _ = r3.into_body().collect().await.unwrap();

    let traces = edge_state.telemetry.recent_traces(5);
    let latest = traces.first().expect("trace recorded");
    assert_eq!(latest.conn_card.transport, "quic");
    assert!(latest.conn_card.connection_reused);
    assert!(latest.conn_card.tcp_out_bytes > 0);
}
