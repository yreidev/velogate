#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use http::header::{ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, USER_AGENT};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use ulid::Ulid;
use vg_edge::EdgeServer;
use vg_edge::http_client::build_origin_client;
use vg_origin::OriginServer;
use vg_panel::PanelServer;
use vg_proto::config::{
    EdgeHubConfig, EdgeLimitsConfig, EdgeModeConfig, EdgeNodeConfig, EdgeOriginLinkConfig,
    ListenConfig, OriginNodeConfig, OriginServerConfig, PanelConfig, ReturnPolicyConfig,
};
use vg_proto::{BillingMode, EdgeConfig, EdgeRole, LiveTraceSample, OriginConfig};
use vg_sse::boxed_full;

async fn start_mock_gw() -> SocketAddr {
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
                    let sse = "data: {\"delta\":\"hello-m2\"}\n\n".repeat(30);
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_TYPE, "text/event-stream")
                            .body(boxed_full(Bytes::from(sse)))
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

#[tokio::test]
async fn e2e_m2_panel_onboarding_live_inspector_hot_kill_switch_and_rollup() {
    let gw_addr = start_mock_gw().await;
    let tmp_root = std::env::temp_dir().join(format!("vg-m2-e2e-{}", Ulid::generate()));
    let panel_dir = tmp_root.join("panel");
    let edge_dir = tmp_root.join("edge");

    // 1. Start Origin
    let origin_cfg = OriginConfig {
        node: OriginNodeConfig {
            name: "origin-m2".into(),
            data_dir: panel_dir.clone(),
        },
        origin: OriginServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            default_upstream: format!("http://{gw_addr}"),
            shared_secret: "m2-secret".into(),
            tls_cert_path: None,
            tls_key_path: None,
            base_cache_mb: 16,
            blob_cache_mb: 16,
            chunk_cache_mb: 16,
            quic_listen_addr: None,
            max_decompressed_mb: 32,
            decompress_concurrency: 2,
            auth_max_skew_secs: 120,
            request_timeout_secs: 30,
            routes: vec![],
        },
        panel: PanelConfig::default(),
    };
    let origin = OriginServer::bind(origin_cfg).await.unwrap();
    let origin_addr = origin.local_addr;
    tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    // 2. Start Panel
    let panel_cfg = PanelConfig {
        enabled: true,
        listen_addr: "127.0.0.1:0".into(),
        admin_username: "admin".into(),
        admin_password: Some("test-pass-123".into()),
        public_hub_url: None,
        public_origin_url: Some(format!("http://{origin_addr}")),
        origin_shared_secret: Some("m2-secret".into()),
        metrics_token: None,
        ..Default::default()
    };
    let panel = PanelServer::bind(panel_dir, panel_cfg).await.unwrap();
    let panel_addr = panel.local_addr;
    tokio::spawn(async move {
        let _ = panel.serve().await;
    });

    let client = build_origin_client();

    // 3. Admin Login -> token
    let login_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/auth/login"))
        .header(CONTENT_TYPE, "application/json")
        .body(boxed_full(Bytes::from(
            r#"{"username":"admin","password":"test-pass-123"}"#,
        )))
        .unwrap();
    let login_resp = client.request(login_req).await.unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_json: serde_json::Value =
        serde_json::from_slice(&login_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let admin_token = login_json["token"].as_str().unwrap().to_string();

    // 4. Create one-time Bootstrap Token
    let boot_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/nodes/bootstrap-token"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"name":"edge-hk-01","billing_mode":"out_only"}"#,
        )))
        .unwrap();
    let boot_resp = client.request(boot_req).await.unwrap();
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let boot_json: serde_json::Value =
        serde_json::from_slice(&boot_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let bootstrap_token = boot_json["bootstrap_token"].as_str().unwrap().to_string();
    assert!(bootstrap_token.starts_with("vgk_boot_"));

    // 5. Start Edge with Bootstrap Token + 5s rollup interval
    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-hk-01".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: edge_dir,
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig {
            role: EdgeRole::ServerProxy,
        },
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_addr}"),
            shared_secret: "m2-secret".into(),
            id: Some("origin-m2".into()),
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: Default::default(),
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 15,
        },
        origins: Vec::new(),
        hub: Some(EdgeHubConfig {
            url: format!("http://{panel_addr}"),
            bootstrap_token: Some(bootstrap_token),
            node_token: None,
            rollup_interval_secs: 5,
        }),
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
    let edge_state = edge.state.clone();
    tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    // Wait for Edge to register & connect WSS to Panel
    let mut node_id = String::new();
    let mut reported_version = String::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let nodes_req = Request::builder()
            .method(Method::GET)
            .uri(format!("http://{panel_addr}/api/nodes"))
            .header(AUTHORIZATION, format!("Bearer {admin_token}"))
            .body(boxed_full(Bytes::new()))
            .unwrap();
        let nr = client.request(nodes_req).await.unwrap();
        let nj: serde_json::Value =
            serde_json::from_slice(&nr.into_body().collect().await.unwrap().to_bytes()).unwrap();
        if let Some(arr) = nj["nodes"].as_array()
            && let Some(first) = arr.first()
            && first["status"] == "online"
            && first["runtime_stats"]["version"]
                .as_str()
                .is_some_and(|v| !v.is_empty())
        {
            node_id = first["id"].as_str().unwrap().to_string();
            reported_version = first["runtime_stats"]["version"]
                .as_str()
                .unwrap()
                .to_string();
            break;
        }
    }
    assert!(!node_id.is_empty(), "Edge failed to register & connect WSS");
    assert_eq!(
        reported_version,
        env!("CARGO_PKG_VERSION"),
        "Edge heartbeat must report running version for OTA fleet management"
    );

    // 5b. Verify remote upgrade input validation & offline node rejection
    let bad_ver_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/nodes/{node_id}/upgrade"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"target_version":"../evil;rm -rf /"}"#,
        )))
        .unwrap();
    let bad_ver_resp = client.request(bad_ver_req).await.unwrap();
    assert_eq!(bad_ver_resp.status(), StatusCode::BAD_REQUEST);

    let offline_upg_req = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "http://{panel_addr}/api/nodes/nonexistent-node/upgrade"
        ))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(r#"{"target_version":"v0.3.0"}"#)))
        .unwrap();
    let offline_upg_resp = client.request(offline_upg_req).await.unwrap();
    assert_eq!(offline_upg_resp.status(), StatusCode::CONFLICT);

    // 5c. Verify v0.3.1 node grouping metadata PATCH, online DELETE guard, filtered overview & alerts API
    let patch_node_req = Request::builder()
        .method(Method::PATCH)
        .uri(format!("http://{panel_addr}/api/nodes/{node_id}"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"display_name":"HK Primary","group_name":"hk-cn2","tags":["prod","cn2"],"note":"tier-1","unit_price_per_gib":0.75}"#,
        )))
        .unwrap();
    let patch_resp = client.request(patch_node_req).await.unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patch_json: serde_json::Value =
        serde_json::from_slice(&patch_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(patch_json["node"]["group_name"], "hk-cn2");
    assert_eq!(patch_json["node"]["display_name"], "HK Primary");

    // Deleting a currently-online node MUST be blocked with 409 Conflict!
    let del_online_req = Request::builder()
        .method(Method::DELETE)
        .uri(format!("http://{panel_addr}/api/nodes/{node_id}"))
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let del_online_resp = client.request(del_online_req).await.unwrap();
    assert_eq!(del_online_resp.status(), StatusCode::CONFLICT);

    // Alert channels SSRF guard blocks loopback & accepts valid HTTPS webhook with masked preview
    let ssrf_ch_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/alerts/channels"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"name":"bad","kind":"webhook","target_url":"http://127.0.0.1:9090/api/auth/me"}"#,
        )))
        .unwrap();
    let ssrf_ch_resp = client.request(ssrf_ch_req).await.unwrap();
    assert_eq!(ssrf_ch_resp.status(), StatusCode::BAD_REQUEST);

    let ok_ch_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/alerts/channels"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"name":"ops-hook","kind":"feishu","target_url":"https://open.feishu.cn/open-apis/bot/v2/hook/secret1234567890"}"#,
        )))
        .unwrap();
    let ok_ch_resp = client.request(ok_ch_req).await.unwrap();
    assert_eq!(ok_ch_resp.status(), StatusCode::OK);
    let ok_ch_json: serde_json::Value =
        serde_json::from_slice(&ok_ch_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(
        ok_ch_json["channel"]["target_preview"]
            .as_str()
            .unwrap()
            .ends_with("****7890")
    );

    // Prometheus /metrics exposes group label and alert gauge
    let prom_req = Request::builder()
        .method(Method::GET)
        .uri(format!("http://{panel_addr}/metrics"))
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let prom_resp = client.request(prom_req).await.unwrap();
    assert_eq!(prom_resp.status(), StatusCode::OK);
    let prom_txt = String::from_utf8(
        prom_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(prom_txt.contains("velogate_panel_alerts_24h"));
    assert!(prom_txt.contains(r#"velogate_node_online{node="edge-hk-01",group="hk-cn2"} 1"#));
    assert!(
        !edge_state.telemetry.is_live_subscribed(),
        "Live Inspector must stay OFF when no viewer is connected (zero idle OUT)"
    );

    // 6. Open Live Inspector WS -> Edge automatically enables live subscription!
    let live_ws_url =
        format!("ws://{panel_addr}/api/live/ws?node_id={node_id}&token={admin_token}");
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&live_ws_url)
        .await
        .unwrap();

    for _ in 0..20 {
        if edge_state.telemetry.is_live_subscribed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(edge_state.telemetry.is_live_subscribed());

    // Send a request (>16 KiB default panel min_compress_bytes) through Edge -> receives gzip SSE + LiveTrace on WS!
    let payload = Bytes::from("hello velogate m2 live inspector ".repeat(700));
    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer sk-hot-key"));
    h.insert(USER_AGENT, HeaderValue::from_static("claude-cli/2.1"));
    h.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));

    let mut req1 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .body(boxed_full(payload.clone()))
        .unwrap();
    *req1.headers_mut() = h.clone();
    let r1 = client.request(req1).await.unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(
        r1.headers()
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let _ = r1.into_body().collect().await.unwrap();

    // Receive live trace over WebSocket!
    let ws_msg = tokio::time::timeout(Duration::from_secs(3), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(txt) = ws_msg else {
        panic!("expected text live trace JSON");
    };
    let trace: LiveTraceSample = serde_json::from_str(&txt).unwrap();
    assert_eq!(trace.path, "/v1/messages");
    assert_eq!(trace.status, 200);
    assert!(trace.raw_up_bytes >= 5000);
    assert!(trace.wire_up_bytes < trace.raw_up_bytes);

    // Close Live Inspector WS -> Edge immediately disables live subscription!
    drop(ws_stream);
    for _ in 0..20 {
        if !edge_state.telemetry.is_live_subscribed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !edge_state.telemetry.is_live_subscribed(),
        "Edge must disable live streaming immediately after viewer closes page"
    );

    // 7. Hot-push API Key kill-switch from Panel -> takes effect on Edge in sub-second!
    let ks_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/policies/key-override"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"key_input":"sk-hot-key","label":"broken-relay","force_return_encoding":"off","force_delta":"auto","note":"test"}"#,
        )))
        .unwrap();
    let ks_resp = client.request(ks_req).await.unwrap();
    assert_eq!(ks_resp.status(), StatusCode::OK);

    for _ in 0..20 {
        if edge_state.current_policy_version() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(edge_state.current_policy_version() >= 2);

    // Next request with same whitelisted UA + sk-hot-key must now return plaintext!
    let mut req2 = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{edge_addr}/v1/messages"))
        .body(boxed_full(payload))
        .unwrap();
    *req2.headers_mut() = h;
    let r2 = client.request(req2).await.unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    assert!(
        r2.headers().get(CONTENT_ENCODING).is_none(),
        "Hot-pushed API key kill-switch must force plaintext immediately"
    );
    let _ = r2.into_body().collect().await.unwrap();

    // 8. Wait for 5s rollup to persist into SQLite and appear in /api/overview!
    let mut got_reqs = 0u64;
    for _ in 0..70 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let ov_req = Request::builder()
            .method(Method::GET)
            .uri(format!("http://{panel_addr}/api/overview?range=1h"))
            .header(AUTHORIZATION, format!("Bearer {admin_token}"))
            .body(boxed_full(Bytes::new()))
            .unwrap();
        let ov_resp = client.request(ov_req).await.unwrap();
        let ov_json: serde_json::Value =
            serde_json::from_slice(&ov_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        got_reqs = ov_json["totals"]["req_count"].as_u64().unwrap_or(0);
        if got_reqs >= 2 {
            break;
        }
    }
    assert!(
        got_reqs >= 2,
        "expected rolled-up requests in /api/overview, got {got_reqs}"
    );

    // 9. Verify Panel auth hardening: brute-force login rate limit (429) & password rotation
    for _ in 0..8 {
        let bad_req = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{panel_addr}/api/auth/login"))
            .header(CONTENT_TYPE, "application/json")
            .header("x-real-ip", "203.0.113.77")
            .body(boxed_full(Bytes::from(
                r#"{"username":"admin","password":"wrong-password"}"#,
            )))
            .unwrap();
        let bad_resp = client.request(bad_req).await.unwrap();
        assert_eq!(bad_resp.status(), StatusCode::UNAUTHORIZED);
    }
    let blocked_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/auth/login"))
        .header(CONTENT_TYPE, "application/json")
        .header("x-real-ip", "203.0.113.77")
        .header("cf-connecting-ip", "9.9.9.9")
        .body(boxed_full(Bytes::from(
            r#"{"username":"admin","password":"test-pass-123"}"#,
        )))
        .unwrap();
    let blocked_resp = client.request(blocked_req).await.unwrap();
    assert_eq!(
        blocked_resp.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "spoofed CF-Connecting-IP must NOT bypass local reverse-proxy rate limiter"
    );

    // Malformed non-ASCII `sha256:` key override must return 400 cleanly (zero UTF-8 slice panic).
    let bad_utf8_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/policies/key-override"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .body(boxed_full(Bytes::from(
            r#"{"key_input":"sha256:中文测试1234","label":"","force_return_encoding":"off","force_delta":"auto","note":""}"#,
        )))
        .unwrap();
    let bad_utf8_resp = client.request(bad_utf8_req).await.unwrap();
    assert_eq!(bad_utf8_resp.status(), StatusCode::BAD_REQUEST);

    let chg_req = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{panel_addr}/api/auth/change-password"))
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .header("x-forwarded-proto", "https")
        .body(boxed_full(Bytes::from(
            r#"{"old_password":"test-pass-123","new_password":"rotated-pass-456"}"#,
        )))
        .unwrap();
    let chg_resp = client.request(chg_req).await.unwrap();
    assert_eq!(chg_resp.status(), StatusCode::OK);
    let set_cookie = chg_resp
        .headers()
        .get(http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        set_cookie.contains("Secure") && set_cookie.contains("HttpOnly"),
        "HTTPS forwarded login/password-change must set Secure + HttpOnly cookie: {set_cookie}"
    );
    let chg_body: serde_json::Value =
        serde_json::from_slice(&chg_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let new_token = chg_body["token"].as_str().unwrap().to_string();

    // Old 7-day token MUST be immediately revoked after password rotation!
    let old_me = client
        .request(
            Request::builder()
                .method(Method::GET)
                .uri(format!("http://{panel_addr}/api/auth/me"))
                .header(AUTHORIZATION, format!("Bearer {admin_token}"))
                .body(boxed_full(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_me.status(), StatusCode::UNAUTHORIZED);

    let new_me = client
        .request(
            Request::builder()
                .method(Method::GET)
                .uri(format!("http://{panel_addr}/api/auth/me"))
                .header(AUTHORIZATION, format!("Bearer {new_token}"))
                .body(boxed_full(Bytes::new()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_me.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&tmp_root);
}
