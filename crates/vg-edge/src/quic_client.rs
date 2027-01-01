use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::Context;
use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Frame;
use parking_lot::Mutex as SyncMutex;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
};
use tracing::{debug, info, warn};
use ulid::Ulid;
use vg_cache::{EdgeBaseCache, EdgeBlobIndex, EdgeChunkIndex};
use vg_proto::auth::now_unix_secs;
use vg_proto::{
    ControlFrame, HeaderDictEncoder, NegotiatedCaps, ORIGIN_LINK_ALPN, TLS_CHANNEL_BINDING_LABEL,
    TunnelRequestHead, TunnelResponseHead, TunnelVgMeta, decode_payload, encode_framed,
    sign_auth_bound, verify_server_challenge_bound,
};
use vg_sse::{BoxedBody, SseError};

use crate::caps::CapabilityTracker;

const MAX_CTRL_BYTES: usize = 4 * 1024 * 1024;
const MAX_RESP_HEAD_BYTES: usize = 4 * 1024 * 1024;

/// TLS 1.3 verifier for `origin-link` QUIC connections where peer identity is authenticated
/// via HMAC-SHA256 `ControlFrame::AuthHello` on Stream 0 using the shared Origin secret.
#[derive(Debug)]
struct OriginLinkCertVerifier;

impl ServerCertVerifier for OriginLinkCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ED25519,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
        ]
    }
}

/// Real transport-layer QUIC snapshot sampled from `quinn::Connection::stats()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct QuicStatsSnapshot {
    pub conn_id: usize,
    pub is_ipv6: bool,
    pub udp_tx_bytes: u64,
    pub udp_rx_bytes: u64,
    pub udp_tx_datagrams: u64,
    pub udp_rx_datagrams: u64,
    pub stream_frames_tx: u64,
    pub ack_frames_tx: u64,
    pub lost_packets: u64,
    pub rtt_us: u32,
}

/// Typed QUIC request error separating stale/closed connections from per-request timeouts
/// and single-stream failures so timeouts never nuke shared tunnels or double-send POSTs.
#[derive(Debug)]
pub enum QuicCallError {
    /// Connection failed/closed cleanly before response; carries failed `conn_id` for targeted reset.
    StaleConnection { conn_id: usize, message: String },
    /// Per-request response header timeout (origin/LLM slow); connection stays healthy, do NOT retry.
    Timeout,
    /// Non-connection-fatal error or stream failure after retry.
    Transport(String),
}

impl std::fmt::Display for QuicCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QuicCallError::StaleConnection { message, .. } => f.write_str(message),
            QuicCallError::Timeout => f.write_str("QUIC response header timed out"),
            QuicCallError::Transport(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for QuicCallError {}

impl QuicStatsSnapshot {
    fn from_conn(conn: &quinn::Connection) -> Self {
        let s = conn.stats();
        Self {
            conn_id: conn.stable_id(),
            is_ipv6: conn.remote_address().is_ipv6(),
            udp_tx_bytes: s.udp_tx.bytes,
            udp_rx_bytes: s.udp_rx.bytes,
            udp_tx_datagrams: s.udp_tx.datagrams,
            udp_rx_datagrams: s.udp_rx.datagrams,
            stream_frames_tx: s.frame_tx.stream,
            ack_frames_tx: s.frame_tx.acks,
            lost_packets: s.path.lost_packets,
            rtt_us: s.path.rtt.as_micros().min(u32::MAX as u128) as u32,
        }
    }

    pub fn l3_out_bytes(self) -> u64 {
        let hdr_len: u64 = if self.is_ipv6 { 48 } else { 28 };
        self.udp_tx_bytes
            .saturating_add(self.udp_tx_datagrams.saturating_mul(hdr_len))
    }
}

struct ActiveQuicSession {
    conn: quinn::Connection,
    ctrl_tx: mpsc::Sender<ControlFrame>,
    header_dict: SyncMutex<HeaderDictEncoder>,
    pending_probes: Arc<SyncMutex<HashMap<u64, oneshot::Sender<Vec<bool>>>>>,
    next_probe_id: AtomicU64,
}

/// Persistent multiplexed QUIC `origin-link` client with:
/// - Single-handshake HMAC auth on Control Stream 0 (zero per-request `X-VG-Auth` overhead)
/// - Dynamic Header Dictionary (`HeaderDictEncoder`) with confirmation tracking (zero out-of-order desync)
/// - Async `ControlFrame::AckBlobs` background listener updating Edge caches before TTFB
/// - Lightweight `HasBlobsReq`/`HasBlobsResp` existence pre-probe for huge (`>= 2 MiB`) blobs
/// - Exact monotonic connection-level `quinn::Connection::stats()` rollup sampling (zero N× overcount)
/// - Surgical `conn_id`-checked auto-reconnect on Origin restart (never kills sibling reconnects or retries timeouts)
pub struct OriginQuicLink {
    origin_id: Arc<str>,
    quic_addr: String,
    node_id: String,
    shared_secret: String,
    caps: Arc<CapabilityTracker>,
    base_cache: Arc<EdgeBaseCache>,
    blob_index: Arc<EdgeBlobIndex>,
    chunk_index: Arc<EdgeChunkIndex>,
    resp_raw_down: Arc<SyncMutex<HashMap<String, u64>>>,
    client_cfg: quinn::ClientConfig,
    endpoint: quinn::Endpoint,
    v6_endpoint: SyncMutex<Option<quinn::Endpoint>>,
    session: Arc<AsyncMutex<Option<Arc<ActiveQuicSession>>>>,
    last_rollup_stats: Arc<SyncMutex<Option<QuicStatsSnapshot>>>,
    closed_l3_out_bytes: Arc<AtomicU64>,
    closed_retrans_segs: Arc<AtomicU64>,
}

impl Drop for OriginQuicLink {
    fn drop(&mut self) {
        // Immediately close endpoints when replaced by a hot policy push so background
        // control tasks exit cleanly and UDP sockets never leak.
        self.endpoint.close(0u32.into(), b"quic-link-replaced");
        if let Some(ep6) = self.v6_endpoint.lock().take() {
            ep6.close(0u32.into(), b"quic-link-replaced");
        }
    }
}

fn fold_closed_quic_stats(
    snap: QuicStatsSnapshot,
    last_rollup: &SyncMutex<Option<QuicStatsSnapshot>>,
    closed_l3: &AtomicU64,
    closed_retrans: &AtomicU64,
) {
    let mut prev_guard = last_rollup.lock();
    let (dl3, dretrans) = match *prev_guard {
        Some(prev) if prev.conn_id == snap.conn_id => {
            *prev_guard = None;
            (
                snap.l3_out_bytes().saturating_sub(prev.l3_out_bytes()),
                snap.lost_packets.saturating_sub(prev.lost_packets),
            )
        }
        _ => (snap.l3_out_bytes(), snap.lost_packets),
    };
    closed_l3.fetch_add(dl3, Ordering::Relaxed);
    closed_retrans.fetch_add(dretrans, Ordering::Relaxed);
}

impl OriginQuicLink {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        origin_id: Arc<str>,
        quic_addr: String,
        node_id: String,
        shared_secret: String,
        caps: Arc<CapabilityTracker>,
        base_cache: Arc<EdgeBaseCache>,
        blob_index: Arc<EdgeBlobIndex>,
        chunk_index: Arc<EdgeChunkIndex>,
    ) -> anyhow::Result<Arc<Self>> {
        let mut tls_cfg = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .context("invalid QUIC client TLS versions")?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(OriginLinkCertVerifier))
        .with_no_client_auth();
        tls_cfg.alpn_protocols = vec![ORIGIN_LINK_ALPN.to_vec()];

        let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls_cfg)
            .map_err(|e| anyhow::anyhow!("invalid QUIC client crypto config: {e}"))?;
        let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_crypto));
        let mut transport = quinn::TransportConfig::default();
        // Tight keep-alive + idle timeout so a restarted Origin is detected rapidly even without CONNECTION_CLOSE.
        transport.keep_alive_interval(Some(Duration::from_secs(5)));
        if let Ok(idle) = quinn::IdleTimeout::try_from(Duration::from_secs(15)) {
            transport.max_idle_timeout(Some(idle));
        }
        transport.max_concurrent_bidi_streams(1024u32.into());
        client_cfg.transport_config(Arc::new(transport));

        let bind_addr = SocketAddr::from(([0, 0, 0, 0], 0));
        let mut endpoint = quinn::Endpoint::client(bind_addr)
            .context("failed to create QUIC client UDP endpoint")?;
        endpoint.set_default_client_config(client_cfg.clone());

        Ok(Arc::new(Self {
            origin_id,
            quic_addr,
            node_id,
            shared_secret,
            caps,
            base_cache,
            blob_index,
            chunk_index,
            resp_raw_down: Arc::new(SyncMutex::new(HashMap::new())),
            client_cfg,
            endpoint,
            v6_endpoint: SyncMutex::new(None),
            session: Arc::new(AsyncMutex::new(None)),
            last_rollup_stats: Arc::new(SyncMutex::new(None)),
            closed_l3_out_bytes: Arc::new(AtomicU64::new(0)),
            closed_retrans_segs: Arc::new(AtomicU64::new(0)),
        }))
    }

    pub fn take_resp_raw_down_bytes(&self, req_id: &str) -> Option<u64> {
        self.resp_raw_down.lock().remove(req_id)
    }

    /// Sample live transport-layer QUIC counters (`udp_tx/rx`, datagrams, ACK frames, lost packets, RTT).
    pub fn stats_snapshot(&self) -> Option<QuicStatsSnapshot> {
        if let Ok(guard) = self.session.try_lock()
            && let Some(sess) = guard.as_ref()
        {
            return Some(QuicStatsSnapshot::from_conn(&sess.conn));
        }
        None
    }

    /// Drain exact monotonic `(l3_out_bytes, lost_packets)` since the last rollup flush across
    /// both closed and active QUIC connections—eliminating N× concurrency double-counting.
    pub fn drain_rollup_transport_delta(&self) -> (u64, u64) {
        let mut l3_out = self.closed_l3_out_bytes.swap(0, Ordering::AcqRel);
        let mut retrans = self.closed_retrans_segs.swap(0, Ordering::AcqRel);

        if let Some(cur) = self.stats_snapshot() {
            let mut prev_guard = self.last_rollup_stats.lock();
            let (dl3, dretrans) = match *prev_guard {
                Some(prev) if prev.conn_id == cur.conn_id => (
                    cur.l3_out_bytes().saturating_sub(prev.l3_out_bytes()),
                    cur.lost_packets.saturating_sub(prev.lost_packets),
                ),
                _ => (cur.l3_out_bytes(), cur.lost_packets),
            };
            *prev_guard = Some(cur);
            l3_out = l3_out.saturating_add(dl3);
            retrans = retrans.saturating_add(dretrans);
        }
        (l3_out, retrans)
    }

    fn connect_endpoint_for(&self, target: SocketAddr) -> anyhow::Result<quinn::Connecting> {
        if !target.is_ipv6() {
            return Ok(self.endpoint.connect(target, "velogate-origin.local")?);
        }
        let mut guard = self.v6_endpoint.lock();
        let ep6 = match guard.as_ref() {
            Some(ep) => ep,
            None => {
                let bind6 = SocketAddr::from(([0u16; 8], 0));
                let mut ep = quinn::Endpoint::client(bind6)
                    .context("failed to create IPv6 QUIC client UDP endpoint")?;
                ep.set_default_client_config(self.client_cfg.clone());
                guard.insert(ep)
            }
        };
        Ok(ep6.connect(target, "velogate-origin.local")?)
    }

    pub async fn probe_connect(&self) -> anyhow::Result<()> {
        let _ = self.ensure_connected().await?;
        Ok(())
    }

    async fn ensure_connected(&self) -> anyhow::Result<Arc<ActiveQuicSession>> {
        let mut guard = self.session.lock().await;
        if let Some(existing) = guard.as_ref()
            && existing.conn.close_reason().is_none()
        {
            return Ok(Arc::clone(existing));
        }
        if let Some(dead) = guard.take() {
            fold_closed_quic_stats(
                QuicStatsSnapshot::from_conn(&dead.conn),
                &self.last_rollup_stats,
                &self.closed_l3_out_bytes,
                &self.closed_retrans_segs,
            );
        }

        let resolved: Vec<SocketAddr> = tokio::net::lookup_host(&self.quic_addr)
            .await
            .with_context(|| format!("failed resolving QUIC origin '{}'", self.quic_addr))?
            .collect();
        let target = resolved
            .iter()
            .copied()
            .find(SocketAddr::is_ipv4)
            .or_else(|| resolved.first().copied())
            .ok_or_else(|| anyhow::anyhow!("no socket address resolved for {}", self.quic_addr))?;

        let conn = tokio::time::timeout(Duration::from_secs(5), self.connect_endpoint_for(target)?)
            .await
            .context("QUIC connect timed out")??;

        let mut tls_ekm = [0u8; 32];
        conn.export_keying_material(&mut tls_ekm, TLS_CHANNEL_BINDING_LABEL, b"")
            .map_err(|_| {
                anyhow::anyhow!("failed exporting TLS 1.3 channel binding keying material")
            })?;

        let (mut ctrl_send, mut ctrl_recv) = conn
            .open_bi()
            .await
            .context("failed opening QUIC control stream 0")?;

        let req_id = Ulid::generate().to_string();
        let client_nonce = Ulid::generate().0.to_be_bytes();
        let auth_token = sign_auth_bound(
            &self.shared_secret,
            &self.node_id,
            &req_id,
            now_unix_secs(),
            &tls_ekm,
        );
        write_framed(
            &mut ctrl_send,
            &ControlFrame::AuthHelloV3 {
                node_id: self.node_id.clone(),
                req_id: req_id.clone(),
                auth_token,
                client_nonce,
            },
        )
        .await?;

        let reply: ControlFrame = tokio::time::timeout(
            Duration::from_secs(5),
            read_framed(&mut ctrl_recv, MAX_CTRL_BYTES),
        )
        .await
        .context("QUIC AuthOk timed out")??;

        match reply {
            ControlFrame::AuthOkV3 {
                capabilities,
                server_sig,
            } => {
                if !self.shared_secret.is_empty()
                    && let Err(e) = verify_server_challenge_bound(
                        &self.shared_secret,
                        &self.node_id,
                        &req_id,
                        &client_nonce,
                        &tls_ekm,
                        &server_sig,
                    )
                {
                    conn.close(1u32.into(), b"server-auth-failed");
                    anyhow::bail!("QUIC origin TLS-bound mutual-auth verification failed: {e}");
                }
                let negotiated = NegotiatedCaps::from_origin(&capabilities);
                self.caps.set_caps(negotiated);
                info!(
                    origin = %self.origin_id,
                    addr = %target,
                    mutual_auth = true,
                    tls_bound = true,
                    "Connected persistent QUIC origin-link tunnel"
                );
            }
            ControlFrame::AuthOkV2 { .. } | ControlFrame::AuthOk { .. } => {
                if !self.shared_secret.is_empty() {
                    conn.close(1u32.into(), b"tls-binding-required");
                    anyhow::bail!(
                        "QUIC origin returned non-TLS-bound AuthOk while shared_secret is configured (upgrade Origin to v0.2.3+)"
                    );
                }
                let capabilities = match reply {
                    ControlFrame::AuthOkV2 { capabilities, .. }
                    | ControlFrame::AuthOk { capabilities } => capabilities,
                    _ => unreachable!(),
                };
                let negotiated = NegotiatedCaps::from_origin(&capabilities);
                self.caps.set_caps(negotiated);
                info!(origin = %self.origin_id, addr = %target, "Connected persistent QUIC origin-link tunnel");
            }
            ControlFrame::AuthErr { reason } => {
                anyhow::bail!("QUIC origin-link auth rejected: {reason}");
            }
            _ => {
                anyhow::bail!("unexpected control frame during QUIC handshake");
            }
        }

        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlFrame>(128);
        let pending_probes: Arc<SyncMutex<HashMap<u64, oneshot::Sender<Vec<bool>>>>> =
            Arc::new(SyncMutex::new(HashMap::new()));

        tokio::spawn(async move {
            while let Some(frame) = ctrl_rx.recv().await {
                if write_framed(&mut ctrl_send, &frame).await.is_err() {
                    break;
                }
            }
        });

        let origin_id = Arc::clone(&self.origin_id);
        let base_cache = Arc::clone(&self.base_cache);
        let blob_index = Arc::clone(&self.blob_index);
        let chunk_index = Arc::clone(&self.chunk_index);
        let probes_ref = Arc::clone(&pending_probes);
        let resp_raw_down = Arc::clone(&self.resp_raw_down);
        // Use Weak<...> to break the Arc cycle so dropping OriginQuicLink frees the session & socket!
        let session_slot: Weak<AsyncMutex<Option<Arc<ActiveQuicSession>>>> =
            Arc::downgrade(&self.session);
        let last_rollup_ref = Arc::clone(&self.last_rollup_stats);
        let closed_l3_ref = Arc::clone(&self.closed_l3_out_bytes);
        let closed_retrans_ref = Arc::clone(&self.closed_retrans_segs);
        let conn_stable_id = conn.stable_id();

        tokio::spawn(async move {
            while let Ok(frame) = read_framed::<ControlFrame>(&mut ctrl_recv, MAX_CTRL_BYTES).await
            {
                match frame {
                    ControlFrame::AckBlobs {
                        tenant_scope,
                        blob_hashes,
                        chunk_hashes,
                        base_hash,
                    } => {
                        if let Some(b) = base_hash {
                            base_cache.mark_acked_for_origin(&origin_id, tenant_scope, b);
                        }
                        for h in blob_hashes {
                            blob_index.mark_acked(&origin_id, tenant_scope, h);
                        }
                        for c in chunk_hashes {
                            chunk_index.mark_acked(&origin_id, tenant_scope, c);
                        }
                    }
                    ControlFrame::HasBlobsResp { probe_id, present } => {
                        if let Some(tx) = probes_ref.lock().remove(&probe_id) {
                            let _ = tx.send(present);
                        }
                    }
                    ControlFrame::RespStats {
                        req_id,
                        raw_down_bytes,
                    } => {
                        let mut map = resp_raw_down.lock();
                        if map.len() >= 4096 {
                            map.clear();
                        }
                        map.insert(req_id, raw_down_bytes);
                    }
                    _ => {}
                }
            }
            debug!(origin = %origin_id, "QUIC origin-link control stream closed; evicting stale session");
            if let Some(slot_arc) = session_slot.upgrade() {
                let mut slot = slot_arc.lock().await;
                if slot
                    .as_ref()
                    .is_some_and(|s| s.conn.stable_id() == conn_stable_id)
                    && let Some(evicted) = slot.take()
                {
                    fold_closed_quic_stats(
                        QuicStatsSnapshot::from_conn(&evicted.conn),
                        &last_rollup_ref,
                        &closed_l3_ref,
                        &closed_retrans_ref,
                    );
                }
            }
        });

        let active = Arc::new(ActiveQuicSession {
            conn,
            ctrl_tx,
            header_dict: SyncMutex::new(HeaderDictEncoder::new(256)),
            pending_probes,
            next_probe_id: AtomicU64::new(1),
        });
        *guard = Some(Arc::clone(&active));
        Ok(active)
    }

    pub async fn invalidate(&self) {
        let mut guard = self.session.lock().await;
        if let Some(sess) = guard.take() {
            fold_closed_quic_stats(
                QuicStatsSnapshot::from_conn(&sess.conn),
                &self.last_rollup_stats,
                &self.closed_l3_out_bytes,
                &self.closed_retrans_segs,
            );
            sess.conn.close(0u32.into(), b"reset");
        }
    }

    /// Close and clear the active QUIC session ONLY if its `stable_id()` matches `expected_conn_id`.
    /// Prevents concurrent failed requests from destroying a sibling's freshly reconnected tunnel.
    pub async fn invalidate_if_id(&self, expected_conn_id: usize) {
        let mut guard = self.session.lock().await;
        if guard
            .as_ref()
            .is_some_and(|s| s.conn.stable_id() == expected_conn_id)
            && let Some(sess) = guard.take()
        {
            fold_closed_quic_stats(
                QuicStatsSnapshot::from_conn(&sess.conn),
                &self.last_rollup_stats,
                &self.closed_l3_out_bytes,
                &self.closed_retrans_segs,
            );
            sess.conn.close(0u32.into(), b"reset");
        }
    }

    pub fn rtt_us(&self) -> u32 {
        if let Ok(guard) = self.session.try_lock()
            && let Some(sess) = guard.as_ref()
        {
            return sess.conn.rtt().as_micros().min(u32::MAX as u128) as u32;
        }
        0
    }

    /// Lightweight `HasBlobs` existence pre-probe over Control Stream 0 for huge (`>= 2 MiB`) blobs.
    pub async fn has_blobs(
        &self,
        tenant_scope: [u8; 8],
        hashes: Vec<[u8; 32]>,
    ) -> Option<Vec<bool>> {
        if hashes.is_empty() {
            return Some(Vec::new());
        }
        let sess = self.ensure_connected().await.ok()?;
        let probe_id = sess.next_probe_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        sess.pending_probes.lock().insert(probe_id, tx);
        if sess
            .ctrl_tx
            .send(ControlFrame::HasBlobsReq {
                probe_id,
                tenant_scope,
                hashes,
            })
            .await
            .is_err()
        {
            sess.pending_probes.lock().remove(&probe_id);
            return None;
        }
        match tokio::time::timeout(Duration::from_millis(800), rx).await {
            Ok(Ok(present)) => Some(present),
            _ => {
                sess.pending_probes.lock().remove(&probe_id);
                None
            }
        }
    }

    /// Send a single AI request over a multiplexed QUIC bidirectional stream with dynamic header
    /// dictionary compression, real `quinn::Connection::stats()` snapshot, and surgical one-shot
    /// reconnect ONLY when a pre-existing QUIC session itself died (never on per-request timeout
    /// and never destroying a sibling's freshly established connection).
    #[allow(clippy::too_many_arguments)]
    pub async fn send_request(
        &self,
        req_id: String,
        method: String,
        uri: String,
        headers: &[(String, Vec<u8>)],
        vg: TunnelVgMeta,
        body: Bytes,
        timeout: Duration,
    ) -> Result<(TunnelResponseHead, BoxedBody, u64, QuicStatsSnapshot), QuicCallError> {
        let had_existing_session = self
            .session
            .try_lock()
            .ok()
            .and_then(|g| g.as_ref().map(|_| ()))
            .is_some();

        match self
            .send_request_once(
                req_id.clone(),
                method.clone(),
                uri.clone(),
                headers,
                vg.clone(),
                body.clone(),
                timeout,
            )
            .await
        {
            Ok(res) => Ok(res),
            Err(QuicCallError::StaleConnection { conn_id, message }) if had_existing_session => {
                warn!(
                    origin = %self.origin_id,
                    conn_id,
                    error = %message,
                    "Stale QUIC origin-link session failed before response; reconnecting and retrying once"
                );
                self.invalidate_if_id(conn_id).await;
                self.send_request_once(req_id, method, uri, headers, vg, body, timeout)
                    .await
            }
            Err(e) => Err(e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_request_once(
        &self,
        req_id: String,
        method: String,
        uri: String,
        headers: &[(String, Vec<u8>)],
        vg: TunnelVgMeta,
        body: Bytes,
        timeout: Duration,
    ) -> Result<(TunnelResponseHead, BoxedBody, u64, QuicStatsSnapshot), QuicCallError> {
        let sess = self
            .ensure_connected()
            .await
            .map_err(|e| QuicCallError::Transport(e.to_string()))?;
        let conn_id = sess.conn.stable_id();
        let stats_before = QuicStatsSnapshot::from_conn(&sess.conn);
        let (mut send, mut recv) =
            sess.conn
                .open_bi()
                .await
                .map_err(|e| QuicCallError::StaleConnection {
                    conn_id,
                    message: format!("failed opening QUIC request stream: {e}"),
                })?;

        let (dict_updates, compact_headers) = sess.header_dict.lock().encode_headers(headers);
        let inserted_ids: Vec<u16> = dict_updates.iter().map(|u| u.id).collect();
        let head = TunnelRequestHead {
            req_id,
            method,
            uri,
            dict_updates,
            headers: compact_headers,
            vg,
        };
        let framed_head =
            encode_framed(&head).map_err(|e| QuicCallError::Transport(e.to_string()))?;
        let wire_sent = (framed_head.len() + body.len()) as u64;
        if let Err(e) = send.write_all(&framed_head).await {
            return Err(QuicCallError::StaleConnection {
                conn_id,
                message: format!("failed writing QUIC request head: {e}"),
            });
        }
        if !body.is_empty()
            && let Err(e) = send.write_all(&body).await
        {
            return Err(QuicCallError::StaleConnection {
                conn_id,
                message: format!("failed writing QUIC request body: {e}"),
            });
        }
        if let Err(e) = send.finish() {
            return Err(QuicCallError::StaleConnection {
                conn_id,
                message: format!("failed finishing QUIC request stream: {e}"),
            });
        }

        let resp_head: TunnelResponseHead = match tokio::time::timeout(
            timeout,
            read_framed(&mut recv, MAX_RESP_HEAD_BYTES),
        )
        .await
        {
            Ok(Ok(h)) => h,
            Ok(Err(e)) => {
                if sess.conn.close_reason().is_some() {
                    return Err(QuicCallError::StaleConnection {
                        conn_id,
                        message: e.to_string(),
                    });
                }
                return Err(QuicCallError::Transport(e.to_string()));
            }
            Err(_) => return Err(QuicCallError::Timeout),
        };

        if !inserted_ids.is_empty() {
            sess.header_dict.lock().confirm_ids(&inserted_ids);
        }

        // Stream remaining QUIC payload chunks via reusable BytesMut slab (zero per-chunk 16 KiB allocs).
        let stream = futures_util::stream::unfold(
            (recv, BytesMut::with_capacity(16 * 1024), false),
            |(mut r, mut slab, done)| async move {
                if done {
                    return None;
                }
                if slab.capacity() < 4096 {
                    slab.reserve(16 * 1024);
                }
                let mut tmp = [0u8; 16 * 1024];
                match r.read(&mut tmp).await {
                    Ok(Some(n)) if n > 0 => {
                        slab.extend_from_slice(&tmp[..n]);
                        let chunk = slab.split().freeze();
                        Some((Ok(Frame::data(chunk)), (r, slab, false)))
                    }
                    Ok(Some(_)) => Some((Ok(Frame::data(Bytes::new())), (r, slab, false))),
                    Ok(None) => None,
                    Err(e) => {
                        warn!(error = %e, "QUIC response stream read error");
                        Some((
                            Err(SseError::Io(std::io::Error::other(e.to_string()))),
                            (r, slab, true),
                        ))
                    }
                }
            },
        );
        let resp_body: BoxedBody = StreamBody::new(stream).boxed();
        Ok((resp_head, resp_body, wire_sent, stats_before))
    }
}

async fn read_framed<T: for<'de> serde::Deserialize<'de>>(
    recv: &mut quinn::RecvStream,
    max_len: usize,
) -> anyhow::Result<T> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .context("failed reading QUIC frame length")?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > max_len {
        anyhow::bail!("QUIC frame length {len} exceeds max {max_len}");
    }
    let mut payload = vec![0u8; len];
    recv.read_exact(&mut payload)
        .await
        .context("failed reading QUIC frame payload")?;
    decode_payload(&payload).map_err(|e| anyhow::anyhow!(e))
}

async fn write_framed<T: serde::Serialize>(
    send: &mut quinn::SendStream,
    msg: &T,
) -> anyhow::Result<()> {
    let bytes = encode_framed(msg).map_err(|e| anyhow::anyhow!(e))?;
    send.write_all(&bytes)
        .await
        .context("failed writing QUIC framed message")?;
    Ok(())
}
