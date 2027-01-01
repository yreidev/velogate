#![allow(clippy::unwrap_used)]

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use flate2::read::GzDecoder;
use http::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, HOST, USER_AGENT,
};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use tokio::net::TcpListener;
use ulid::Ulid;
use vg_edge::EdgeServer;
use vg_edge::http_client::build_origin_client;
use vg_origin::OriginServer;
use vg_proto::auth::now_unix_secs;
use vg_proto::config::{
    EdgeLimitsConfig, EdgeModeConfig, EdgeNodeConfig, EdgeOriginLinkConfig, ListenConfig,
    OriginNodeConfig, OriginServerConfig, ReturnPolicyConfig,
};
use vg_proto::headers::{
    X_VG_AUTH, X_VG_BODY_SHA256, X_VG_NODE_ID, X_VG_PREFIX, X_VG_REQ_ID, X_VG_RETRY,
};
use vg_proto::{
    BillingMode, EdgeConfig, EdgeRole, OriginConfig, OriginRoute, compute_sha256,
    encode_sha256_hex, sign_auth,
};
use vg_sse::boxed_full;

const SHARED_SECRET: &str = "vg-e2e-test-secret-0123456789";

#[derive(Debug, Clone)]
struct RecordedUpstreamReq {
    path: String,
    host: Option<String>,
    content_encoding: Option<String>,
    has_vg_header: bool,
    body: Bytes,
}

struct MockAiGateway {
    addr: SocketAddr,
    recorded: Arc<Mutex<Vec<RecordedUpstreamReq>>>,
}

impl MockAiGateway {
    async fn start(sse_payload: Bytes) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = Arc::clone(&recorded);
        let sse_clone = sse_payload.clone();

        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let rec = Arc::clone(&rec_clone);
                let sse = sse_clone.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let rec = Arc::clone(&rec);
                        let sse = sse.clone();
                        async move {
                            let (parts, body) = req.into_parts();
                            let bytes = body.collect().await.unwrap().to_bytes();
                            let has_vg = parts
                                .headers
                                .keys()
                                .any(|k| k.as_str().starts_with(X_VG_PREFIX));
                            rec.lock().push(RecordedUpstreamReq {
                                path: parts.uri.path().to_string(),
                                host: parts
                                    .headers
                                    .get(HOST)
                                    .and_then(|v| v.to_str().ok())
                                    .map(str::to_string),
                                content_encoding: parts
                                    .headers
                                    .get(CONTENT_ENCODING)
                                    .and_then(|v| v.to_str().ok())
                                    .map(str::to_string),
                                has_vg_header: has_vg,
                                body: bytes,
                            });
                            let resp = Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "text/event-stream")
                                .body(boxed_full(sse))
                                .unwrap();
                            Ok::<_, std::convert::Infallible>(resp)
                        }
                    });
                    let _ = http1::Builder::new()
                        .keep_alive(true)
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });

        Self { addr, recorded }
    }

    fn take_last(&self) -> RecordedUpstreamReq {
        self.recorded
            .lock()
            .last()
            .cloned()
            .expect("expected upstream req")
    }

    fn count(&self) -> usize {
        self.recorded.lock().len()
    }
}

fn origin_config_for(upstream_addr: SocketAddr, routes: Vec<OriginRoute>) -> OriginConfig {
    OriginConfig {
        node: OriginNodeConfig {
            name: "origin-test".into(),
            data_dir: std::env::temp_dir().join("vg-e2e-origin"),
        },
        origin: OriginServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            default_upstream: format!("http://{upstream_addr}"),
            shared_secret: SHARED_SECRET.into(),
            tls_cert_path: None,
            tls_key_path: None,
            base_cache_mb: 32,
            blob_cache_mb: 32,
            chunk_cache_mb: 32,
            quic_listen_addr: None,
            max_decompressed_mb: 32,
            decompress_concurrency: 4,
            auth_max_skew_secs: 120,
            request_timeout_secs: 30,
            routes,
        },
        panel: Default::default(),
    }
}

fn edge_config_for(
    origin_addr: SocketAddr,
    billing_mode: BillingMode,
    role: EdgeRole,
    kill_switch_keys: Vec<String>,
) -> EdgeConfig {
    EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-test".into(),
            billing_mode,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-e2e-edge"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig { role },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_addr}"),
            shared_secret: SHARED_SECRET.into(),
            id: Some("origin-test".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: Default::default(),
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
        return_policy: ReturnPolicyConfig {
            kill_switch_keys,
            ..Default::default()
        },
        upgrade: Default::default(),
    }
}

async fn start_origin(cfg: OriginConfig) -> (SocketAddr, Arc<vg_origin::OriginState>) {
    let server = OriginServer::bind(cfg).await.unwrap();
    let addr = server.local_addr;
    let state = Arc::clone(&server.state);
    tokio::spawn(async move {
        let _ = server.serve().await;
    });
    (addr, state)
}

async fn start_edge(cfg: EdgeConfig) -> (SocketAddr, Arc<vg_edge::EdgeState>) {
    let server = EdgeServer::bind(cfg).await.unwrap();
    let addr = server.local_addr;
    let state = Arc::clone(&server.state);
    tokio::spawn(async move {
        let _ = server.serve().await;
    });
    (addr, state)
}

fn pseudo_base64(len: usize, escaped_slash: bool) -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(len + 128);
    let mut state: u64 = 0x517c_c1b7_2722_0a95;
    while s.len() < len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let ch = ALPHA[((state >> 32) as usize) & 63];
        if escaped_slash && ch == b'/' {
            s.push_str("\\/");
        } else {
            s.push(ch as char);
        }
    }
    s
}

async fn send_post(
    addr: SocketAddr,
    path: &str,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, HeaderMap, Bytes) {
    let client = build_origin_client();
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{addr}{path}"));
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let req = builder.body(boxed_full(body)).unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let rheaders = resp.headers().clone();
    let rbody = resp.into_body().collect().await.unwrap().to_bytes();
    (status, rheaders, rbody)
}

#[tokio::test]
async fn e2e_multiturn_delta_and_explicit_ack_base() {
    let sse = Bytes::from_static(b"data: {\"delta\":\"ok\"}\n\ndata: [DONE]\n\n");
    let gw = MockAiGateway::start(sse.clone()).await;
    let (origin_addr, _origin_state) = start_origin(origin_config_for(gw.addr, vec![])).await;
    let (edge_addr, edge_state) = start_edge(edge_config_for(
        origin_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;

    assert!(edge_state.caps.current().protocol_compatible);

    let mut prompt = String::with_capacity(96 * 1024);
    for i in 0..800 {
        prompt.push_str(&format!(
            "{{\"role\":\"assistant\",\"content\":\"turn history segment {i} with rich context payload\"}}\n"
        ));
    }

    for turn in 0..6 {
        prompt.push_str(&format!(
            "{{\"role\":\"user\",\"content\":\"follow-up instruction number {turn} with unique suffix {turn:08x}\"}}\n"
        ));
        let body = Bytes::from(prompt.clone());
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-tenant-1"),
        );
        h.insert(
            "x-claude-code-session-id",
            HeaderValue::from_static("sess-alpha"),
        );

        let (status, rheaders, rbody) = send_post(edge_addr, "/v1/messages", h, body.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rbody, sse);
        assert!(
            !rheaders.keys().any(|k| k.as_str().starts_with(X_VG_PREFIX)),
            "client response must never expose X-VG-* headers"
        );

        let up = gw.take_last();
        assert_eq!(up.path, "/v1/messages");
        assert!(!up.has_vg_header, "upstream must never see X-VG-* headers");
        assert_eq!(
            up.body, body,
            "upstream must receive byte-exact original body"
        );
    }

    assert_eq!(edge_state.metrics.delta_hits.load(Ordering::Relaxed), 5);
    assert_eq!(
        edge_state.metrics.retry_409_total.load(Ordering::Relaxed),
        0
    );
    let raw = edge_state.metrics.raw_up_bytes.load(Ordering::Relaxed);
    let wire = edge_state.metrics.wire_up_bytes.load(Ordering::Relaxed);
    assert!(
        raw > wire * 25,
        "expected >25x cumulative compression across 6 turns, got raw={raw}, wire={wire}"
    );
}

#[tokio::test]
async fn e2e_multimodal_blob_dedup_escaped_slash_and_turn1_alignment() {
    let sse = Bytes::from_static(b"data: {\"delta\":\"vision ok\"}\n\ndata: [DONE]\n\n");
    let gw = MockAiGateway::start(sse).await;
    let (origin_addr, _origin_state) = start_origin(origin_config_for(gw.addr, vec![])).await;
    let (edge_addr, edge_state) = start_edge(edge_config_for(
        origin_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;

    let img1 = pseudo_base64(60_000, true);
    let img2 = pseudo_base64(55_000, false);
    let padding_text = "context line for system prompt and MCP tools definition; ".repeat(400);

    let turn1 = Bytes::from(format!(
        r#"{{"model":"claude-sonnet-4","system":"{padding_text}","messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"data:image\/png;base64,{img1}"}}}},{{"type":"image","source":{{"type":"base64","data":"{img2}"}}}}]}}]}}"#
    ));

    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert("x-api-key", HeaderValue::from_static("sk-ant-vision-1"));
    h.insert("x-session-id", HeaderValue::from_static("vision-sess-1"));

    // Turn 1 uploads blobs inline and aligns canonical skeleton via X-VG-New-Blobs + X-VG-Ack-Base.
    let (st1, _, _) = send_post(edge_addr, "/v1/messages", h.clone(), turn1.clone()).await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(gw.take_last().body, turn1);

    let wire_after_t1 = edge_state.metrics.wire_up_bytes.load(Ordering::Relaxed);

    // Turn 2 adds a short follow-up keeping both huge images -> must hit BOTH blob strip AND delta!
    let turn2 = Bytes::from(format!(
        r#"{{"model":"claude-sonnet-4","system":"{padding_text}","messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"data:image\/png;base64,{img1}"}}}},{{"type":"image","source":{{"type":"base64","data":"{img2}"}}}}]}},{{"role":"user","content":"describe both screenshots"}}]}}"#
    ));
    let (st2, _, _) = send_post(edge_addr, "/v1/messages", h, turn2.clone()).await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(gw.take_last().body, turn2);

    let wire_turn2 = edge_state.metrics.wire_up_bytes.load(Ordering::Relaxed) - wire_after_t1;
    assert_eq!(
        edge_state.metrics.blob_strip_hits.load(Ordering::Relaxed),
        1
    );
    assert_eq!(edge_state.metrics.delta_hits.load(Ordering::Relaxed), 1);
    assert!(
        wire_turn2 < 1024,
        "Turn 2 with 115KB images + 22KB system prompt should shrink under 1KB, got {wire_turn2} bytes"
    );
}

#[tokio::test]
async fn e2e_origin_restart_409_missing_base_and_missing_blob_self_healing() {
    let sse = Bytes::from_static(b"data: ok\n\n");
    let gw = MockAiGateway::start(sse).await;
    let (origin_addr, origin_state) = start_origin(origin_config_for(gw.addr, vec![])).await;
    let (edge_addr, edge_state) = start_edge(edge_config_for(
        origin_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;

    let img = pseudo_base64(48_000, false);
    let prefix = "long shared conversation context block; ".repeat(500);
    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer sk-chaos"));
    h.insert("x-session-id", HeaderValue::from_static("chaos-1"));

    // Turn 1: prime both base_cache and blob_cache on Origin.
    let t1 = Bytes::from(format!(r#"{{"p":"{prefix}","img":"{img}","n":1}}"#));
    let (st, _, _) = send_post(edge_addr, "/v1/messages", h.clone(), t1.clone()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gw.take_last().body, t1);

    // Chaos 1: Simulate Origin restart by wiping BOTH Origin caches via fresh empty caches?
    // Wait: drop specific keys by simulating cache eviction!
    let tenant_scope = vg_proto::tenant_scope_from_headers(&h);
    let blob_sha = compute_sha256(img.as_bytes());
    let skel_t1 = format!(r#"{{"p":"{prefix}","img":"","n":1}}"#);
    let skel_sha = compute_sha256(skel_t1.as_bytes());
    assert!(
        origin_state
            .base_cache
            .get(tenant_scope, skel_sha)
            .is_some()
    );
    assert!(
        origin_state
            .blob_cache
            .get(tenant_scope, blob_sha)
            .is_some()
    );

    // Start a brand-new Origin on a fresh server to simulate full Origin restart/wipe?
    // Even cleaner: spawn a fresh Edge pointing at an Origin whose base_cache gets evicted,
    // or verify directly by starting a second Origin? No — let's spin up Origin #2 on the SAME port
    // or simply test with a restartable Origin! Actually, let's test BOTH by restarting a second
    // Edge -> Origin pair? Even simpler: let's add `clear()` on Origin caches? No, let's test real
    // Origin restart by shutting down/re-binding or testing missing-base & missing-blob directly!
    // Wait: we can expose `invalidate_all()` in `vg-cache`? No need to wait: let's verify Turn 2 hits
    // cleanly first, then test 409 by replacing Origin on a proxy or adding `clear()` on Origin caches.
    // Let's keep this test 100% self-contained: bind a tiny TCP forwarder that switches backend from
    // Origin A (warm) to Origin B (cold/restarted)!
    drop((origin_addr, origin_state, edge_addr, edge_state));

    let (origin_a_addr, _) = start_origin(origin_config_for(gw.addr, vec![])).await;
    let (origin_b_addr, _) = start_origin(origin_config_for(gw.addr, vec![])).await;

    // Tiny TCP switchboard simulating Origin restart (switches from Origin A -> cold Origin B).
    let switch_to_b = Arc::new(AtomicUsize::new(0));
    let switch_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let switch_addr = switch_listener.local_addr().unwrap();
    let flag = Arc::clone(&switch_to_b);
    tokio::spawn(async move {
        loop {
            let Ok((mut client_tcp, _)) = switch_listener.accept().await else {
                break;
            };
            let target = if flag.load(Ordering::SeqCst) == 0 {
                origin_a_addr
            } else {
                origin_b_addr
            };
            tokio::spawn(async move {
                if let Ok(mut server_tcp) = tokio::net::TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut client_tcp, &mut server_tcp).await;
                }
            });
        }
    });

    let (edge2_addr, edge2_state) = start_edge(edge_config_for(
        switch_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;

    // Turn 1 hits warm Origin A -> populates Edge caches.
    let (st1, _, _) = send_post(edge2_addr, "/v1/messages", h.clone(), t1.clone()).await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(gw.take_last().body, t1);

    // Flip switchboard to cold Origin B (simulates Origin crash/restart losing all RAM caches)
    // and open a fresh TCP connection by closing idle pool? Since client keeps pooled conn to A,
    // wait: if Edge reuses pooled TCP conn to A, switchboard won't re-accept!
    // Force a new request after setting Connection: close? Or send through an HTTP proxy switchboard!
    // Actually, making the switchboard an HTTP/1.1 reverse proxy lets EVERY request switch cleanly!
    drop(edge2_state);

    let active_origin = Arc::new(Mutex::new(origin_a_addr));
    let http_switch_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_switch_addr = http_switch_listener.local_addr().unwrap();
    let active_clone = Arc::clone(&active_origin);
    tokio::spawn(async move {
        let client = build_origin_client();
        loop {
            let Ok((stream, _)) = http_switch_listener.accept().await else {
                break;
            };
            let active = Arc::clone(&active_clone);
            let client = client.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |mut req: Request<Incoming>| {
                    let target_addr = *active.lock();
                    let client = client.clone();
                    async move {
                        let pq = req
                            .uri()
                            .path_and_query()
                            .map(|p| p.as_str())
                            .unwrap_or("/");
                        *req.uri_mut() = format!("http://{target_addr}{pq}").parse().unwrap();
                        let (parts, body) = req.into_parts();
                        let fwd = Request::from_parts(parts, vg_sse::boxed_incoming(body));
                        let resp = client.request(fwd).await.unwrap();
                        let (rp, rb) = resp.into_parts();
                        Ok::<_, std::convert::Infallible>(Response::from_parts(
                            rp,
                            vg_sse::boxed_incoming(rb),
                        ))
                    }
                });
                let _ = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let (edge3_addr, edge3_state) = start_edge(edge_config_for(
        http_switch_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;

    // Turn 1 primes Origin A and Edge caches.
    let (s1, _, _) = send_post(edge3_addr, "/v1/messages", h.clone(), t1.clone()).await;
    assert_eq!(s1, StatusCode::OK);

    // Switch live traffic to cold Origin B (simulates full Origin restart!).
    *active_origin.lock() = origin_b_addr;

    // Turn 2 sends x-vg-skel+delta+zstd -> Origin B returns 409 missing-base -> Edge self-heals!
    let t2 = Bytes::from(format!(r#"{{"p":"{prefix}","img":"{img}","n":2}}"#));
    let (s2, _, _) = send_post(edge3_addr, "/v1/messages", h.clone(), t2.clone()).await;
    assert_eq!(
        s2,
        StatusCode::OK,
        "client must see 200 OK despite Origin restart"
    );
    assert_eq!(gw.take_last().body, t2);
    assert_eq!(
        edge3_state.metrics.retry_409_total.load(Ordering::Relaxed),
        1
    );

    // Turn 3 immediately resumes full blob-strip + delta on rebuilt Origin B with 0 new retries!
    let t3 = Bytes::from(format!(r#"{{"p":"{prefix}","img":"{img}","n":3}}"#));
    let (s3, _, _) = send_post(edge3_addr, "/v1/messages", h, t3.clone()).await;
    assert_eq!(s3, StatusCode::OK);
    assert_eq!(gw.take_last().body, t3);
    assert_eq!(
        edge3_state.metrics.retry_409_total.load(Ordering::Relaxed),
        1
    );
    assert!(edge3_state.metrics.delta_hits.load(Ordering::Relaxed) >= 2);
}

#[tokio::test]
async fn e2e_fail_closed_415_and_sha256_tamper_blocking() {
    let gw = MockAiGateway::start(Bytes::from_static(b"ok")).await;
    let (origin_addr, _) = start_origin(origin_config_for(gw.addr, vec![])).await;
    let client = build_origin_client();

    // 1) Unknown `x-vg-*` encoding -> 415 Fail-Closed, 0 requests reach upstream.
    let req_id = Ulid::generate().to_string();
    let auth = sign_auth(SHARED_SECRET, "edge-1", &req_id, now_unix_secs());
    let bad_enc_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{origin_addr}/v1/messages"))
        .header(X_VG_NODE_ID, "edge-1")
        .header(X_VG_REQ_ID, &req_id)
        .header(X_VG_AUTH, &auth)
        .header(CONTENT_ENCODING, "x-vg-v99-unknown")
        .body(boxed_full(Bytes::from_static(b"partial-skeleton")))
        .unwrap();
    let r1 = client.request(bad_enc_req).await.unwrap();
    assert_eq!(r1.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(gw.count(), 0);

    // 2) Tampered `X-VG-Body-SHA256` -> 409 hash-mismatch, 0 requests reach upstream.
    let pool = vg_codec::ZstdPool::new(1, 1, 22, 1000);
    let plain = b"{\"messages\":[{\"role\":\"user\",\"content\":\"do not corrupt me\"}]}";
    let vg_codec::CompressOutcome::Compressed(z) = pool.compress_sync(plain, None, false).unwrap()
    else {
        panic!("expected compressed");
    };
    let mut wrong_sha = compute_sha256(plain);
    wrong_sha[0] ^= 0xFF;

    let req_id2 = Ulid::generate().to_string();
    let auth2 = sign_auth(SHARED_SECRET, "edge-1", &req_id2, now_unix_secs());
    let tamper_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{origin_addr}/v1/messages"))
        .header(X_VG_NODE_ID, "edge-1")
        .header(X_VG_REQ_ID, &req_id2)
        .header(X_VG_AUTH, &auth2)
        .header(CONTENT_ENCODING, "x-vg-zstd")
        .header(X_VG_BODY_SHA256, encode_sha256_hex(&wrong_sha))
        .body(boxed_full(z))
        .unwrap();
    let r2 = client.request(tamper_req).await.unwrap();
    assert_eq!(r2.status(), StatusCode::CONFLICT);
    assert_eq!(
        r2.headers().get(X_VG_RETRY).and_then(|v| v.to_str().ok()),
        Some("hash-mismatch")
    );
    assert_eq!(
        gw.count(),
        0,
        "tampered body must NEVER reach upstream AI gateway"
    );

    // 3) LocalAgent mode targeting a plain non-VeloGate server automatically degrades to passthrough.
    let (local_edge_addr, local_edge_state) = start_edge(edge_config_for(
        gw.addr,
        BillingMode::OutOnly,
        EdgeRole::LocalAgent,
        vec![],
    ))
    .await;
    assert!(!local_edge_state.caps.current().protocol_compatible);
    let payload = Bytes::from("plain upstream payload ".repeat(1000));
    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let (st, _, _) = send_post(local_edge_addr, "/v1/messages", h, payload.clone()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gw.take_last().body, payload);
}

#[tokio::test]
async fn e2e_forged_headers_precompressed_passthrough_and_return_billing_modes() {
    let sse = Bytes::from(
        "data: {\"choices\":[{\"delta\":{\"content\":\"stream-token\"}}]}\n\n".repeat(40),
    );
    let gw = MockAiGateway::start(sse.clone()).await;
    let (origin_addr, _) = start_origin(origin_config_for(gw.addr, vec![])).await;

    // OutOnly Edge with kill-switch key
    let (edge_out_addr, _) = start_edge(edge_config_for(
        origin_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec!["sk-broken-relay".into()],
    ))
    .await;

    // 1) Forged X-VG-* headers stripped + whitelisted UA receives gzip SSE.
    let mut h_gzip = HeaderMap::new();
    h_gzip.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h_gzip.insert(AUTHORIZATION, HeaderValue::from_static("Bearer sk-normal"));
    h_gzip.insert(USER_AGENT, HeaderValue::from_static("claude-cli/2.1.0"));
    h_gzip.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    h_gzip.insert("x-vg-auth", HeaderValue::from_static("forged-by-attacker"));
    h_gzip.insert("x-vg-blobs", HeaderValue::from_static("0:10:deadbeef"));

    let req_body = Bytes::from("hello world ".repeat(1000));
    let (st, rh, rb) = send_post(edge_out_addr, "/v1/messages", h_gzip, req_body.clone()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        rh.get(CONTENT_ENCODING).and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let mut dec = GzDecoder::new(&rb[..]);
    let mut decoded = Vec::new();
    dec.read_to_end(&mut decoded).unwrap();
    assert_eq!(decoded, sse.as_ref());
    assert_eq!(gw.take_last().body, req_body);

    // 2) Kill-switched API key forces plaintext even with whitelisted UA + Accept-Encoding: gzip.
    let mut h_ks = HeaderMap::new();
    h_ks.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h_ks.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer sk-broken-relay"),
    );
    h_ks.insert(USER_AGENT, HeaderValue::from_static("claude-cli/2.1.0"));
    h_ks.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    let (st_ks, rh_ks, rb_ks) =
        send_post(edge_out_addr, "/v1/messages", h_ks, req_body.clone()).await;
    assert_eq!(st_ks, StatusCode::OK);
    assert!(rh_ks.get(CONTENT_ENCODING).is_none());
    assert_eq!(rb_ks, sse);

    // 3) Client already-compressed request (`Content-Encoding: gzip`) passes through untouched.
    let mut h_pre = HeaderMap::new();
    h_pre.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    let pre_bytes = Bytes::from_static(b"fake-gzip-bytes-kept-intact");
    let (st_pre, _, _) = send_post(edge_out_addr, "/v1/messages", h_pre, pre_bytes.clone()).await;
    assert_eq!(st_pre, StatusCode::OK);
    let up_pre = gw.take_last();
    assert_eq!(up_pre.content_encoding.as_deref(), Some("gzip"));
    assert_eq!(up_pre.body, pre_bytes);

    // 4) Bidirectional Edge with plaintext client: Origin sends zstd:1, Edge stream-decompresses to plaintext.
    let (edge_bi_addr, _) = start_edge(edge_config_for(
        origin_addr,
        BillingMode::Bidirectional,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;
    let mut h_plain = HeaderMap::new();
    h_plain.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h_plain.insert(USER_AGENT, HeaderValue::from_static("custom-client/1.0"));
    let (st_bi, rh_bi, rb_bi) = send_post(edge_bi_addr, "/v1/messages", h_plain, req_body).await;
    assert_eq!(st_bi, StatusCode::OK);
    assert!(
        rh_bi.get(CONTENT_ENCODING).is_none(),
        "bidirectional Edge must decompress zstd back to plaintext for non-gzip client"
    );
    assert_eq!(rb_bi, sse);
}

#[tokio::test]
async fn e2e_multi_host_routing_and_host_rewrite() {
    let gw_default = MockAiGateway::start(Bytes::from_static(b"from-default")).await;
    let gw_beta = MockAiGateway::start(Bytes::from_static(b"from-beta")).await;

    let routes = vec![OriginRoute {
        match_host: "beta-fast.example.com".into(),
        upstream: format!("http://{}", gw_beta.addr),
        rewrite_host: Some("beta.example.com".into()),
    }];
    let (origin_addr, _) = start_origin(origin_config_for(gw_default.addr, routes)).await;
    let (edge_addr, _) = start_edge(edge_config_for(
        origin_addr,
        BillingMode::OutOnly,
        EdgeRole::ServerProxy,
        vec![],
    ))
    .await;

    let mut h_beta = HeaderMap::new();
    h_beta.insert(HOST, HeaderValue::from_static("beta-fast.example.com"));
    let (st, _, body) = send_post(
        edge_addr,
        "/v1/chat/completions",
        h_beta,
        Bytes::from("hello ".repeat(2000)),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body.as_ref(), b"from-beta");
    assert_eq!(
        gw_beta.take_last().host.as_deref(),
        Some("beta.example.com")
    );
    assert_eq!(gw_default.count(), 0);
}
