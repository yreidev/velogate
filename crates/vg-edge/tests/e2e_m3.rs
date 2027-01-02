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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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
        upgrade: Default::default(),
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

#[tokio::test]
async fn e2e_m3_v022_hardening_quic_concurrent_dict_head_tiny_and_upstream_415() {
    use http::header::CONTENT_LENGTH;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| async move {
                    let method = req.method().clone();
                    let path = req.uri().path().to_string();
                    let body = req.into_body().collect().await.unwrap().to_bytes();
                    if method == Method::HEAD {
                        let resp = Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_TYPE, "application/json")
                            .header(CONTENT_LENGTH, "512")
                            .body(boxed_full(Bytes::new()))
                            .unwrap();
                        return Ok::<_, std::convert::Infallible>(resp);
                    }
                    if path == "/v1/tiny" {
                        let tiny = Bytes::from_static(br#"{"ok":true,"models":["a","b"]}"#);
                        let resp = Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_TYPE, "application/json")
                            .header(CONTENT_LENGTH, tiny.len().to_string())
                            .body(boxed_full(tiny))
                            .unwrap();
                        return Ok::<_, std::convert::Infallible>(resp);
                    }
                    if path == "/v1/reject415" {
                        let msg = Bytes::from_static(b"upstream unsupported content-type");
                        let resp = Response::builder()
                            .status(StatusCode::UNSUPPORTED_MEDIA_TYPE)
                            .header(CONTENT_TYPE, "text/plain")
                            .header(CONTENT_LENGTH, msg.len().to_string())
                            .body(boxed_full(msg))
                            .unwrap();
                        return Ok::<_, std::convert::Infallible>(resp);
                    }
                    if body.len() > 100_000 {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                    let resp_body = Bytes::from(format!(r#"{{"echo_len":{}}}"#, body.len()));
                    let resp = Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "application/json")
                        .header(CONTENT_LENGTH, resp_body.len().to_string())
                        .body(boxed_full(resp_body))
                        .unwrap();
                    Ok::<_, std::convert::Infallible>(resp)
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let origin = OriginServer::bind(make_origin_cfg(gw_addr, true))
        .await
        .unwrap();
    let origin_http_addr = origin.local_addr;
    let origin_quic_addr = origin.quic_local_addr.expect("QUIC bound");
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-v022-hardening".into(),
            billing_mode: BillingMode::Bidirectional,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-v022-hardening"),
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
            id: Some("origin-v022".into()),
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
        upgrade: Default::default(),
    };
    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    // 1. Concurrent mixed large+small QUIC burst sharing brand-new Authorization header:
    //    must achieve 12/12 200 OK with zero dynamic header dictionary desync!
    let mut handles = Vec::new();
    for i in 0..12usize {
        let large = i.is_multiple_of(2);
        handles.push(tokio::spawn(async move {
            let client = build_origin_client();
            let payload = if large {
                Bytes::from(format!("LARGE-{i}-{}", "A".repeat(200_000)))
            } else {
                Bytes::from(format!("SMALL-{i}-{}", "B".repeat(4_000)))
            };
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("http://{edge_addr}/v1/concurrent"))
                .header(CONTENT_TYPE, "application/json")
                .header(AUTHORIZATION, "Bearer sk-concurrent-dict-race-token-001")
                .header(USER_AGENT, "claude-cli/2.5 concurrent-test")
                .body(boxed_full(payload))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = resp.into_body().collect().await.unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let client = build_origin_client();

    // 2. HEAD request with whitelisted gzip UA must return 0 body bytes & no Content-Encoding.
    let head_req = Request::builder()
        .method(Method::HEAD)
        .uri(format!("http://{edge_addr}/v1/models"))
        .header(USER_AGENT, "claude-cli/2.5")
        .header(ACCEPT_ENCODING, "gzip")
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let head_resp = client.request(head_req).await.unwrap();
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert!(head_resp.headers().get(CONTENT_ENCODING).is_none());
    let head_bytes = head_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(head_bytes.is_empty(), "HEAD response must have empty body");

    // 3. Tiny non-SSE response (< 256 B) must skip compression (no negative-ratio bloat).
    let tiny_req = Request::builder()
        .method(Method::GET)
        .uri(format!("http://{edge_addr}/v1/tiny"))
        .header(USER_AGENT, "claude-cli/2.5")
        .header(ACCEPT_ENCODING, "gzip")
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let tiny_resp = client.request(tiny_req).await.unwrap();
    assert_eq!(tiny_resp.status(), StatusCode::OK);
    assert!(tiny_resp.headers().get(CONTENT_ENCODING).is_none());
    let tiny_bytes = tiny_resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(tiny_bytes.as_ref(), br#"{"ok":true,"models":["a","b"]}"#);

    // 4. Legitimate upstream 415 (with X-VG-Ack-Base from Origin) must NOT mark Origin incompatible!
    let r415_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/reject415"))
        .header(CONTENT_TYPE, "text/xml")
        .header(AUTHORIZATION, "Bearer sk-upstream-415-test")
        .body(boxed_full(Bytes::from("X".repeat(20_000))))
        .unwrap();
    let r415_resp = client.request(r415_req).await.unwrap();
    assert_eq!(r415_resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let _ = r415_resp.into_body().collect().await.unwrap();
    assert!(
        edge_state.pool.load().any_compatible(),
        "legitimate upstream 415 must NOT knock Origin into passthrough"
    );
    assert_eq!(
        edge_state
            .metrics
            .fallback_415_total
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );

    // 5. Monotonic QUIC rollup delta drains real UDP L3 bytes once and resets cleanly to 0.
    let (l3_first, _) = edge_state.pool.load().drain_quic_rollup_deltas();
    assert!(l3_first > 0, "expected positive QUIC L3 delta");
    let (l3_second, _) = edge_state.pool.load().drain_quic_rollup_deltas();
    assert!(
        l3_second < l3_first,
        "immediate second drain must only reflect idle control delta, not cumulative lifetime bytes"
    );
}

#[tokio::test]
async fn e2e_m3_v023_h2_multi_host_routing_compact_chunk_ack_and_gemini_tenant() {
    use http::header::HOST;
    use vg_proto::config::OriginRoute;

    let default_hits = Arc::new(AtomicUsize::new(0));
    let beta_records: Arc<Mutex<Vec<(Option<String>, bool, Bytes)>>> =
        Arc::new(Mutex::new(Vec::new()));

    // Default upstream gateway
    let default_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let default_gw_addr = default_listener.local_addr().unwrap();
    let default_hits_bg = Arc::clone(&default_hits);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = default_listener.accept().await else {
                break;
            };
            let hits = Arc::clone(&default_hits_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let hits = Arc::clone(&hits);
                    async move {
                        let _ = req.into_body().collect().await;
                        hits.fetch_add(1, Ordering::Relaxed);
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "application/json")
                                .body(boxed_full(Bytes::from_static(br#"{"route":"default"}"#)))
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

    // Beta upstream gateway recording Host + X-VG-Orig-Host leak check + raw body
    let beta_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let beta_gw_addr = beta_listener.local_addr().unwrap();
    let beta_records_bg = Arc::clone(&beta_records);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = beta_listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&beta_records_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let rec = Arc::clone(&rec);
                    async move {
                        let host = req
                            .headers()
                            .get(HOST)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let leaked_vg = req
                            .headers()
                            .keys()
                            .any(|k| k.as_str().to_ascii_lowercase().starts_with("x-vg-"));
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        rec.lock().push((host, leaked_vg, body));
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "application/json")
                                .body(boxed_full(Bytes::from_static(br#"{"route":"beta"}"#)))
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

    let mut origin_cfg = make_origin_cfg(default_gw_addr, false);
    origin_cfg.origin.routes = vec![OriginRoute {
        match_host: "beta-fast.example.com".into(),
        upstream: format!("http://{beta_gw_addr}"),
        rewrite_host: Some("beta.example.com".into()),
    }];
    let origin = OriginServer::bind(origin_cfg).await.unwrap();
    let origin_addr = origin.local_addr;
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-v023-h2".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-v023-edge-h2"),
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
            id: Some("origin-v023-h2".into()),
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
            min_compress_bytes: 1024,
            fastcdc_enabled: true,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
        upgrade: Default::default(),
    };
    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();

    // 1. Multi-host routing over HTTP/2 (`origin_link_h2`) via `X-VG-Orig-Host`
    let route_body = Bytes::from(format!(
        "{{\"msg\":\"{}\"}}",
        "h2-multi-host-routing-check ".repeat(300)
    ));
    let route_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(HOST, "beta-fast.example.com")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-h2-route-user")
        .body(boxed_full(route_body.clone()))
        .unwrap();
    let route_resp = client.request(route_req).await.unwrap();
    assert_eq!(route_resp.status(), StatusCode::OK);
    let route_resp_body = route_resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(route_resp_body.as_ref(), br#"{"route":"beta"}"#);
    assert_eq!(
        default_hits.load(Ordering::Relaxed),
        0,
        "Host: beta-fast.example.com over H2 must NOT hit default upstream"
    );
    {
        let recs = beta_records.lock();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].0.as_deref(), Some("beta.example.com"));
        assert!(
            !recs[0].1,
            "Origin must strip all X-VG-* including X-VG-Orig-Host"
        );
        assert_eq!(recs[0].2, route_body);
    }

    // 2. Compact 3-byte `X-VG-Ack-Chunks: all` over HTTP/2 on >200 KiB cold-start prompt
    //    must index chunks on Edge so sibling Session B hits FastCDC immediately!
    let shared_tools = shared_system_tools_prompt();
    let cold_a = Bytes::from(format!(
        "{{\"system\":[{shared_tools}],\"session\":\"A\",\"q\":\"first\"}}"
    ));
    let req_a = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(HOST, "beta-fast.example.com")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-h2-compact-ack")
        .header("x-session-id", "sess-h2-cold-a")
        .body(boxed_full(cold_a.clone()))
        .unwrap();
    let resp_a = client.request(req_a).await.unwrap();
    assert_eq!(resp_a.status(), StatusCode::OK);
    let _ = resp_a.into_body().collect().await.unwrap();

    let cold_b = Bytes::from(format!(
        "{{\"system\":[{shared_tools}],\"session\":\"B\",\"q\":\"sibling\"}}"
    ));
    let req_b = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(HOST, "beta-fast.example.com")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-h2-compact-ack")
        .header("x-session-id", "sess-h2-cold-b")
        .body(boxed_full(cold_b.clone()))
        .unwrap();
    let resp_b = client.request(req_b).await.unwrap();
    assert_eq!(resp_b.status(), StatusCode::OK);
    let _ = resp_b.into_body().collect().await.unwrap();

    assert_eq!(beta_records.lock().last().unwrap().2, cold_b);
    let traces_after_b = edge_state.telemetry.recent_traces(5);
    let trace_b = traces_after_b.first().expect("trace B emitted");
    assert_eq!(
        trace_b.mode, "x-vg-cdc+zstd",
        "compact `X-VG-Ack-Chunks: all` must populate EdgeChunkIndex so sibling session hits FastCDC"
    );
    assert!(
        trace_b.wire_up_bytes < (cold_b.len() as u64) / 8,
        "FastCDC sibling wire bytes ({}) should be tiny vs raw ({})",
        trace_b.wire_up_bytes,
        cold_b.len()
    );

    // 3. Gemini `?key=` tenant isolation (BaseCache + ChunkCache) & telemetry key_fp (NO Authorization header!)
    let mut gemini_prompt = String::with_capacity(48 * 1024);
    for i in 0..400u64 {
        let h = i
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        gemini_prompt.push_str(&format!("seg-{i:03}-{h:016x}-{:016x} ", h.rotate_left(17)));
    }
    let gemini_body = Bytes::from(format!(
        "{{\"contents\":[{{\"parts\":[{{\"text\":\"{gemini_prompt}\"}}]}}]}}"
    ));
    let gemini_body_t2 = Bytes::from(format!(
        "{{\"contents\":[{{\"parts\":[{{\"text\":\"{gemini_prompt} follow-up\"}}]}}]}}"
    ));

    let delta_before_gemini = edge_state.metrics.delta_hits.load(Ordering::Relaxed);
    let req_g1 = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "http://{edge_addr}/v1beta/models/gemini-2.5-pro:generateContent?key=AIzaSyTenantAlpha123456"
        ))
        .header(CONTENT_TYPE, "application/json")
        .body(boxed_full(gemini_body.clone()))
        .unwrap();
    let resp_g1 = client.request(req_g1).await.unwrap();
    assert_eq!(resp_g1.status(), StatusCode::OK);
    let _ = resp_g1.into_body().collect().await.unwrap();

    // Tenant Beta sends identical 48 KiB body with a different `?key=` -> must NOT hit Alpha's BaseCache OR ChunkCache!
    let req_g2 = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "http://{edge_addr}/v1beta/models/gemini-2.5-pro:generateContent?key=AIzaSyTenantBeta987654"
        ))
        .header(CONTENT_TYPE, "application/json")
        .body(boxed_full(gemini_body.clone()))
        .unwrap();
    let resp_g2 = client.request(req_g2).await.unwrap();
    assert_eq!(resp_g2.status(), StatusCode::OK);
    let _ = resp_g2.into_body().collect().await.unwrap();
    assert_eq!(
        edge_state.metrics.delta_hits.load(Ordering::Relaxed),
        delta_before_gemini,
        "Tenant Beta MUST NOT hit Tenant Alpha's BaseCache"
    );

    // Tenant Alpha Turn 2 (same `?key=`) -> MUST hit Alpha's own BaseCache via Prefix Delta!
    let req_g3 = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "http://{edge_addr}/v1beta/models/gemini-2.5-pro:generateContent?key=AIzaSyTenantAlpha123456"
        ))
        .header(CONTENT_TYPE, "application/json")
        .body(boxed_full(gemini_body_t2.clone()))
        .unwrap();
    let resp_g3 = client.request(req_g3).await.unwrap();
    assert_eq!(resp_g3.status(), StatusCode::OK);
    let _ = resp_g3.into_body().collect().await.unwrap();

    let g_traces = edge_state.telemetry.recent_traces(3);
    assert_eq!(g_traces.len(), 3);
    let t_alpha_t2 = &g_traces[0];
    let t_beta = &g_traces[1];
    let t_alpha_t1 = &g_traces[2];
    assert!(
        t_alpha_t1.key_fp.starts_with("k:") && t_beta.key_fp.starts_with("k:"),
        "Gemini ?key= must produce hashed key_fp instead of anon: alpha={}, beta={}",
        t_alpha_t1.key_fp,
        t_beta.key_fp
    );
    assert_ne!(
        t_alpha_t1.key_fp, t_beta.key_fp,
        "distinct Gemini ?key= tenants must have distinct key_fp"
    );
    assert_eq!(t_alpha_t1.key_fp, t_alpha_t2.key_fp);
    assert_ne!(
        t_beta.mode, "x-vg-delta+zstd",
        "Tenant Beta with different Gemini ?key= MUST NOT hit Prefix Delta"
    );
    assert!(
        t_beta.wire_up_bytes * 10 >= t_alpha_t1.wire_up_bytes * 9,
        "Tenant Beta ({} B) MUST NOT reuse Tenant Alpha's ChunkCache ({} B)",
        t_beta.wire_up_bytes,
        t_alpha_t1.wire_up_bytes
    );
    assert_eq!(
        t_alpha_t2.mode, "x-vg-delta+zstd",
        "Tenant Alpha Turn 2 with same Gemini ?key= must hit Prefix Delta"
    );
    assert!(
        t_alpha_t2.wire_up_bytes < 1_000,
        "Tenant Alpha Turn 2 Delta wire bytes ({}) should be tiny",
        t_alpha_t2.wire_up_bytes
    );
}

#[tokio::test]
async fn e2e_m3_v023_surgical_409_skel_base_cdc_chunk_and_client_gzip_inflate() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use vg_codec::{CdcConfig, encode_cdc_packet};
    use vg_proto::tenant_scope_from_request;

    let recorded: Arc<Mutex<Vec<(Option<String>, Bytes)>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = listener.local_addr().unwrap();
    let recorded_bg = Arc::clone(&recorded);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&recorded_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let rec = Arc::clone(&rec);
                    async move {
                        let ce = req
                            .headers()
                            .get(CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        rec.lock().push((ce, body));
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "application/json")
                                .body(boxed_full(Bytes::from_static(br#"{"ok":true}"#)))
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
            name: "edge-v023-surgical".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-v023-edge-surgical"),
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
            id: Some("origin-v023-surgical".into()),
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
            min_compress_bytes: 1024,
            fastcdc_enabled: true,
            decode_client_encoding: true,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
        upgrade: Default::default(),
    };
    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();

    // 1. Surgical `409 missing-base` on `XvgSkelDeltaZstd` -> `XvgSkelZstd`
    //    (Origin evicts base_cache while keeping blob_cache: Edge MUST NOT re-upload the 140 KiB image!)
    const B64_ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut img_b64 = String::with_capacity(140 * 1024);
    let mut rng: u64 = 0x1234_5678_9abc_def0;
    for _ in 0..(140 * 1024) {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        img_b64.push(B64_ALPHABET[((rng >> 58) & 63) as usize] as char);
    }
    let prompt_pad = "multimodal-conversation-context-".repeat(400);
    let mm_t1 = Bytes::from(format!(
        "{{\"image\":\"data:image/png;base64,{img_b64}\",\"history\":\"{prompt_pad}\",\"turn\":1}}"
    ));
    let mm_t2 = Bytes::from(format!(
        "{{\"image\":\"data:image/png;base64,{img_b64}\",\"history\":\"{prompt_pad}\",\"turn\":2,\"q\":\"zoom in\"}}"
    ));

    let req_mm1 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-surgical-skel-base")
        .header("x-session-id", "sess-mm-surgical")
        .body(boxed_full(mm_t1.clone()))
        .unwrap();
    assert_eq!(
        client.request(req_mm1).await.unwrap().status(),
        StatusCode::OK
    );

    // Evict ONLY Origin's BaseCache — BlobCache still holds the 140 KiB image!
    origin_state.base_cache.invalidate_all();

    let req_mm2 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-surgical-skel-base")
        .header("x-session-id", "sess-mm-surgical")
        .body(boxed_full(mm_t2.clone()))
        .unwrap();
    let resp_mm2 = client.request(req_mm2).await.unwrap();
    assert_eq!(resp_mm2.status(), StatusCode::OK);
    let _ = resp_mm2.into_body().collect().await.unwrap();
    assert_eq!(recorded.lock().last().unwrap().1, mm_t2);

    let mm_trace = edge_state.telemetry.recent_traces(1).pop().unwrap();
    assert!(mm_trace.retry_409, "Turn 2 must trigger 409 missing-base");
    assert_eq!(mm_trace.retry_reason.as_deref(), Some("missing-base"));
    assert_eq!(
        mm_trace.mode, "x-vg-skel+zstd",
        "surgical missing-base retry must downgrade XvgSkelDeltaZstd -> XvgSkelZstd instead of XvgZstd"
    );
    assert!(
        mm_trace.blob_saved_bytes >= 140_000,
        "surgical missing-base retry must preserve stripped blob savings: {:?}",
        mm_trace.blob_saved_bytes
    );
    assert!(
        mm_trace.wire_up_bytes < 25_000,
        "surgical XvgSkelZstd retry wire bytes ({}) must avoid re-uploading 140 KiB image",
        mm_trace.wire_up_bytes
    );

    // 2. Surgical `409 missing-chunk` on `XvgCdcZstd` -> partial `XvgCdcZstd`
    let shared_tools = shared_system_tools_prompt();
    let cdc_s1 = Bytes::from(format!("{{\"tools\":[{shared_tools}],\"sess\":\"1\"}}"));
    let cdc_s2 = Bytes::from(format!("{{\"tools\":[{shared_tools}],\"sess\":\"2\"}}"));
    let cdc_auth = "Bearer sk-surgical-cdc-chunk";

    let req_c1 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, cdc_auth)
        .header("x-session-id", "sess-cdc-1")
        .body(boxed_full(cdc_s1.clone()))
        .unwrap();
    assert_eq!(
        client.request(req_c1).await.unwrap().status(),
        StatusCode::OK
    );

    // Evict ONLY the 1st FastCDC chunk from Origin's ChunkCache, keeping the other ~20+ chunks intact!
    let mut cdc_hdrs = HeaderMap::new();
    cdc_hdrs.insert(AUTHORIZATION, HeaderValue::from_static(cdc_auth));
    let cdc_tenant = tenant_scope_from_request(&cdc_hdrs, "/v1/messages");
    let first_chunk_hash = encode_cdc_packet(&cdc_s1, CdcConfig::default(), |_| false)
        .unwrap()
        .inline_hashes[0];
    origin_state
        .chunk_cache
        .invalidate(cdc_tenant, first_chunk_hash);

    let req_c2 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, cdc_auth)
        .header("x-session-id", "sess-cdc-2")
        .body(boxed_full(cdc_s2.clone()))
        .unwrap();
    let resp_c2 = client.request(req_c2).await.unwrap();
    assert_eq!(resp_c2.status(), StatusCode::OK);
    let _ = resp_c2.into_body().collect().await.unwrap();
    assert_eq!(recorded.lock().last().unwrap().1, cdc_s2);

    let cdc_trace = edge_state.telemetry.recent_traces(1).pop().unwrap();
    assert!(
        cdc_trace.retry_409,
        "Session 2 must trigger 409 missing-chunk"
    );
    assert_eq!(cdc_trace.retry_reason.as_deref(), Some("missing-chunk"));
    assert_eq!(
        cdc_trace.mode, "x-vg-cdc+zstd",
        "surgical partial CDC retry must preserve surviving chunk hits"
    );
    assert!(
        cdc_trace.wire_up_bytes < 40_000,
        "surgical partial CDC retry wire bytes ({}) must avoid re-uploading 180 KiB full body",
        cdc_trace.wire_up_bytes
    );

    // 3. `decode_client_encoding = true`: client sends gzipped Turn 1 & Turn 2 ->
    //    Edge inflates safely, strips Content-Encoding, Origin forwards plaintext, Turn 2 hits Delta!
    let gz_t1 = Bytes::from(format!(
        "{{\"conversation\":\"{}\",\"turn\":1}}",
        "client-gzipped-turn-payload-".repeat(900)
    ));
    let gz_t2 = Bytes::from(format!(
        "{{\"conversation\":\"{}\",\"turn\":2,\"msg\":\"follow-up\"}}",
        "client-gzipped-turn-payload-".repeat(900)
    ));
    let gzip_encode = |data: &[u8]| -> Bytes {
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(data).unwrap();
        Bytes::from(enc.finish().unwrap())
    };

    for (turn_idx, plain) in [(&gz_t1), (&gz_t2)].into_iter().enumerate() {
        let compressed = gzip_encode(plain);
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{edge_addr}/v1/messages"))
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_ENCODING, "gzip")
            .header(AUTHORIZATION, "Bearer sk-gzip-client-inflate")
            .header("x-session-id", "sess-gzip-inflate")
            .body(boxed_full(compressed))
            .unwrap();
        let resp = client.request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await.unwrap();
        let (seen_ce, seen_body) = recorded.lock().last().unwrap().clone();
        assert!(
            seen_ce.is_none(),
            "Origin must forward inflated plaintext without Content-Encoding (turn {turn_idx})"
        );
        assert_eq!(
            seen_body, *plain,
            "upstream body must match inflated plaintext"
        );
    }

    let gz_t2_trace = edge_state.telemetry.recent_traces(1).pop().unwrap();
    assert_eq!(
        gz_t2_trace.mode, "x-vg-delta+zstd",
        "Turn 2 of client-gzipped session must hit VeloGate Delta after bounded inflation"
    );
    assert!(
        gz_t2_trace.wire_up_bytes < 1_000,
        "Turn 2 Delta wire bytes ({}) should be < 1 KiB",
        gz_t2_trace.wire_up_bytes
    );
}

#[tokio::test]
async fn e2e_quic_udp_outage_falls_back_transparently_to_tcp_h2() {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let gw_addr = start_echo_gw(Arc::clone(&recorded)).await;

    // Origin listens on TCP HTTP/2 only; bind a silent UDP socket to simulate a blackholed UDP 9444 path.
    let origin = OriginServer::bind(make_origin_cfg(gw_addr, false))
        .await
        .unwrap();
    let origin_addr = origin.local_addr;
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let blackhole_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dead_quic_addr = blackhole_udp.local_addr().unwrap();

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-quic-fallback-test".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-quic-fallback-e2e"),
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
            id: Some("ovh-origin-fallback".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 15,
            transport: OriginTransportMode::OriginLinkQuic,
            quic_addr: Some(dead_quic_addr.to_string()),
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig {
            min_compress_bytes: 1024,
            ..Default::default()
        },
        return_policy: ReturnPolicyConfig::default(),
        upgrade: Default::default(),
    };

    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_state = Arc::clone(&edge.state);
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    // Startup probe must have tripped QUIC degraded mode while keeping Origin healthy & compatible over TCP H2!
    let primary = edge_state.pool.load().primary();
    assert!(
        !primary.is_quic_active(),
        "blackholed UDP must trip QUIC degraded cooldown"
    );
    assert!(
        primary.is_healthy(),
        "Origin must stay healthy via TCP H2 fallback"
    );
    assert!(
        edge_state.pool.load().any_compatible(),
        "TCP H2 capability probe must mark Origin protocol-compatible"
    );

    let client = build_origin_client();
    let base_prompt = "velogate-quic-fallback-shared-context-".repeat(700);
    let turn1 = Bytes::from(format!(
        "{{\"messages\":[{{\"role\":\"user\",\"content\":\"{base_prompt}\"}}]}}"
    ));
    let turn2 = Bytes::from(format!(
        "{{\"messages\":[{{\"role\":\"user\",\"content\":\"{base_prompt}\"}},{{\"role\":\"user\",\"content\":\"turn 2 question\"}}]}}"
    ));
    let turn3 = Bytes::from(format!(
        "{{\"messages\":[{{\"role\":\"user\",\"content\":\"{base_prompt}\"}},{{\"role\":\"user\",\"content\":\"turn 3 mid-flight UDP drop\"}}]}}"
    ));

    // Turn 1 & Turn 2 route straight over TCP H2 with zero UDP delay and full Zstd Delta compression
    for payload in [&turn1, &turn2] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{edge_addr}/v1/messages"))
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, "Bearer sk-quic-fallback")
            .header("x-session-id", "sess-quic-fallback")
            .body(boxed_full(payload.clone()))
            .unwrap();
        let resp = client.request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await.unwrap();
        assert_eq!(recorded.lock().last().unwrap(), payload);
    }
    let t2_trace = edge_state.telemetry.recent_traces(1).pop().unwrap();
    assert_eq!(t2_trace.mode, "x-vg-delta+zstd");
    assert_eq!(t2_trace.conn_card.transport, "tcp");
    assert!(t2_trace.wire_up_bytes < 1_000);

    // Simulate a sudden mid-flight UDP outage: re-arm QUIC active against the blackhole UDP port,
    // send Turn 3 -> QUIC fails -> SAME request transparently succeeds via TCP H2 with zero 502!
    primary.mark_quic_recovered();
    assert!(primary.is_quic_active());
    let req3 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, "Bearer sk-quic-fallback")
        .header("x-session-id", "sess-quic-fallback")
        .body(boxed_full(turn3.clone()))
        .unwrap();
    let resp3 = client.request(req3).await.unwrap();
    assert_eq!(
        resp3.status(),
        StatusCode::OK,
        "mid-flight QUIC outage must transparently fall back to TCP H2 without returning 502"
    );
    let _ = resp3.into_body().collect().await.unwrap();
    assert_eq!(recorded.lock().last().unwrap(), &turn3);
    assert!(
        edge_state
            .metrics
            .quic_fallback_total
            .load(Ordering::Relaxed)
            >= 1,
        "velogate_edge_quic_fallback_total must record mid-flight QUIC -> TCP H2 failover"
    );
    assert!(
        !primary.is_quic_active(),
        "mid-flight QUIC failure must re-trip degraded cooldown"
    );
    assert!(
        primary.is_healthy(),
        "successful TCP H2 fallback must keep Origin healthy in the pool"
    );

    drop(blackhole_udp);
}
