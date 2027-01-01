use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use tokio::sync::mpsc;
use vg_proto::{
    AnomalyEventPayload, LiveTraceSample, MetricRollupPayload, TcpConnCard, compute_sha256,
    encode_sha256_hex, extract_query_api_key,
};

use crate::quic_client::QuicStatsSnapshot;

const MAX_RING_ENTRIES: usize = 5_000;

#[derive(Debug, Clone, Copy, Default)]
pub struct NicCounters {
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
}

/// Read real outer NIC byte/packet counters from Linux `/proc/net/dev`.
///
/// If the requested `iface` is not present (e.g., container uses `ens3` or `enp0s3`),
/// falls back to the first active non-loopback interface so telemetry still works cleanly.
pub fn read_proc_net_dev(iface: &str) -> Option<NicCounters> {
    let content = std::fs::read_to_string("/proc/net/dev").ok()?;
    let mut fallback: Option<NicCounters> = None;

    for line in content.lines().skip(2) {
        let Some((name_raw, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name_raw.trim();
        let nums: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|t| t.parse::<u64>().ok())
            .collect();
        if nums.len() < 10 {
            continue;
        }
        let counters = NicCounters {
            rx_bytes: nums[0],
            rx_packets: nums[1],
            tx_bytes: nums[8],
            tx_packets: nums[9],
        };
        if name == iface {
            return Some(counters);
        }
        if fallback.is_none() && name != "lo" && (counters.tx_bytes > 0 || counters.rx_bytes > 0) {
            fallback = Some(counters);
        }
    }
    fallback
}

/// Read current process resident set size (RSS) in bytes from Linux `/proc/self/statm`.
pub fn read_self_rss_bytes() -> u64 {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0;
    };
    let resident_pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    // SAFETY: `sysconf(_SC_PAGESIZE)` is a thread-safe read-only POSIX query with no pointer arguments.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE).max(4096) as u64 };
    #[cfg(not(target_os = "linux"))]
    let page_size = 4096u64;
    resident_pages.saturating_mul(page_size)
}

/// Snapshot of kernel TCP counters captured via `getsockopt(IPPROTO_TCP, TCP_INFO)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawTcpInfo {
    pub socket_id: u64,
    pub rtt_us: u32,
    pub total_retrans: u64,
    pub segs_out: u64,
    pub segs_in: u64,
    pub data_segs_out: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub is_ipv6: bool,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct LinuxTcpInfo {
    tcpi_state: u8,
    tcpi_ca_state: u8,
    tcpi_retransmits: u8,
    tcpi_probes: u8,
    tcpi_backoff: u8,
    tcpi_options: u8,
    tcpi_snd_wscale_rcv_wscale: u8,
    tcpi_delivery_rate_app_limited: u8,

    tcpi_rto: u32,
    tcpi_ato: u32,
    tcpi_snd_mss: u32,
    tcpi_rcv_mss: u32,

    tcpi_unacked: u32,
    tcpi_sacked: u32,
    tcpi_lost: u32,
    tcpi_retrans: u32,
    tcpi_fackets: u32,

    tcpi_last_data_sent: u32,
    tcpi_last_ack_sent: u32,
    tcpi_last_data_recv: u32,
    tcpi_last_ack_recv: u32,

    tcpi_pmtu: u32,
    tcpi_rcv_ssthresh: u32,
    tcpi_rtt: u32,
    tcpi_rttvar: u32,
    tcpi_snd_ssthresh: u32,
    tcpi_snd_cwnd: u32,
    tcpi_advmss: u32,
    tcpi_reordering: u32,

    tcpi_rcv_rtt: u32,
    tcpi_rcv_space: u32,

    tcpi_total_retrans: u32,

    tcpi_pacing_rate: u64,
    tcpi_max_pacing_rate: u64,
    tcpi_bytes_acked: u64,
    tcpi_bytes_received: u64,
    tcpi_segs_out: u32,
    tcpi_segs_in: u32,

    tcpi_notsent_bytes: u32,
    tcpi_min_rtt: u32,
    tcpi_data_segs_in: u32,
    tcpi_data_segs_out: u32,

    tcpi_delivery_rate: u64,

    tcpi_busy_time: u64,
    tcpi_rwnd_limited: u64,
    tcpi_sndbuf_limited: u64,

    tcpi_delivered: u32,
    tcpi_delivered_ce: u32,

    tcpi_bytes_sent: u64,
    tcpi_bytes_retrans: u64,
    tcpi_dsack_dups: u32,
    tcpi_reord_seen: u32,
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn sample_tcp_info(fd: std::os::unix::io::RawFd, is_ipv6: bool) -> Option<RawTcpInfo> {
    // SAFETY: `LinuxTcpInfo` is `#[repr(C)]` containing only integer fields, so zero-init is valid.
    let mut info: LinuxTcpInfo = unsafe { std::mem::zeroed() };
    let mut optlen = std::mem::size_of::<LinuxTcpInfo>() as libc::socklen_t;
    // SAFETY: `info` is validly aligned and sized to `optlen` bytes for `getsockopt(TCP_INFO)`.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::IPPROTO_TCP,
            libc::TCP_INFO,
            (&mut info as *mut LinuxTcpInfo).cast::<libc::c_void>(),
            &mut optlen,
        )
    };
    if rc != 0 {
        return None;
    }
    let len = optlen as usize;
    let has_bytes_sent = len >= std::mem::offset_of!(LinuxTcpInfo, tcpi_bytes_sent) + 8;
    let has_data_segs_out = len >= std::mem::offset_of!(LinuxTcpInfo, tcpi_data_segs_out) + 4;
    let has_segs = len >= std::mem::offset_of!(LinuxTcpInfo, tcpi_segs_in) + 4;

    Some(RawTcpInfo {
        socket_id: 0,
        rtt_us: info.tcpi_rtt,
        total_retrans: info.tcpi_total_retrans as u64,
        segs_out: if has_segs {
            info.tcpi_segs_out as u64
        } else {
            0
        },
        segs_in: if has_segs {
            info.tcpi_segs_in as u64
        } else {
            0
        },
        data_segs_out: if has_data_segs_out {
            info.tcpi_data_segs_out as u64
        } else {
            0
        },
        bytes_sent: if has_bytes_sent {
            info.tcpi_bytes_sent
        } else {
            info.tcpi_bytes_acked
        },
        bytes_received: if has_segs {
            info.tcpi_bytes_received
        } else {
            0
        },
        is_ipv6,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn sample_tcp_info(_fd: i32, is_ipv6: bool) -> Option<RawTcpInfo> {
    Some(RawTcpInfo {
        is_ipv6,
        ..Default::default()
    })
}

/// Shared handle capturing the latest Origin-link socket `TCP_INFO` snapshot for billing correlation.
#[derive(Debug, Default)]
pub struct OriginSocketObserver {
    last_info: Mutex<Option<RawTcpInfo>>,
    connect_count: AtomicU64,
    request_count: AtomicU64,
}

impl OriginSocketObserver {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn record_connect(&self, initial: Option<RawTcpInfo>) -> u64 {
        let id = self.connect_count.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(mut info) = initial {
            info.socket_id = id;
            *self.last_info.lock() = Some(info);
        }
        id
    }

    pub fn connect_count(&self) -> u64 {
        self.connect_count.load(Ordering::Acquire)
    }

    /// Compute a billing-grade `TcpConnCard` using real `TCP_INFO` delta when available,
    /// falling back to clean L3 header estimation when socket reuse spans concurrent requests.
    pub fn build_conn_card(
        &self,
        before: Option<RawTcpInfo>,
        after: Option<RawTcpInfo>,
        connects_before: u64,
        origin_link_up_bytes: u64,
        wire_down_bytes: u64,
        concurrent_inflight: bool,
    ) -> TcpConnCard {
        let _req_seq = self.request_count.fetch_add(1, Ordering::Relaxed) + 1;
        let connects_after = self.connect_count.load(Ordering::Acquire);
        let connection_reused = connects_before > 0 && connects_after == connects_before;
        let scope = if concurrent_inflight {
            "conn_shared".to_string()
        } else {
            "per_request".to_string()
        };

        if let Some(a) = after {
            let hdr_len: u64 = if a.is_ipv6 { 72 } else { 52 };
            if let Some(b) = before
                && b.socket_id == a.socket_id
                && a.socket_id != 0
            {
                let tcp_out_bytes = a.bytes_sent.saturating_sub(b.bytes_sent);
                let tcp_in_bytes = a.bytes_received.saturating_sub(b.bytes_received);
                let segs_out = a.segs_out.saturating_sub(b.segs_out);
                let segs_in = a.segs_in.saturating_sub(b.segs_in);
                let data_segs_out = a.data_segs_out.saturating_sub(b.data_segs_out);
                let retrans_segs = a.total_retrans.saturating_sub(b.total_retrans);
                let pure_ack_est = segs_out.saturating_sub(data_segs_out);
                let l3_out_est = tcp_out_bytes.saturating_add(segs_out.saturating_mul(hdr_len));
                return TcpConnCard {
                    transport: "tcp".into(),
                    scope,
                    connection_reused,
                    tcp_out_bytes,
                    tcp_in_bytes,
                    segs_out,
                    segs_in,
                    data_segs_out,
                    pure_ack_est,
                    retrans_segs,
                    l3_out_est,
                    origin_link_up_bytes,
                    rtt_us: a.rtt_us,
                };
            }

            // Different pooled socket or missing pre-request snapshot: NEVER attribute a socket's
            // cumulative lifetime bytes/retransmits to a single request; use clean L3 estimate + real RTT.
            let est_data_segs = origin_link_up_bytes.div_ceil(1448).max(1);
            let est_acks = wire_down_bytes.div_ceil(2896);
            let est_segs_out = est_data_segs + est_acks;
            let l3_out_est =
                origin_link_up_bytes.saturating_add(est_segs_out.saturating_mul(hdr_len));
            return TcpConnCard {
                transport: "tcp".into(),
                scope,
                connection_reused,
                tcp_out_bytes: origin_link_up_bytes,
                tcp_in_bytes: wire_down_bytes,
                segs_out: est_segs_out,
                segs_in: wire_down_bytes.div_ceil(1448),
                data_segs_out: est_data_segs,
                pure_ack_est: est_acks,
                retrans_segs: 0,
                l3_out_est,
                origin_link_up_bytes,
                rtt_us: a.rtt_us,
            };
        }

        // Fallback when socket fd snapshot was unavailable (e.g. pooled hyper stream without per-req hook).
        let est_data_segs = origin_link_up_bytes.div_ceil(1448).max(1);
        let est_acks = wire_down_bytes.div_ceil(2896);
        let est_segs_out = est_data_segs + est_acks;
        let l3_out_est = origin_link_up_bytes + est_segs_out * 52;
        TcpConnCard {
            transport: "tcp".into(),
            scope,
            connection_reused,
            tcp_out_bytes: origin_link_up_bytes,
            tcp_in_bytes: wire_down_bytes,
            segs_out: est_segs_out,
            segs_in: wire_down_bytes.div_ceil(1448),
            data_segs_out: est_data_segs,
            pure_ack_est: est_acks,
            retrans_segs: 0,
            l3_out_est,
            origin_link_up_bytes,
            rtt_us: self.last_info.lock().map_or(0, |i| i.rtt_us),
        }
    }

    /// Build a real transport-layer connection card from `quinn::Connection::stats()` deltas.
    pub fn build_quic_conn_card(
        &self,
        before: QuicStatsSnapshot,
        after: Option<QuicStatsSnapshot>,
        origin_link_up_bytes: u64,
        wire_down_bytes: u64,
    ) -> TcpConnCard {
        let _req_seq = self.request_count.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(a) = after {
            let hdr_len: u64 = if a.is_ipv6 { 48 } else { 28 };
            if a.conn_id == before.conn_id {
                let udp_out = a.udp_tx_bytes.saturating_sub(before.udp_tx_bytes);
                let udp_in = a.udp_rx_bytes.saturating_sub(before.udp_rx_bytes);
                let dgrams_out = a.udp_tx_datagrams.saturating_sub(before.udp_tx_datagrams);
                let dgrams_in = a.udp_rx_datagrams.saturating_sub(before.udp_rx_datagrams);
                let stream_tx = a.stream_frames_tx.saturating_sub(before.stream_frames_tx);
                let ack_tx = a.ack_frames_tx.saturating_sub(before.ack_frames_tx);
                let lost_pkts = a.lost_packets.saturating_sub(before.lost_packets);
                let l3_out_est = udp_out.saturating_add(dgrams_out.saturating_mul(hdr_len));
                return TcpConnCard {
                    transport: "quic".into(),
                    scope: "conn_shared".into(),
                    connection_reused: before.udp_tx_datagrams > 0,
                    tcp_out_bytes: udp_out,
                    tcp_in_bytes: udp_in,
                    segs_out: dgrams_out,
                    segs_in: dgrams_in,
                    data_segs_out: stream_tx,
                    pure_ack_est: ack_tx,
                    retrans_segs: lost_pkts,
                    l3_out_est,
                    origin_link_up_bytes,
                    rtt_us: a.rtt_us.max(before.rtt_us),
                };
            }
            // Connection rotated mid-request: avoid blaming cumulative lifetime counters on one request.
            let est_dgrams = origin_link_up_bytes.div_ceil(1200).max(1);
            let est_acks = wire_down_bytes.div_ceil(2400);
            let est_out = est_dgrams + est_acks;
            return TcpConnCard {
                transport: "quic".into(),
                scope: "conn_shared".into(),
                connection_reused: false,
                tcp_out_bytes: origin_link_up_bytes,
                tcp_in_bytes: wire_down_bytes,
                segs_out: est_out,
                segs_in: wire_down_bytes.div_ceil(1200),
                data_segs_out: est_dgrams,
                pure_ack_est: est_acks,
                retrans_segs: 0,
                l3_out_est: origin_link_up_bytes.saturating_add(est_out.saturating_mul(hdr_len)),
                origin_link_up_bytes,
                rtt_us: a.rtt_us.max(before.rtt_us),
            };
        }

        let est_dgrams = origin_link_up_bytes.div_ceil(1200).max(1);
        let est_acks = wire_down_bytes.div_ceil(2400);
        let est_out = est_dgrams + est_acks;
        let hdr_len: u64 = if before.is_ipv6 { 48 } else { 28 };
        TcpConnCard {
            transport: "quic".into(),
            scope: "conn_shared".into(),
            connection_reused: before.udp_tx_datagrams > 0,
            tcp_out_bytes: origin_link_up_bytes,
            tcp_in_bytes: wire_down_bytes,
            segs_out: est_out,
            segs_in: wire_down_bytes.div_ceil(1200),
            data_segs_out: est_dgrams,
            pure_ack_est: est_acks,
            retrans_segs: 0,
            l3_out_est: origin_link_up_bytes.saturating_add(est_out.saturating_mul(hdr_len)),
            origin_link_up_bytes,
            rtt_us: before.rtt_us,
        }
    }
}

/// Mask API key / Authorization header (or Gemini `?key=` query param) into a non-reversible
/// fingerprint (`k:a1b2c3d4e5`).
pub fn key_fingerprint_from_request(headers: &http::HeaderMap, raw_uri: &str) -> String {
    let fp = key_fingerprint_from_headers(headers);
    if fp != "anon" {
        return fp;
    }
    let Some(qkey) = extract_query_api_key(raw_uri) else {
        return "anon".into();
    };
    let hash = encode_sha256_hex(&compute_sha256(qkey.as_bytes()));
    format!("k:{}", &hash[..10])
}

/// Mask API key / Authorization header into a non-reversible fingerprint (`sk-a1b2…9f0e`).
pub fn key_fingerprint_from_headers(headers: &http::HeaderMap) -> String {
    let raw = headers
        .get(http::header::AUTHORIZATION)
        .or_else(|| headers.get("x-api-key"))
        .or_else(|| headers.get("x-goog-api-key"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return "anon".into();
    }
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .unwrap_or(raw)
        .trim();
    let hash = encode_sha256_hex(&compute_sha256(token.as_bytes()));
    format!("k:{}", &hash[..10])
}

#[derive(Default)]
struct RollupAccumulator {
    req_count: u64,
    raw_up_bytes: u64,
    blob_saved_bytes: u64,
    wire_up_bytes: u64,
    raw_down_bytes: u64,
    wire_down_bytes: u64,
    client_out_bytes: u64,
    steady_raw_up_bytes: u64,
    steady_wire_up_bytes: u64,
    origin_l3_out_est_bytes: u64,
    origin_retrans_segs: u64,
    retry_409_count: u64,
    delta_hits: u64,
    blob_hits: u64,
}

/// Zero-leak Edge telemetry manager:
/// - Keeps 5,000 sanitized request traces in a local ring buffer
/// - Pre-aggregates 60s rollups with real `/proc/net/dev` NIC deltas
/// - Pushes live traces ONLY when `live_subscribed` is enabled by Panel
pub struct EdgeTelemetry {
    node_id: Mutex<String>,
    wan_iface: String,
    ring: Mutex<VecDeque<LiveTraceSample>>,
    rollup: Mutex<RollupAccumulator>,
    last_nic: Mutex<Option<NicCounters>>,
    live_subscribed: AtomicBool,
    live_tx: Mutex<Option<mpsc::Sender<LiveTraceSample>>>,
    anomaly_tx: Mutex<Option<mpsc::Sender<AnomalyEventPayload>>>,
    last_rtt_us: AtomicU64,
    last_shared_retrans_alert_ms: AtomicI64,
}

impl EdgeTelemetry {
    pub fn new(node_id: String, wan_iface: String) -> Arc<Self> {
        let initial_nic = read_proc_net_dev(&wan_iface);
        Arc::new(Self {
            node_id: Mutex::new(node_id),
            wan_iface,
            ring: Mutex::new(VecDeque::with_capacity(256)),
            rollup: Mutex::new(RollupAccumulator::default()),
            last_nic: Mutex::new(initial_nic),
            live_subscribed: AtomicBool::new(false),
            live_tx: Mutex::new(None),
            anomaly_tx: Mutex::new(None),
            last_rtt_us: AtomicU64::new(0),
            last_shared_retrans_alert_ms: AtomicI64::new(0),
        })
    }

    pub fn set_node_id(&self, id: String) {
        *self.node_id.lock() = id;
    }

    pub fn node_id(&self) -> String {
        self.node_id.lock().clone()
    }

    pub fn attach_channels(
        &self,
        live_tx: mpsc::Sender<LiveTraceSample>,
        anomaly_tx: mpsc::Sender<AnomalyEventPayload>,
    ) {
        *self.live_tx.lock() = Some(live_tx);
        *self.anomaly_tx.lock() = Some(anomaly_tx);
    }

    pub fn set_live_subscribed(&self, enabled: bool) {
        self.live_subscribed.store(enabled, Ordering::Release);
    }

    pub fn is_live_subscribed(&self) -> bool {
        self.live_subscribed.load(Ordering::Acquire)
    }

    pub fn recent_traces(&self, limit: usize) -> Vec<LiveTraceSample> {
        let ring = self.ring.lock();
        ring.iter()
            .rev()
            .take(limit.min(MAX_RING_ENTRIES))
            .cloned()
            .collect()
    }

    pub fn last_rtt_ms(&self) -> f64 {
        (self.last_rtt_us.load(Ordering::Relaxed) as f64) / 1000.0
    }

    pub fn record_request(&self, sample: LiveTraceSample, is_delta: bool, is_blob: bool) {
        if sample.conn_card.rtt_us > 0 {
            self.last_rtt_us
                .store(sample.conn_card.rtt_us as u64, Ordering::Relaxed);
        }

        {
            let mut acc = self.rollup.lock();
            acc.req_count += 1;
            acc.raw_up_bytes += sample.raw_up_bytes;
            acc.blob_saved_bytes += sample.blob_saved_bytes;
            acc.wire_up_bytes += sample.wire_up_bytes;
            acc.raw_down_bytes += sample.raw_down_bytes;
            acc.wire_down_bytes += sample.wire_down_bytes;
            acc.client_out_bytes += sample.client_out_bytes;
            if is_delta || is_blob {
                acc.steady_raw_up_bytes += sample.raw_up_bytes;
                acc.steady_wire_up_bytes += sample.wire_up_bytes;
            }
            // Prevent N× concurrency overcounting on shared multiplexed connections:
            // - QUIC transport L3 bytes & lost packets are injected ONCE per rollup interval
            //   via monotonic `OriginPool::drain_quic_rollup_deltas()` in `flush_rollup_with_quic_deltas`.
            // - Shared TCP/H2 connections use per-request L3 estimate instead of summing overlapping
            //   whole-connection `TCP_INFO` deltas across concurrent requests.
            if sample.conn_card.transport == "quic" {
                // Accounted once per rollup interval at the connection level.
            } else if sample.conn_card.scope == "conn_shared" {
                let est_data_segs = sample.wire_up_bytes.div_ceil(1448).max(1);
                let est_acks = sample.wire_down_bytes.div_ceil(2896);
                let est_l3 = sample
                    .wire_up_bytes
                    .saturating_add(est_data_segs.saturating_add(est_acks).saturating_mul(52));
                acc.origin_l3_out_est_bytes += est_l3;
            } else {
                acc.origin_l3_out_est_bytes += sample.conn_card.l3_out_est;
                acc.origin_retrans_segs += sample.conn_card.retrans_segs;
            }
            if sample.retry_409 {
                acc.retry_409_count += 1;
            }
            if is_delta {
                acc.delta_hits += 1;
            }
            if is_blob {
                acc.blob_hits += 1;
            }
        }

        // Proactively report anomalies (409 retries, high retransmissions).
        // Deduplicate shared-connection loss alerts (max 1 per 10s) so 30 concurrent SSE streams
        // don't emit 30 duplicate `high_retrans` rows for a single packet-loss event.
        if sample.retry_409 {
            self.emit_anomaly(
                &sample.req_id,
                "retry_409",
                &sample.path,
                &sample.key_fp,
                serde_json::json!({
                    "reason": sample.retry_reason,
                    "raw_up_bytes": sample.raw_up_bytes,
                    "wire_up_bytes": sample.wire_up_bytes,
                }),
            );
        } else if sample.conn_card.retrans_segs >= 3 {
            let should_emit = if sample.conn_card.scope == "conn_shared" {
                let now = now_unix_ms();
                let prev = self.last_shared_retrans_alert_ms.load(Ordering::Relaxed);
                now.saturating_sub(prev) >= 10_000
                    && self
                        .last_shared_retrans_alert_ms
                        .compare_exchange(prev, now, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok()
            } else {
                true
            };
            if should_emit {
                self.emit_anomaly(
                    &sample.req_id,
                    "high_retrans",
                    &sample.path,
                    &sample.key_fp,
                    serde_json::json!({
                        "retrans_segs": sample.conn_card.retrans_segs,
                        "segs_out": sample.conn_card.segs_out,
                    }),
                );
            }
        }

        if self.live_subscribed.load(Ordering::Acquire)
            && let Some(tx) = self.live_tx.lock().as_ref()
        {
            let _ = tx.try_send(sample.clone());
        }

        let mut ring = self.ring.lock();
        if ring.len() >= MAX_RING_ENTRIES {
            ring.pop_front();
        }
        ring.push_back(sample);
    }

    pub fn emit_anomaly(
        &self,
        req_id: &str,
        event_type: &str,
        path: &str,
        key_fp: &str,
        detail: serde_json::Value,
    ) {
        let ev = AnomalyEventPayload {
            req_id: req_id.to_string(),
            node_id: self.node_id(),
            ts_ms: now_unix_ms(),
            event_type: event_type.to_string(),
            path: path.to_string(),
            key_fp: key_fp.to_string(),
            detail,
        };
        if let Some(tx) = self.anomaly_tx.lock().as_ref() {
            let _ = tx.try_send(ev);
        }
    }

    /// Snapshot and reset the rolling 60s accumulator + `/proc/net/dev` NIC delta.
    pub fn flush_rollup(&self, bucket_sec: i64) -> MetricRollupPayload {
        self.flush_rollup_with_quic_deltas(bucket_sec, 0, 0)
    }

    /// Snapshot and reset the rolling 60s accumulator + `/proc/net/dev` NIC delta, injecting
    /// exact monotonic connection-level QUIC `(l3_out_bytes, retrans_segs)` once per interval.
    pub fn flush_rollup_with_quic_deltas(
        &self,
        bucket_sec: i64,
        quic_l3_out_bytes: u64,
        quic_retrans_segs: u64,
    ) -> MetricRollupPayload {
        let acc = std::mem::take(&mut *self.rollup.lock());
        let (nic_tx_bytes, nic_rx_bytes) = {
            let mut prev = self.last_nic.lock();
            if let Some(cur) = read_proc_net_dev(&self.wan_iface) {
                let delta = match *prev {
                    Some(p) => (
                        cur.tx_bytes.saturating_sub(p.tx_bytes),
                        cur.rx_bytes.saturating_sub(p.rx_bytes),
                    ),
                    None => (0, 0),
                };
                *prev = Some(cur);
                delta
            } else {
                (0, 0)
            }
        };

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let aligned_ts = (now_secs / bucket_sec.max(1)) * bucket_sec.max(1);

        MetricRollupPayload {
            node_id: self.node_id(),
            bucket_ts: aligned_ts,
            bucket_sec,
            req_count: acc.req_count,
            raw_up_bytes: acc.raw_up_bytes,
            blob_saved_bytes: acc.blob_saved_bytes,
            wire_up_bytes: acc.wire_up_bytes,
            raw_down_bytes: acc.raw_down_bytes,
            wire_down_bytes: acc.wire_down_bytes,
            client_out_bytes: acc.client_out_bytes,
            steady_raw_up_bytes: acc.steady_raw_up_bytes,
            steady_wire_up_bytes: acc.steady_wire_up_bytes,
            nic_tx_bytes,
            nic_rx_bytes,
            origin_l3_out_est_bytes: acc
                .origin_l3_out_est_bytes
                .saturating_add(quic_l3_out_bytes),
            origin_retrans_segs: acc.origin_retrans_segs.saturating_add(quic_retrans_segs),
            retry_409_count: acc.retry_409_count,
            delta_hits: acc.delta_hits,
            blob_hits: acc.blob_hits,
        }
    }
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_linux_proc_net_dev_and_rss() {
        let nic = read_proc_net_dev("lo");
        assert!(nic.is_some());
        assert!(read_self_rss_bytes() > 0);
    }

    #[test]
    fn samples_real_tcp_info_on_loopback_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(addr).unwrap();
        let (_server, _) = listener.accept().unwrap();

        #[cfg(target_os = "linux")]
        {
            use std::os::unix::io::AsRawFd;
            let info = sample_tcp_info(client.as_raw_fd(), false).unwrap();
            assert!(info.segs_out >= 1 || info.rtt_us < 10_000_000);
        }
    }

    #[test]
    fn builds_real_quic_conn_card_from_quinn_stats_delta() {
        let obs = OriginSocketObserver::new();
        let before = QuicStatsSnapshot {
            conn_id: 42,
            is_ipv6: false,
            udp_tx_bytes: 10_000,
            udp_rx_bytes: 20_000,
            udp_tx_datagrams: 10,
            udp_rx_datagrams: 15,
            stream_frames_tx: 8,
            ack_frames_tx: 4,
            lost_packets: 1,
            rtt_us: 120_000,
        };
        let after = QuicStatsSnapshot {
            conn_id: 42,
            is_ipv6: false,
            udp_tx_bytes: 14_500,
            udp_rx_bytes: 38_000,
            udp_tx_datagrams: 16,
            udp_rx_datagrams: 30,
            stream_frames_tx: 13,
            ack_frames_tx: 11,
            lost_packets: 3,
            rtt_us: 125_000,
        };
        let card = obs.build_quic_conn_card(before, Some(after), 3_900, 15_000);
        assert_eq!(card.transport, "quic");
        assert_eq!(card.scope, "conn_shared");
        assert!(card.connection_reused);
        assert_eq!(card.tcp_out_bytes, 4_500);
        assert_eq!(card.tcp_in_bytes, 18_000);
        assert_eq!(card.segs_out, 6);
        assert_eq!(card.segs_in, 15);
        assert_eq!(card.data_segs_out, 5);
        assert_eq!(card.pure_ack_est, 7);
        assert_eq!(card.retrans_segs, 2);
        // IPv4(20) + UDP(8) = 28 bytes per outbound datagram
        assert_eq!(card.l3_out_est, 4_500 + 6 * 28);
        assert_eq!(card.origin_link_up_bytes, 3_900);
        assert_eq!(card.rtt_us, 125_000);
    }

    #[test]
    fn quic_shared_connection_rollup_does_not_multiply_by_concurrency() {
        let tel = EdgeTelemetry::new("node-1".into(), "lo".into());
        let (live_tx, _live_rx) = mpsc::channel(64);
        let (anom_tx, mut anom_rx) = mpsc::channel(64);
        tel.attach_channels(live_tx, anom_tx);

        // Simulate 20 concurrent SSE requests sharing one QUIC connection where each observes
        // the same 1 MiB connection delta and 5 lost packets during its lifetime.
        for i in 0..20 {
            let sample = LiveTraceSample {
                req_id: format!("req-{i}"),
                node_id: "node-1".into(),
                ts_ms: now_unix_ms(),
                method: "POST".into(),
                path: "/v1/responses".into(),
                status: 200,
                mode: "x-vg-delta+zstd".into(),
                return_encoding: "zstd(sse-v1)->gzip".into(),
                raw_up_bytes: 500_000,
                blob_saved_bytes: 0,
                wire_up_bytes: 5_000,
                raw_down_bytes: 40_000,
                wire_down_bytes: 4_000,
                client_out_bytes: 8_000,
                retry_409: false,
                retry_reason: None,
                key_fp: "k:abc".into(),
                ua: "codex".into(),
                conn_card: TcpConnCard {
                    transport: "quic".into(),
                    scope: "conn_shared".into(),
                    connection_reused: true,
                    tcp_out_bytes: 1_000_000,
                    tcp_in_bytes: 200_000,
                    segs_out: 1_000,
                    segs_in: 200,
                    data_segs_out: 900,
                    pure_ack_est: 100,
                    retrans_segs: 5,
                    l3_out_est: 1_028_000,
                    origin_link_up_bytes: 5_000,
                    rtt_us: 60_000,
                },
                timings: Default::default(),
            };
            tel.record_request(sample, true, false);
        }

        // Flush with the single monotonic connection-level QUIC delta (1_028_000 B, 5 lost pkts):
        // must equal 1_028_000 & 5, NOT 20 * 1_028_000 & 100!
        let rollup = tel.flush_rollup_with_quic_deltas(60, 1_028_000, 5);
        assert_eq!(rollup.req_count, 20);
        assert_eq!(rollup.origin_l3_out_est_bytes, 1_028_000);
        assert_eq!(rollup.origin_retrans_segs, 5);

        // Shared-connection high_retrans anomaly must be deduplicated to 1 (not 20 spam alerts).
        let mut anom_count = 0;
        while anom_rx.try_recv().is_ok() {
            anom_count += 1;
        }
        assert_eq!(anom_count, 1);
    }
}
