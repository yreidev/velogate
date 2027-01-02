use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use http::{Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use tracing::{info, warn};
use ulid::Ulid;
use vg_cache::{EdgeBaseCache, EdgeBlobIndex, EdgeChunkIndex, SessionKey};
use vg_proto::auth::now_unix_secs;
use vg_proto::headers::{X_VG_AUTH, X_VG_NODE_ID, X_VG_REQ_ID};
use vg_proto::{
    EdgeConfig, HasBlobsHttpReq, HasBlobsHttpResp, ORIGIN_LINK_HAS_BLOBS_PATH,
    OriginEndpointConfig, OriginTransportMode, encode_sha256_hex, sign_auth,
};
use vg_sse::boxed_full;
use xxhash_rust::xxh3::xxh3_64;

use crate::caps::CapabilityTracker;
use crate::http_client::{
    OriginHttpClient, SocketMonitor, build_h2_origin_client, build_monitored_origin_client,
};
use crate::quic_client::OriginQuicLink;
use crate::telemetry::now_unix_ms;

const QUIC_FALLBACK_INITIAL_MS: i64 = 30_000;
const QUIC_FALLBACK_MAX_MS: i64 = 300_000;

/// Single Origin endpoint with its own transport client, capability tracker, QUIC tunnel,
/// and circuit-breaker health state.
pub struct OriginTarget {
    pub id: Arc<str>,
    pub uri: Uri,
    pub shared_secret: String,
    pub weight: u32,
    pub transport: OriginTransportMode,
    pub client: OriginHttpClient,
    pub quic_link: Option<Arc<OriginQuicLink>>,
    pub socket_monitor: Arc<SocketMonitor>,
    pub caps: Arc<CapabilityTracker>,
    consecutive_failures: AtomicU32,
    ejected_until_ms: AtomicI64,
    quic_consecutive_failures: AtomicU32,
    quic_degraded_until_ms: AtomicI64,
    fail_threshold: u32,
    cooldown_ms: i64,
    node_name: String,
}

impl OriginTarget {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        ep: &OriginEndpointConfig,
        node_name: &str,
        default_secret: &str,
        fail_threshold: u32,
        cooldown_secs: u64,
        base_cache: Arc<EdgeBaseCache>,
        blob_index: Arc<EdgeBlobIndex>,
        chunk_index: Arc<EdgeChunkIndex>,
    ) -> anyhow::Result<Arc<Self>> {
        let uri: Uri = ep
            .url
            .parse()
            .with_context(|| format!("invalid origin url '{}'", ep.url))?;
        let id: Arc<str> = Arc::from(ep.id.clone());
        let shared_secret = if ep.shared_secret.is_empty() {
            default_secret.to_string()
        } else {
            ep.shared_secret.clone()
        };

        let socket_monitor = SocketMonitor::new();
        let client = match ep.transport {
            OriginTransportMode::OriginLinkH2 | OriginTransportMode::OriginLinkQuic => {
                build_h2_origin_client(Some(Arc::clone(&socket_monitor)))
            }
            OriginTransportMode::Http1 => {
                build_monitored_origin_client(Some(Arc::clone(&socket_monitor)))
            }
        };

        let caps = CapabilityTracker::new(
            uri.clone(),
            node_name.to_string(),
            shared_secret.clone(),
            client.clone(),
        );

        let quic_link = if ep.transport == OriginTransportMode::OriginLinkQuic {
            if let Some(qaddr) = ep.quic_addr.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(OriginQuicLink::new(
                    Arc::clone(&id),
                    qaddr.trim().to_string(),
                    node_name.to_string(),
                    shared_secret.clone(),
                    Arc::clone(&caps),
                    base_cache,
                    blob_index,
                    chunk_index,
                )?)
            } else {
                None
            }
        } else {
            None
        };

        Ok(Arc::new(Self {
            id,
            uri,
            shared_secret,
            weight: ep.weight.max(1),
            transport: ep.transport,
            client,
            quic_link,
            socket_monitor,
            caps,
            consecutive_failures: AtomicU32::new(0),
            ejected_until_ms: AtomicI64::new(0),
            quic_consecutive_failures: AtomicU32::new(0),
            quic_degraded_until_ms: AtomicI64::new(0),
            fail_threshold: fail_threshold.max(1),
            cooldown_ms: (cooldown_secs.max(3) * 1000) as i64,
            node_name: node_name.to_string(),
        }))
    }

    pub fn is_healthy(&self) -> bool {
        let until = self.ejected_until_ms.load(Ordering::Acquire);
        until == 0 || now_unix_ms() >= until
    }

    /// Whether the HTTP fallback/primary transport uses multiplexed HTTP/2 (`origin_link_h2` or
    /// `origin_link_quic` falling back to TCP TLS `:9443`).
    pub fn uses_h2_http(&self) -> bool {
        matches!(
            self.transport,
            OriginTransportMode::OriginLinkH2 | OriginTransportMode::OriginLinkQuic
        )
    }

    /// Whether QUIC UDP transport is configured AND not currently in degraded TCP fallback cooldown.
    pub fn is_quic_active(&self) -> bool {
        if self.quic_link.is_none() {
            return false;
        }
        let until = self.quic_degraded_until_ms.load(Ordering::Acquire);
        until == 0 || now_unix_ms() >= until
    }

    /// Returns the QUIC tunnel handle only when QUIC is active (not degraded to TCP H2 fallback).
    pub fn active_quic_link(&self) -> Option<&Arc<OriginQuicLink>> {
        if self.is_quic_active() {
            self.quic_link.as_ref()
        } else {
            None
        }
    }

    /// Returns `true` when a degraded QUIC tunnel's cooldown window has elapsed and it is ready
    /// for a background UDP recovery probe.
    pub fn is_quic_recovery_due(&self) -> bool {
        if self.quic_link.is_none() {
            return false;
        }
        let until = self.quic_degraded_until_ms.load(Ordering::Acquire);
        until > 0 && now_unix_ms() >= until
    }

    /// Trip the QUIC-only circuit breaker so subsequent requests immediately route over TCP H2
    /// (`:9443`) with zero UDP timeout delay while backing off recovery probes (`30s -> 300s`).
    pub fn mark_quic_degraded(&self, reason: &str) {
        let fails = self
            .quic_consecutive_failures
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let shift = fails.saturating_sub(1).min(4);
        let backoff_ms =
            (QUIC_FALLBACK_INITIAL_MS.saturating_mul(1i64 << shift)).min(QUIC_FALLBACK_MAX_MS);
        let until = now_unix_ms().saturating_add(backoff_ms);
        self.quic_degraded_until_ms.store(until, Ordering::Release);
        warn!(
            origin = %self.id,
            consecutive_quic_failures = fails,
            cooldown_ms = backoff_ms,
            error = %reason,
            "QUIC origin-link degraded; falling back to TCP HTTP/2 until UDP recovers"
        );
    }

    /// Clear QUIC degraded state after a successful QUIC request or background probe.
    pub fn mark_quic_recovered(&self) {
        self.quic_consecutive_failures.store(0, Ordering::Release);
        let prev = self.quic_degraded_until_ms.swap(0, Ordering::AcqRel);
        if prev > 0 {
            info!(
                origin = %self.id,
                "QUIC origin-link recovered; resuming UDP QUIC transport from TCP HTTP/2 fallback"
            );
        }
    }

    pub fn mark_success(&self) {
        self.consecutive_failures.store(0, Ordering::Release);
        self.ejected_until_ms.store(0, Ordering::Release);
    }

    pub fn mark_failure(&self) {
        let fails = self.consecutive_failures.fetch_add(1, Ordering::AcqRel) + 1;
        if fails >= self.fail_threshold {
            let until = now_unix_ms() + self.cooldown_ms;
            self.ejected_until_ms.store(until, Ordering::Release);
            warn!(
                origin = %self.id,
                consecutive_failures = fails,
                cooldown_ms = self.cooldown_ms,
                "Ejected unhealthy Origin from consistent-hash pool"
            );
        }
    }

    pub async fn probe_once(&self) -> bool {
        if let Some(ref quic) = self.quic_link {
            let until = self.quic_degraded_until_ms.load(Ordering::Acquire);
            let should_probe_quic = until == 0 || now_unix_ms() >= until;
            if should_probe_quic {
                match quic.probe_connect().await {
                    Ok(()) => {
                        self.mark_quic_recovered();
                        self.mark_success();
                        return true;
                    }
                    Err(e) => {
                        self.mark_quic_degraded(&e.to_string());
                        // Seamless fallback: immediately probe TCP HTTP/2 (:9443) so Edge stays
                        // healthy & protocol-compatible even when UDP :9444 is blocked!
                    }
                }
            }
        }
        let ok = self.caps.probe_once().await;
        if ok {
            self.mark_success();
        }
        ok
    }

    /// Lightweight `HasBlobs` existence pre-probe (uses QUIC Control Stream 0 when available and
    /// healthy, otherwise automatically falls back to `POST /__vg/link/has-blobs` over H2/HTTP).
    pub async fn has_blobs(
        &self,
        tenant_scope: [u8; 8],
        hashes: Vec<[u8; 32]>,
    ) -> Option<Vec<bool>> {
        if hashes.is_empty() {
            return Some(Vec::new());
        }
        if let Some(quic) = self.active_quic_link() {
            if let Some(present) = quic.has_blobs(tenant_scope, hashes.clone()).await {
                return Some(present);
            }
            self.mark_quic_degraded("QUIC HasBlobs pre-probe failed");
        }

        let scheme = self.uri.scheme_str().unwrap_or("http");
        let authority = self.uri.authority()?;
        let uri: Uri = format!("{scheme}://{authority}{ORIGIN_LINK_HAS_BLOBS_PATH}")
            .parse()
            .ok()?;
        let req_id = Ulid::generate().to_string();
        let auth = sign_auth(
            &self.shared_secret,
            &self.node_name,
            &req_id,
            now_unix_secs(),
        );
        let body = serde_json::to_vec(&HasBlobsHttpReq {
            tenant_scope_hex: hex::encode(tenant_scope),
            hashes_hex: hashes.iter().map(encode_sha256_hex).collect(),
        })
        .ok()?;
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(X_VG_NODE_ID, &self.node_name)
            .header(X_VG_REQ_ID, &req_id)
            .header(X_VG_AUTH, &auth)
            .body(boxed_full(Bytes::from(body)))
            .ok()?;

        let resp = tokio::time::timeout(Duration::from_millis(800), self.client.request(req))
            .await
            .ok()?
            .ok()?;
        if resp.status() != StatusCode::OK {
            return None;
        }
        let raw = resp.into_body().collect().await.ok()?.to_bytes();
        let parsed: HasBlobsHttpResp = serde_json::from_slice(&raw).ok()?;
        Some(parsed.present)
    }
}

/// Multi-Origin pool with Rendezvous (HRW) consistent hashing keyed by `SessionKey`
/// and automatic fault ejection + background recovery.
pub struct OriginPool {
    targets: Vec<Arc<OriginTarget>>,
}

impl OriginPool {
    pub fn from_config(
        config: &EdgeConfig,
        base_cache: Arc<EdgeBaseCache>,
        blob_index: Arc<EdgeBlobIndex>,
        chunk_index: Arc<EdgeChunkIndex>,
    ) -> anyhow::Result<Self> {
        let endpoints: Vec<OriginEndpointConfig> = if !config.origins.is_empty() {
            config.origins.clone()
        } else {
            vec![OriginEndpointConfig {
                id: config
                    .origin
                    .id
                    .clone()
                    .unwrap_or_else(|| config.origin.url.clone()),
                url: config.origin.url.clone(),
                shared_secret: config.origin.shared_secret.clone(),
                weight: 100,
                transport: config.origin.transport,
                quic_addr: config.origin.quic_addr.clone(),
            }]
        };
        Self::from_endpoints(
            &endpoints,
            &config.node.name,
            &config.origin.shared_secret,
            config.origin.fail_threshold,
            config.origin.cooldown_secs,
            base_cache,
            blob_index,
            chunk_index,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_endpoints(
        endpoints: &[OriginEndpointConfig],
        node_name: &str,
        default_secret: &str,
        fail_threshold: u32,
        cooldown_secs: u64,
        base_cache: Arc<EdgeBaseCache>,
        blob_index: Arc<EdgeBlobIndex>,
        chunk_index: Arc<EdgeChunkIndex>,
    ) -> anyhow::Result<Self> {
        let mut targets = Vec::with_capacity(endpoints.len());
        for ep in endpoints {
            targets.push(OriginTarget::build(
                ep,
                node_name,
                default_secret,
                fail_threshold,
                cooldown_secs,
                Arc::clone(&base_cache),
                Arc::clone(&blob_index),
                Arc::clone(&chunk_index),
            )?);
        }
        anyhow::ensure!(!targets.is_empty(), "origin pool must not be empty");
        Ok(Self { targets })
    }

    pub fn targets(&self) -> &[Arc<OriginTarget>] {
        &self.targets
    }

    pub fn primary(&self) -> Arc<OriginTarget> {
        Arc::clone(&self.targets[0])
    }

    pub fn any_compatible(&self) -> bool {
        self.targets
            .iter()
            .any(|t| t.caps.current().protocol_compatible)
    }

    /// Drain exact monotonic `(l3_out_bytes, lost_packets)` deltas across all QUIC targets
    /// once per rollup interval, eliminating N× concurrent stream overcounting.
    pub fn drain_quic_rollup_deltas(&self) -> (u64, u64) {
        let mut total_l3 = 0u64;
        let mut total_retrans = 0u64;
        for t in &self.targets {
            if let Some(ref q) = t.quic_link {
                let (l3, retrans) = q.drain_rollup_transport_delta();
                total_l3 = total_l3.saturating_add(l3);
                total_retrans = total_retrans.saturating_add(retrans);
            }
        }
        (total_l3, total_retrans)
    }

    /// Return Origin candidates ordered by Rendezvous (HRW) consistent hash for `session_key`,
    /// with healthy Origins strictly ahead of temporarily ejected Origins.
    pub fn select_candidates(&self, session_key: &SessionKey) -> Vec<Arc<OriginTarget>> {
        if self.targets.len() == 1 {
            return vec![Arc::clone(&self.targets[0])];
        }

        let mut healthy: Vec<(f64, Arc<OriginTarget>)> = Vec::with_capacity(self.targets.len());
        let mut ejected: Vec<(f64, Arc<OriginTarget>)> = Vec::new();

        for target in &self.targets {
            let score = hrw_score(session_key, &target.id, target.weight);
            if target.is_healthy() {
                healthy.push((score, Arc::clone(target)));
            } else {
                ejected.push((score, Arc::clone(target)));
            }
        }

        healthy.sort_by(|a, b| b.0.total_cmp(&a.0));
        ejected.sort_by(|a, b| b.0.total_cmp(&a.0));

        healthy.into_iter().chain(ejected).map(|(_, t)| t).collect()
    }

    pub async fn probe_all(&self) {
        for t in &self.targets {
            let ok = t.probe_once().await;
            info!(
                origin = %t.id,
                transport = ?t.transport,
                compatible = ok,
                "Initial Origin probe finished"
            );
        }
    }
}

/// Standard Weighted Rendezvous Hashing (WRH): `score = -weight / ln(u)`, where `u ∈ (0, 1)`.
///
/// Guarantees exact proportional traffic distribution matching `weight_i / sum(weight)`
/// (unlike linear `hash * weight`, which distorts `[200, 100]` to 75%/25% instead of 66.7%/33.3%).
fn hrw_score(session: &SessionKey, origin_id: &str, weight: u32) -> f64 {
    let mut buf =
        Vec::with_capacity(8 + session.session_id.len() + session.path.len() + origin_id.len() + 8);
    buf.extend_from_slice(&session.tenant_scope);
    if !session.session_id.is_empty() {
        buf.extend_from_slice(session.session_id.as_bytes());
    }
    buf.extend_from_slice(session.path.as_bytes());
    buf.push(0xff);
    buf.extend_from_slice(origin_id.as_bytes());
    let h = xxh3_64(&buf);
    // Map uniform u64 strictly into (0, 1) using 53-bit IEEE-754 mantissa precision.
    let u = (((h >> 11) as f64) + 0.5) / ((1u64 << 53) as f64);
    -(weight.max(1) as f64) / u.ln()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vg_proto::config::EdgeNodeConfig;
    use vg_proto::config::EdgeOriginLinkConfig;
    use vg_proto::config::ListenConfig;

    #[test]
    fn consistent_hash_is_sticky_and_ejects_failed_origin() {
        let base_cache = EdgeBaseCache::new(1024 * 1024, 4);
        let blob_index = EdgeBlobIndex::new(1024);
        let chunk_index = EdgeChunkIndex::new(1024);
        let cfg = EdgeConfig {
            node: EdgeNodeConfig {
                name: "edge-test".into(),
                billing_mode: Default::default(),
                wan_iface: "lo".into(),
                state_dir: std::path::PathBuf::from("/tmp/vg-pool-test"),
            },
            listen: ListenConfig {
                addr: "127.0.0.1:0".into(),
            },
            mode: Default::default(),
            origin: EdgeOriginLinkConfig {
                url: "http://127.0.0.1:19443".into(),
                shared_secret: "sec".into(),
                id: None,
                capability_refresh_secs: 60,
                request_timeout_secs: 30,
                transport: OriginTransportMode::Http1,
                quic_addr: None,
                fail_threshold: 2,
                cooldown_secs: 15,
            },
            origins: vec![
                OriginEndpointConfig {
                    id: "origin-a".into(),
                    url: "http://127.0.0.1:19443".into(),
                    shared_secret: "sec".into(),
                    weight: 100,
                    transport: OriginTransportMode::Http1,
                    quic_addr: None,
                },
                OriginEndpointConfig {
                    id: "origin-b".into(),
                    url: "http://127.0.0.1:19444".into(),
                    shared_secret: "sec".into(),
                    weight: 100,
                    transport: OriginTransportMode::Http1,
                    quic_addr: None,
                },
            ],
            hub: None,
            limits: Default::default(),
            return_policy: Default::default(),
            upgrade: Default::default(),
        };

        let pool = OriginPool::from_config(&cfg, base_cache, blob_index, chunk_index).unwrap();
        let sk = SessionKey {
            tenant_scope: [1u8; 8],
            session_id: "sess-sticky-001".into(),
            path: "/v1/messages".into(),
        };

        let first = pool.select_candidates(&sk);
        let second = pool.select_candidates(&sk);
        assert_eq!(first[0].id, second[0].id, "HRW hash must be deterministic");

        // Eject primary target -> secondary automatically becomes candidate #0!
        let primary_id = first[0].id.clone();
        first[0].mark_failure();
        first[0].mark_failure();
        let failover = pool.select_candidates(&sk);
        assert_ne!(
            failover[0].id, primary_id,
            "ejected Origin must move behind healthy peer"
        );
    }

    #[test]
    fn weighted_hrw_distributes_proportionally_to_weights() {
        let mut hits_a = 0usize;
        let total = 10_000usize;
        for i in 0..total {
            let sk = SessionKey {
                tenant_scope: (i as u64).to_be_bytes(),
                session_id: format!("sess-{i}"),
                path: "/v1/messages".into(),
            };
            let sa = hrw_score(&sk, "origin-a", 200);
            let sb = hrw_score(&sk, "origin-b", 100);
            if sa >= sb {
                hits_a += 1;
            }
        }
        let share_a = (hits_a as f64) / (total as f64);
        assert!(
            (0.64..=0.69).contains(&share_a),
            "expected ~66.7% traffic share for 200:100 weighted HRW, got {:.2}%",
            share_a * 100.0
        );
    }

    #[tokio::test]
    async fn quic_degraded_circuit_breaker_backs_off_and_recovers() {
        let base_cache = EdgeBaseCache::new(1024 * 1024, 4);
        let blob_index = EdgeBlobIndex::new(1024);
        let chunk_index = EdgeChunkIndex::new(1024);
        let ep = OriginEndpointConfig {
            id: "origin-quic-test".into(),
            url: "http://127.0.0.1:19443".into(),
            shared_secret: "sec".into(),
            weight: 100,
            transport: OriginTransportMode::OriginLinkQuic,
            quic_addr: Some("127.0.0.1:19444".into()),
        };
        let target = OriginTarget::build(
            &ep,
            "edge-test",
            "sec",
            2,
            15,
            base_cache,
            blob_index,
            chunk_index,
        )
        .unwrap();

        assert!(target.uses_h2_http());
        assert!(target.is_quic_active());
        assert!(!target.is_quic_recovery_due());

        target.mark_quic_degraded("simulated UDP drop");
        assert!(!target.is_quic_active());
        assert!(target.active_quic_link().is_none());
        // Origin itself stays healthy for TCP H2 fallback!
        assert!(target.is_healthy());

        // Second failure backs off further (60s), capped at 300s
        let first_until = target.quic_degraded_until_ms.load(Ordering::Acquire);
        target.mark_quic_degraded("still blocked");
        let second_until = target.quic_degraded_until_ms.load(Ordering::Acquire);
        assert!(second_until > first_until);

        // Simulate cooldown expiry -> recovery probe becomes due
        target
            .quic_degraded_until_ms
            .store(now_unix_ms() - 1, Ordering::Release);
        assert!(target.is_quic_recovery_due());
        assert!(target.is_quic_active());

        // Recovery clears failure counter and degraded window
        target.mark_quic_recovered();
        assert_eq!(target.quic_consecutive_failures.load(Ordering::Acquire), 0);
        assert_eq!(target.quic_degraded_until_ms.load(Ordering::Acquire), 0);
        assert!(!target.is_quic_recovery_due());
    }
}
