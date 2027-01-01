#![allow(clippy::unwrap_used)]

use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use vg_edge::EdgeServer;
use vg_edge::http_client::build_origin_client;
use vg_origin::OriginServer;
use vg_proto::auth::now_unix_secs;
use vg_proto::config::{
    EdgeLimitsConfig, EdgeModeConfig, EdgeNodeConfig, EdgeOriginLinkConfig, ListenConfig,
    OriginNodeConfig, OriginServerConfig, PanelConfig, ReturnPolicyConfig,
};
use vg_proto::headers::{X_VG_AUTH, X_VG_NODE_ID, X_VG_REQ_ID};
use vg_proto::{BillingMode, EdgeConfig, OriginConfig, OriginTransportMode, sign_auth};
use vg_sse::boxed_full;

#[tokio::test]
async fn edge_and_origin_expose_prometheus_metrics_with_auth_boundary() {
    let secret = "prom-test-secret";
    let origin_cfg = OriginConfig {
        node: OriginNodeConfig {
            name: "origin-prom".into(),
            data_dir: std::env::temp_dir().join("vg-prom-origin"),
        },
        origin: OriginServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            default_upstream: "http://127.0.0.1:9".into(),
            shared_secret: secret.into(),
            tls_cert_path: None,
            tls_key_path: None,
            base_cache_mb: 16,
            blob_cache_mb: 16,
            chunk_cache_mb: 16,
            quic_listen_addr: None,
            max_decompressed_mb: 8,
            decompress_concurrency: 2,
            auth_max_skew_secs: 120,
            request_timeout_secs: 30,
            routes: Vec::new(),
        },
        panel: PanelConfig::default(),
    };

    let origin = OriginServer::bind(origin_cfg).await.unwrap();
    let origin_addr = origin.local_addr;
    let origin_task = tokio::spawn(async move {
        let _ = origin.serve().await;
    });

    let edge_cfg = EdgeConfig {
        node: EdgeNodeConfig {
            name: "edge-prom".into(),
            billing_mode: BillingMode::OutOnly,
            wan_iface: "lo".into(),
            state_dir: std::env::temp_dir().join("vg-prom-edge"),
        },
        listen: ListenConfig {
            addr: "127.0.0.1:0".into(),
        },
        mode: EdgeModeConfig::default(),
        origin: EdgeOriginLinkConfig {
            url: format!("http://{origin_addr}"),
            shared_secret: secret.into(),
            id: None,
            capability_refresh_secs: 60,
            request_timeout_secs: 30,
            transport: OriginTransportMode::Http1,
            quic_addr: None,
            fail_threshold: 2,
            cooldown_secs: 10,
        },
        origins: Vec::new(),
        hub: None,
        limits: EdgeLimitsConfig::default(),
        return_policy: ReturnPolicyConfig::default(),
        upgrade: Default::default(),
    };

    let edge = EdgeServer::bind(edge_cfg).await.unwrap();
    let edge_addr = edge.local_addr;
    let edge_task = tokio::spawn(async move {
        let _ = edge.serve().await;
    });

    let client = build_origin_client();

    // 1. Edge loopback /metrics responds 200 with Prometheus text exposition format.
    let edge_req = Request::builder()
        .method(Method::GET)
        .uri(format!("http://{edge_addr}/metrics"))
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let edge_resp = client.request(edge_req).await.unwrap();
    assert_eq!(edge_resp.status(), StatusCode::OK);
    let ct = edge_resp
        .headers()
        .get(http::header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.starts_with("text/plain"));
    let edge_body = String::from_utf8(
        edge_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(edge_body.contains("velogate_edge_requests_total "));
    assert!(edge_body.contains("velogate_edge_base_cache_bytes "));

    // 2. Origin /metrics MUST reject unauthenticated requests (trust boundary invariant).
    let unauth_req = Request::builder()
        .method(Method::GET)
        .uri(format!("http://{origin_addr}/metrics"))
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let unauth_resp = client.request(unauth_req).await.unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 3. Authenticated Origin /metrics returns 200 with cache metrics.
    let auth = sign_auth(secret, "edge-prom", "prom-req-1", now_unix_secs());
    let auth_req = Request::builder()
        .method(Method::GET)
        .uri(format!("http://{origin_addr}/metrics"))
        .header(X_VG_AUTH, auth)
        .header(X_VG_NODE_ID, "edge-prom")
        .header(X_VG_REQ_ID, "prom-req-1")
        .body(boxed_full(Bytes::new()))
        .unwrap();
    let auth_resp = client.request(auth_req).await.unwrap();
    assert_eq!(auth_resp.status(), StatusCode::OK);
    let origin_body = String::from_utf8(
        auth_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(origin_body.contains("velogate_origin_base_cache_bytes "));
    assert!(origin_body.contains("velogate_origin_chunk_cache_entries "));

    edge_task.abort();
    origin_task.abort();
}
